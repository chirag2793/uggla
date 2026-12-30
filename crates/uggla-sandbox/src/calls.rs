//! Calls to a guest over one connection, any number at a time. A task reads the answers and hands
//! each to the call that waits for it, so a long command does not hold up a screenshot.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use chrono::Utc;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, ReadHalf, WriteHalf};
use tokio::sync::{mpsc, oneshot};
use tokio::task::AbortHandle;
use uggla_core::SandboxId;

use crate::driver::DriverError;
use crate::protocol::{Frame, Message, ProtocolErrorCode, TelemetrySpan, encode_frame, read_frame};
use crate::telemetry::{TelemetryConfig, TelemetryScrubber};

/// The most recent spans kept from one guest, which may send any number.
const MAX_TELEMETRY: usize = 256;
/// How long the guest may take to accept one message.
const SEND_LIMIT: Duration = Duration::from_secs(120);

type Answer = Result<Message, DriverError>;

struct State {
    last_id: u64,
    waiting: HashMap<u64, oneshot::Sender<Answer>>,
    /// The guest hung up, broke the protocol or stopped answering. Every call says so.
    gone: bool,
    scrubber: TelemetryScrubber,
    telemetry: Vec<TelemetrySpan>,
}

struct Shared {
    sandbox_id: SandboxId,
    state: Mutex<State>,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn end(&self) {
        let mut state = self.state();
        state.gone = true;
        // Dropping a sender tells its call.
        state.waiting.clear();
    }

    /// Hands one frame from the guest to whoever waits for it. False when it makes no sense.
    fn take(&self, frame: Frame) -> bool {
        let mut guard = self.state();
        let state = &mut *guard;
        if let Message::Telemetry { spans } = frame.message {
            let kept = state.scrubber.ingest(self.sandbox_id, spans, Utc::now());
            state.telemetry.extend(kept);
            let extra = state.telemetry.len().saturating_sub(MAX_TELEMETRY);
            state.telemetry.drain(..extra);
            return true;
        }
        if let Some(call) = state.waiting.remove(&frame.id) {
            let _ = call.send(match frame.message {
                Message::Error { code, message } => Err(DriverError::Protocol { code, message }),
                answer => Ok(answer),
            });
            return true;
        }
        if (1..=state.last_id).contains(&frame.id) {
            // The answer to a call that was given up on.
            return true;
        }
        for (id, call) in state.waiting.drain() {
            let _ = call.send(Err(DriverError::Protocol {
                code: ProtocolErrorCode::ProtocolMismatch,
                message: format!("mismatched response id {} (expected {id})", frame.id),
            }));
        }
        false
    }
}

pub(crate) struct Calls {
    shared: Arc<Shared>,
    outbox: mpsc::UnboundedSender<Vec<u8>>,
    tasks: [AbortHandle; 2],
}

impl Calls {
    pub fn over<S>(stream: S, sandbox_id: SandboxId) -> Self
    where
        S: AsyncRead + AsyncWrite + Send + 'static,
    {
        let shared = Arc::new(Shared {
            sandbox_id,
            state: Mutex::new(State {
                last_id: 0,
                waiting: HashMap::new(),
                gone: false,
                scrubber: TelemetryScrubber::new(TelemetryConfig::default()),
                telemetry: Vec::new(),
            }),
        });
        let (from_guest, to_guest) = tokio::io::split(stream);
        let (outbox, messages) = mpsc::unbounded_channel();
        let reading = tokio::spawn(read_answers(from_guest, Arc::clone(&shared)));
        let writing = tokio::spawn(send_messages(to_guest, messages, Arc::clone(&shared)));
        Self {
            shared,
            outbox,
            tasks: [reading.abort_handle(), writing.abort_handle()],
        }
    }

    /// Asks the guest and waits up to `limit` for its answer. Without one the computer counts as
    /// gone. The call may be dropped at any point; a command is then stopped in the guest too.
    pub async fn call(&self, message: Message, limit: Duration) -> Answer {
        let is_command = matches!(message, Message::Exec { .. });
        let (tell, answer) = oneshot::channel();
        let waiting = {
            let mut state = self.shared.state();
            if state.gone {
                return Err(DriverError::Disconnected);
            }
            let id = state.last_id + 1;
            let bytes = encode_frame(&Frame { id, message })
                .map_err(|e| DriverError::Runtime(e.to_string()))?;
            state.last_id = id;
            state.waiting.insert(id, tell);
            // Under the lock, so messages leave in the order of their ids.
            let _ = self.outbox.send(bytes);
            Waiting {
                calls: self,
                id,
                is_command,
            }
        };
        match tokio::time::timeout(limit, answer).await {
            Ok(answer) => answer.unwrap_or(Err(DriverError::Disconnected)),
            Err(_) => {
                tracing::warn!(
                    sandbox_id = %self.shared.sandbox_id,
                    call = waiting.id,
                    "the bot computer stopped answering"
                );
                self.shared.end();
                Err(DriverError::Disconnected)
            }
        }
    }

    pub fn is_connected(&self) -> bool {
        !self.shared.state().gone
    }

    pub fn telemetry(&self) -> Vec<TelemetrySpan> {
        self.shared.state().telemetry.clone()
    }
}

impl Drop for Calls {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

/// A call that has no answer yet.
struct Waiting<'a> {
    calls: &'a Calls,
    id: u64,
    is_command: bool,
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        let given_up = self.calls.shared.state().waiting.remove(&self.id).is_some();
        if given_up && self.is_command {
            let stop = Frame {
                id: 0,
                message: Message::Cancel { call: self.id },
            };
            if let Ok(bytes) = encode_frame(&stop) {
                let _ = self.calls.outbox.send(bytes);
            }
        }
    }
}

async fn read_answers<S: AsyncRead>(mut stream: ReadHalf<S>, shared: Arc<Shared>) {
    while let Ok(frame) = read_frame(&mut stream).await {
        if !shared.take(frame) {
            break;
        }
    }
    shared.end();
}

async fn send_messages<S: AsyncWrite>(
    mut stream: WriteHalf<S>,
    mut messages: mpsc::UnboundedReceiver<Vec<u8>>,
    shared: Arc<Shared>,
) {
    while let Some(bytes) = messages.recv().await {
        let sent = tokio::time::timeout(SEND_LIMIT, async {
            stream.write_all(&bytes).await?;
            stream.flush().await
        })
        .await;
        if !matches!(sent, Ok(Ok(()))) {
            break;
        }
    }
    shared.end();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{HealthResult, write_frame};
    use std::collections::BTreeMap;
    use tokio::io::DuplexStream;

    const SOON: Duration = Duration::from_secs(5);

    fn pair() -> (Calls, DuplexStream) {
        let (host, guest) = tokio::io::duplex(64 * 1024);
        (Calls::over(host, SandboxId::new()), guest)
    }

    fn command() -> Message {
        Message::Exec {
            cmd: "sleep".into(),
            args: Vec::new(),
            env: BTreeMap::new(),
            cwd: None,
            timeout_ms: 60_000,
            stdin: None,
        }
    }

    async fn answer(guest: &mut DuplexStream, id: u64) {
        let message = Message::HealthResult(HealthResult {
            uptime_secs: id,
            load_avg_1m: 0.0,
            disk_free_bytes: 0,
        });
        write_frame(guest, &Frame { id, message }).await.unwrap();
    }

    fn uptime(answer: Answer) -> u64 {
        match answer.unwrap() {
            Message::HealthResult(h) => h.uptime_secs,
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn answers_reach_their_own_call_in_any_order() {
        let (calls, mut guest) = pair();
        let (first, second, ()) = tokio::join!(
            calls.call(Message::Health, SOON),
            calls.call(Message::Health, SOON),
            async {
                for _ in 0..2 {
                    read_frame(&mut guest).await.unwrap();
                }
                answer(&mut guest, 2).await;
                answer(&mut guest, 1).await;
            }
        );
        assert_eq!((uptime(first), uptime(second)), (1, 2));
    }

    #[tokio::test(start_paused = true)]
    async fn a_dropped_command_is_stopped_and_its_late_answer_ignored() {
        let (calls, mut guest) = pair();
        let dropped = calls.call(command(), Duration::from_secs(90));
        assert!(
            tokio::time::timeout(Duration::from_millis(10), dropped)
                .await
                .is_err()
        );
        let sent = read_frame(&mut guest).await.unwrap();
        assert!(matches!(sent.message, Message::Exec { .. }));
        let stop = read_frame(&mut guest).await.unwrap();
        assert_eq!(stop.message, Message::Cancel { call: sent.id });
        answer(&mut guest, sent.id).await;
        let (next, ()) = tokio::join!(calls.call(Message::Health, SOON), answer(&mut guest, 2));
        assert_eq!(uptime(next), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn a_guest_that_stops_answering_counts_as_gone_for_everyone() {
        let (calls, _guest) = pair();
        let began = tokio::time::Instant::now();
        let (short, long) = tokio::join!(
            calls.call(Message::Health, SOON),
            calls.call(command(), Duration::from_secs(600)),
        );
        assert!(matches!(short, Err(DriverError::Disconnected)));
        assert!(matches!(long, Err(DriverError::Disconnected)));
        let next = calls.call(Message::Health, SOON).await;
        assert!(matches!(next, Err(DriverError::Disconnected)));
        assert_eq!(began.elapsed(), SOON, "no second wait");
    }

    #[tokio::test]
    async fn an_answer_to_nothing_ends_the_session() {
        let (calls, mut guest) = pair();
        let (asked, ()) = tokio::join!(calls.call(Message::Health, SOON), answer(&mut guest, 99));
        assert_eq!(
            asked.unwrap_err().code(),
            Some(ProtocolErrorCode::ProtocolMismatch)
        );
        let next = calls.call(Message::Health, SOON).await;
        assert!(matches!(next, Err(DriverError::Disconnected)));
    }

    #[tokio::test(start_paused = true)]
    async fn a_dropped_call_leaves_no_half_message_behind() {
        let (host, mut guest) = tokio::io::duplex(16);
        let calls = Calls::over(host, SandboxId::new());
        let big = Message::PutFile {
            path: "a".into(),
            offset: 0,
            data: vec![0; 1024],
            eof: true,
        };
        let dropped = calls.call(big, SOON);
        assert!(
            tokio::time::timeout(Duration::from_millis(10), dropped)
                .await
                .is_err()
        );
        let (next, ()) = tokio::join!(calls.call(Message::Health, SOON), async {
            let whole = read_frame(&mut guest).await.unwrap();
            assert!(matches!(whole.message, Message::PutFile { .. }));
            assert_eq!(read_frame(&mut guest).await.unwrap().id, 2);
            answer(&mut guest, 2).await;
        });
        assert_eq!(uptime(next), 2);
    }
}
