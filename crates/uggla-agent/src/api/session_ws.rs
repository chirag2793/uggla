//! A conversation's live events over a WebSocket.

use std::sync::Arc;

use axum::extract::ws::{Message as AxumWsMsg, WebSocket, WebSocketUpgrade};
use axum::extract::{Extension, State};
use axum::http::HeaderMap;
use axum::response::Response;
use chrono::Utc;
use futures_util::{SinkExt, StreamExt};
use tokio::sync::broadcast;
use uggla_core::{ActorId, SandboxId};
use uggla_store::RunState;
use uuid::Uuid;

use super::{
    ApiError, ApiState, AuthPrincipal, GovernanceHandles, authenticate_ws, publish_lease_state,
    start_session_run,
};
use crate::context::AgentEvent;
use crate::lease::{ControlLeaseService, DEFAULT_LEASE_TTL_SECS};
use crate::ws::{WsClientFrame, WsServerFrame, parse_ws_client_frame};

pub(super) async fn ws_upgrade(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    let principal = authenticate_ws(&state, &headers).await?;
    Ok(ws.on_upgrade(move |socket| handle_ws_socket(state, gov, principal, socket)))
}

async fn send_ws_frame(
    sender: &mut futures_util::stream::SplitSink<WebSocket, AxumWsMsg>,
    frame: &WsServerFrame,
) -> bool {
    let Ok(json) = serde_json::to_string(frame) else {
        return false;
    };
    sender.send(AxumWsMsg::Text(json.into())).await.is_ok()
}

async fn send_ws_error(
    sender: &mut futures_util::stream::SplitSink<WebSocket, AxumWsMsg>,
    session_id: Uuid,
    run_id: Uuid,
    message: impl Into<String>,
) -> bool {
    let frame = WsServerFrame {
        event_seq: 0,
        session_id,
        event: AgentEvent::Error {
            run_id,
            message: message.into(),
        },
    };
    send_ws_frame(sender, &frame).await
}

async fn handle_ws_socket(
    state: ApiState,
    gov: Arc<GovernanceHandles>,
    principal: AuthPrincipal,
    socket: WebSocket,
) {
    let Ok(scope) = state.store.scope(principal.org_id).await else {
        return;
    };
    let (mut sender, mut receiver) = socket.split();
    let mut sub_rx: Option<broadcast::Receiver<WsServerFrame>> = None;
    let mut current_session = Uuid::nil();
    let mut last_replayed_seq = 0u64;

    loop {
        tokio::select! {
            inbound = receiver.next() => {
                match inbound {
                    Some(Ok(AxumWsMsg::Text(txt))) => {
                        match parse_ws_client_frame(&txt) {
                            Ok(WsClientFrame::Subscribe { session_id, last_seq }) => {
                                match scope.sessions().get(session_id).await {
                                    Ok(Some(_)) => {
                                        current_session = session_id;
                                        let rx = state.ws_hub.subscribe(session_id).await;
                                        let missed = state.ws_hub.replay_since(session_id, last_seq).await;
                                        last_replayed_seq = missed.last().map_or(last_seq, |f| f.event_seq);
                                        for frame in missed {
                                            if !send_ws_frame(&mut sender, &frame).await {
                                                return;
                                            }
                                        }
                                        sub_rx = Some(rx);
                                    }
                                    _ => {
                                        if !send_ws_error(&mut sender, session_id, Uuid::nil(), "session not found").await {
                                            return;
                                        }
                                    }
                                }
                            }
                            Ok(WsClientFrame::Message { session_id, content }) => {
                                let Ok(Some(session)) = scope.sessions().get(session_id).await else {
                                    if !send_ws_error(&mut sender, session_id, Uuid::nil(), "session not found").await {
                                        return;
                                    }
                                    continue;
                                };
                                let model_opt = match scope.bots().get(session.bot_id).await {
                                    Ok(Some(b)) => b.config.get("model").and_then(|v| v.as_str()).map(ToOwned::to_owned),
                                    _ => None,
                                };
                                match model_opt {
                                    Some(model) => {
                                        if let Err(err) = start_session_run(&state, &gov, &*scope, &principal, &session, &content, &model, None).await
                                            && !send_ws_error(&mut sender, session_id, Uuid::nil(), err.message).await
                                        {
                                            return;
                                        }
                                    }
                                    None => {
                                        if !send_ws_error(&mut sender, session_id, Uuid::nil(), "bot model not configured").await {
                                            return;
                                        }
                                    }
                                }
                            }
                            Ok(WsClientFrame::Cancel { run_id }) => {
                                if let Some(tok) = state.run_cancels.lock().await.get(&run_id) {
                                    tok.cancel();
                                }
                                if let Ok(Some(run)) = scope.runs().get(run_id).await {
                                    let _ = scope.runs().update_state(run_id, RunState::Cancelled, run.tainted, Some(Utc::now())).await;
                                    let _ = state.ws_hub.publish(run.session_id, AgentEvent::RunState {
                                        run_id,
                                        state: RunState::Cancelled,
                                        reason: Some("cancelled_via_ws".into()),
                                    }).await;
                                }
                            }
                            Ok(WsClientFrame::LeaseAcquire { sandbox_id }) => {
                                match ControlLeaseService::acquire(
                                    &*scope,
                                    SandboxId(sandbox_id),
                                    principal.subject_id,
                                    ActorId(principal.subject_id.0),
                                    Utc::now(),
                                    DEFAULT_LEASE_TTL_SECS,
                                ).await {
                                    Ok(lease) => publish_lease_state(&state, &*scope, sandbox_id, Some(&lease)).await,
                                    Err(err) => {
                                        if !send_ws_error(&mut sender, current_session, Uuid::nil(), err.to_string()).await {
                                            return;
                                        }
                                    }
                                }
                            }
                            Ok(WsClientFrame::LeaseRelease { sandbox_id, lease_id }) => {
                                match ControlLeaseService::release(
                                    &*scope,
                                    lease_id,
                                    SandboxId(sandbox_id),
                                    principal.subject_id,
                                    ActorId(principal.subject_id.0),
                                    "ws_release",
                                    Utc::now(),
                                ).await {
                                    Ok(true) => publish_lease_state(&state, &*scope, sandbox_id, None).await,
                                    Ok(false) => {
                                        if !send_ws_error(&mut sender, current_session, Uuid::nil(), "lease not held by caller").await {
                                            return;
                                        }
                                    }
                                    Err(err) => {
                                        if !send_ws_error(&mut sender, current_session, Uuid::nil(), err.to_string()).await {
                                            return;
                                        }
                                    }
                                }
                            }
                            Ok(WsClientFrame::Input { sandbox_id, .. }) => {
                                let holder_ok = matches!(
                                    scope.leases().active_for_sandbox(SandboxId(sandbox_id), Utc::now()).await,
                                    Ok(Some(lease)) if lease.holder_subject == principal.subject_id
                                );
                                if !holder_ok
                                    && !send_ws_error(&mut sender, current_session, Uuid::nil(), "control lease required for sandbox input").await
                                {
                                    return;
                                }
                            }
                            Err(err) => {
                                if !send_ws_error(&mut sender, current_session, Uuid::nil(), err.to_string()).await {
                                    return;
                                }
                            }
                        }
                    }
                    Some(Ok(AxumWsMsg::Close(_))) | None | Some(Err(_)) => return,
                    _ => {}
                }
            }
            live = async {
                match sub_rx.as_mut() {
                    Some(rx) => rx.recv().await,
                    None => std::future::pending().await,
                }
            } => {
                match live {
                    Ok(frame) => {
                        if frame.event_seq > last_replayed_seq {
                            last_replayed_seq = frame.event_seq;
                            if !send_ws_frame(&mut sender, &frame).await {
                                return;
                            }
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(skipped)) => {
                        if !send_ws_error(&mut sender, current_session, Uuid::nil(), format!("subscriber lagged by {skipped} events")).await {
                            return;
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => return,
                }
            }
        }
    }
}
