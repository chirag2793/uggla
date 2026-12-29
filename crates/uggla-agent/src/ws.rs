use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, RwLock, broadcast};
use uuid::Uuid;

use crate::context::AgentEvent;
use crate::error::AgentError;

pub const MAX_WS_FRAME_BYTES: usize = 64 * 1024;
pub const MAX_REPLAY_PER_SESSION: usize = 4096;
/// A conversation nobody watches and nothing writes to for this long gives its memory back.
const FORGET_AFTER: Duration = Duration::from_secs(30 * 60);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WsClientFrame {
    Subscribe {
        session_id: Uuid,
        #[serde(default)]
        last_seq: u64,
    },
    Message {
        session_id: Uuid,
        content: String,
    },
    Cancel {
        run_id: Uuid,
    },
    #[serde(rename = "lease.acquire")]
    LeaseAcquire {
        sandbox_id: Uuid,
    },
    #[serde(rename = "lease.release")]
    LeaseRelease {
        sandbox_id: Uuid,
        lease_id: Uuid,
    },
    Input {
        sandbox_id: Uuid,
        payload: serde_json::Value,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WsServerFrame {
    pub event_seq: u64,
    pub session_id: Uuid,
    #[serde(flatten)]
    pub event: AgentEvent,
}

pub fn parse_ws_client_frame(raw: &str) -> Result<WsClientFrame, AgentError> {
    if raw.len() > MAX_WS_FRAME_BYTES {
        return Err(AgentError::CorruptCheckpoint(
            "ws frame exceeds max bytes".into(),
        ));
    }
    serde_json::from_str(raw)
        .map_err(|e| AgentError::CorruptCheckpoint(format!("invalid ws frame: {e}")))
}

#[derive(Debug)]
struct SessionChannel {
    next_seq: AtomicU64,
    log: Mutex<VecDeque<WsServerFrame>>,
    tx: broadcast::Sender<WsServerFrame>,
    used: std::sync::Mutex<Instant>,
}

impl SessionChannel {
    fn new(capacity: usize, first_seq: u64) -> Self {
        let cap = capacity.max(1);
        let (tx, _rx) = broadcast::channel(cap);
        Self {
            next_seq: AtomicU64::new(first_seq),
            log: Mutex::new(VecDeque::with_capacity(cap.min(MAX_REPLAY_PER_SESSION))),
            tx,
            used: std::sync::Mutex::new(Instant::now()),
        }
    }

    fn used(&self) -> std::sync::MutexGuard<'_, Instant> {
        self.used
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Session-keyed monotonic `event_seq` replay log + bounded subscriber broadcast hub (T018).
#[derive(Debug)]
pub struct WsHub {
    channel_capacity: usize,
    forget_after: Duration,
    sessions: RwLock<HashMap<Uuid, Arc<SessionChannel>>>,
    /// Where a new session starts counting: past every forgotten one, so `event_seq` does not
    /// go backwards for a client that comes back.
    first_seq: AtomicU64,
}

impl Default for WsHub {
    fn default() -> Self {
        Self::new(256)
    }
}

impl WsHub {
    #[must_use]
    pub fn new(channel_capacity: usize) -> Self {
        Self {
            channel_capacity: channel_capacity.max(1),
            forget_after: FORGET_AFTER,
            sessions: RwLock::new(HashMap::new()),
            first_seq: AtomicU64::new(1),
        }
    }

    async fn channel_for(&self, session_id: Uuid) -> Arc<SessionChannel> {
        {
            let guard = self.sessions.read().await;
            if let Some(ch) = guard.get(&session_id) {
                *ch.used() = Instant::now();
                return Arc::clone(ch);
            }
        }
        let mut guard = self.sessions.write().await;
        guard.retain(|id, ch| {
            // A count of one is the map's own: nobody is about to write to it or listen.
            let keep = *id == session_id
                || ch.tx.receiver_count() > 0
                || Arc::strong_count(ch) > 1
                || ch.used().elapsed() < self.forget_after;
            if !keep {
                self.first_seq
                    .fetch_max(ch.next_seq.load(Ordering::Relaxed), Ordering::Relaxed);
            }
            keep
        });
        Arc::clone(guard.entry(session_id).or_insert_with(|| {
            Arc::new(SessionChannel::new(
                self.channel_capacity,
                self.first_seq.load(Ordering::Relaxed),
            ))
        }))
    }

    /// Assigns a strictly monotonic per-session `event_seq`, stores the frame for replay,
    /// and notifies active subscribers without ever blocking slow consumers.
    pub async fn publish(&self, session_id: Uuid, event: AgentEvent) -> WsServerFrame {
        let ch = self.channel_for(session_id).await;
        let mut log = ch.log.lock().await;
        let event_seq = ch.next_seq.fetch_add(1, Ordering::Relaxed);
        let frame = WsServerFrame {
            event_seq,
            session_id,
            event,
        };
        if log.len() >= MAX_REPLAY_PER_SESSION {
            log.pop_front();
        }
        log.push_back(frame.clone());
        let _ = ch.tx.send(frame.clone());
        frame
    }

    pub async fn replay_since(&self, session_id: Uuid, last_seq: u64) -> Vec<WsServerFrame> {
        let ch = {
            let guard = self.sessions.read().await;
            guard.get(&session_id).cloned()
        };
        let Some(ch) = ch else {
            return Vec::new();
        };
        let log = ch.log.lock().await;
        log.iter()
            .filter(|frame| frame.event_seq > last_seq)
            .cloned()
            .collect()
    }

    pub async fn subscribe(&self, session_id: Uuid) -> broadcast::Receiver<WsServerFrame> {
        let ch = self.channel_for(session_id).await;
        ch.tx.subscribe()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event() -> AgentEvent {
        AgentEvent::Error {
            run_id: Uuid::nil(),
            message: "x".into(),
        }
    }

    #[tokio::test]
    async fn an_idle_conversation_is_forgotten_and_its_numbers_go_on() {
        let hub = WsHub {
            forget_after: Duration::ZERO,
            ..WsHub::default()
        };
        let (idle, watched, other) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let _listening = hub.subscribe(watched).await;
        hub.publish(watched, event()).await;
        hub.publish(idle, event()).await;
        let last = hub.publish(idle, event()).await.event_seq;

        hub.publish(other, event()).await;
        assert!(hub.replay_since(idle, 0).await.is_empty());
        assert_eq!(hub.replay_since(watched, 0).await.len(), 1);

        assert!(hub.publish(idle, event()).await.event_seq > last);
        assert_eq!(hub.replay_since(idle, last).await.len(), 1);
    }

    #[tokio::test]
    async fn a_conversation_used_lately_keeps_its_log() {
        let hub = WsHub::default();
        let first = Uuid::new_v4();
        hub.publish(first, event()).await;
        hub.publish(Uuid::new_v4(), event()).await;
        assert_eq!(hub.replay_since(first, 0).await.len(), 1);
    }
}
