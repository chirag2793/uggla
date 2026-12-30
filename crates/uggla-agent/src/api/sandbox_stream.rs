//! A bot computer's screen and terminal, and who holds control of it.

use std::sync::Arc;

use async_trait::async_trait;
use axum::Json;
use axum::extract::ws::{Message as AxumWsMsg, WebSocket, WebSocketUpgrade};
use axum::extract::{Extension, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use chrono::Utc;
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use uggla_core::{ActorId, OrgId, SandboxId, SubjectId};
use uggla_sandbox::stream::DesktopScreen;
use uggla_sandbox::stream::{
    LeaseAuthorizer, ScreenFrame, ScreenSource, StreamClientMessage, StreamGateway, StreamMode,
    StreamServerMessage,
};
use uggla_store::{ControlLeaseRecord, OrgScope, SandboxRecord, Store};
use uuid::Uuid;

use super::{
    ApiError, ApiState, AuthPrincipal, GovernanceHandles, append_audit, authenticate,
    authenticate_ws, recover_runs,
};
use crate::context::AgentEvent;
use crate::lease::{ControlLeaseService, DEFAULT_LEASE_TTL_SECS};
use crate::sandbox::SandboxManager;

#[derive(Debug, Deserialize)]
pub struct AcquireLeaseReq {
    pub ttl_secs: Option<i64>,
}

#[derive(Debug, Deserialize)]
pub(super) struct LeaseDeleteQuery {
    lease_id: Option<Uuid>,
}

pub(super) async fn publish_lease_state(
    state: &ApiState,
    scope: &dyn OrgScope,
    sandbox_id: Uuid,
    lease: Option<&ControlLeaseRecord>,
) {
    let Ok(Some(sbx)) = scope.sandboxes().get(SandboxId(sandbox_id)).await else {
        return;
    };
    let Ok(sessions) = scope.sessions().list_by_bot(sbx.bot_id, 50, 0).await else {
        return;
    };
    for s in sessions {
        let _ = state
            .ws_hub
            .publish(
                s.id,
                AgentEvent::LeaseState {
                    sandbox_id,
                    lease_id: lease.map(|l| l.id),
                    holder_subject: lease.map(|l| l.holder_subject.0),
                    expires_at: lease.map(|l| l.expires_at.to_rfc3339()),
                },
            )
            .await;
    }
}

/// A bot's computer has the bot's id. A lease refers to its record, so create it first.
async fn register_bot_sandbox(
    scope: &dyn OrgScope,
    org_id: OrgId,
    bot_id: Uuid,
) -> Result<(), ApiError> {
    let sandbox_id = SandboxId(bot_id);
    if scope.sandboxes().get(sandbox_id).await?.is_none()
        && scope.bots().get(bot_id).await?.is_some()
    {
        scope
            .sandboxes()
            .upsert(SandboxRecord {
                id: sandbox_id,
                org_id,
                bot_id,
                driver: "container".into(),
                state: "active".into(),
                host_ref: None,
                created_at: Utc::now(),
            })
            .await?;
    }
    Ok(())
}

pub(super) async fn acquire_lease(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(sandbox_id): Path<Uuid>,
    Json(req): Json<AcquireLeaseReq>,
) -> Result<Json<ControlLeaseRecord>, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    register_bot_sandbox(&*scope, principal.org_id, sandbox_id).await?;
    let lease = ControlLeaseService::acquire(
        &*scope,
        SandboxId(sandbox_id),
        principal.subject_id,
        ActorId(principal.subject_id.0),
        Utc::now(),
        req.ttl_secs
            .unwrap_or(DEFAULT_LEASE_TTL_SECS)
            .clamp(5, 3600),
    )
    .await?;
    publish_lease_state(&state, &*scope, sandbox_id, Some(&lease)).await;
    Ok(Json(lease))
}

pub(super) async fn release_lease(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    Path(sandbox_id): Path<Uuid>,
    Query(query): Query<LeaseDeleteQuery>,
) -> Result<StatusCode, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let lease_id = match query.lease_id {
        Some(id) => id,
        None => {
            scope
                .leases()
                .active_for_sandbox(SandboxId(sandbox_id), Utc::now())
                .await?
                .ok_or_else(|| ApiError::not_found("no active control lease for sandbox"))?
                .id
        }
    };
    let released = ControlLeaseService::release(
        &*scope,
        lease_id,
        SandboxId(sandbox_id),
        principal.subject_id,
        ActorId(principal.subject_id.0),
        "api_release",
        Utc::now(),
    )
    .await?;
    if !released {
        return Err(ApiError::forbidden("lease not held by caller"));
    }
    publish_lease_state(&state, &*scope, sandbox_id, None).await;
    // Runs that paused for this lease are now claimable.
    recover_runs(&state, &gov).await;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize)]
pub(super) struct SandboxStreamQuery {
    #[serde(default)]
    mode: String,
    lease_id: Option<Uuid>,
}

struct StoreLeaseAuthorizer {
    store: Arc<dyn Store>,
    org_id: OrgId,
}

#[async_trait]
impl LeaseAuthorizer for StoreLeaseAuthorizer {
    async fn is_holder_active(
        &self,
        sandbox_id: SandboxId,
        lease_id: Uuid,
        holder_subject: SubjectId,
    ) -> bool {
        let Ok(scope) = self.store.scope(self.org_id).await else {
            return false;
        };
        matches!(
            ControlLeaseService::active_holder(&*scope, sandbox_id, Utc::now()).await,
            Ok(Some(lease)) if lease.id == lease_id && lease.holder_subject == holder_subject
        )
    }
}

pub(super) async fn sandbox_stream_upgrade(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    Path(sandbox_id): Path<Uuid>,
    Query(query): Query<SandboxStreamQuery>,
    ws: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    let principal = authenticate_ws(&state, &headers).await?;
    let mode = if query.mode.eq_ignore_ascii_case("control") {
        let lease_id = query
            .lease_id
            .ok_or_else(|| ApiError::bad_request("lease_id required for control stream"))?;
        StreamMode::Control {
            lease_id,
            holder_subject: principal.subject_id,
        }
    } else {
        StreamMode::ViewOnly
    };
    // A sandbox is a bot's computer, so the bot must belong to the caller's organisation.
    let scope = state.store.scope(principal.org_id).await?;
    let sandboxes = match &gov.sandboxes {
        Some(manager) if scope.bots().get(sandbox_id).await?.is_some() => Some(Arc::clone(manager)),
        _ => None,
    };
    Ok(ws.on_upgrade(move |socket| {
        handle_sandbox_stream(
            state,
            sandboxes,
            principal,
            SandboxId(sandbox_id),
            mode,
            socket,
            SandboxSocket::Screen,
        )
    }))
}

pub(super) async fn sandbox_terminal_upgrade(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    Path(sandbox_id): Path<Uuid>,
    Query(query): Query<SandboxStreamQuery>,
    ws: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    let principal = authenticate_ws(&state, &headers).await?;
    // A sandbox is a bot's computer, so the bot must belong to the caller's organisation.
    let scope = state.store.scope(principal.org_id).await?;
    let terminal = match &gov.sandboxes {
        Some(manager) if scope.bots().get(sandbox_id).await?.is_some() => Some(Arc::clone(manager)),
        _ => None,
    };
    let mode = match query.lease_id {
        Some(lease_id) => StreamMode::Control {
            lease_id,
            holder_subject: principal.subject_id,
        },
        None => StreamMode::ViewOnly,
    };
    Ok(ws.on_upgrade(move |socket| {
        handle_sandbox_stream(
            state,
            terminal,
            principal,
            SandboxId(sandbox_id),
            mode,
            socket,
            SandboxSocket::Terminal,
        )
    }))
}

/// Which Live View socket a connection is. The screen socket sends browser frames and takes
/// pointer and key input; the terminal socket sends what the bot ran (replayed on connect) and
/// runs the interactive terminal a person types into once they hold the control lease. Before,
/// both sockets opened their own terminal and neither carried the bot's commands, so the tab
/// showed a doubled empty prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SandboxSocket {
    Screen,
    Terminal,
}

/// Whether `principal` holds the control lease right now. The terminal socket is opened
/// before the lease is taken, so its input is checked against the current lease.
async fn lease_mode(
    state: &ApiState,
    principal: &AuthPrincipal,
    sandbox_id: SandboxId,
) -> Option<StreamMode> {
    let scope = state.store.scope(principal.org_id).await.ok()?;
    let lease = scope
        .leases()
        .active_for_sandbox(sandbox_id, Utc::now())
        .await
        .ok()??;
    (lease.holder_subject == principal.subject_id).then_some(StreamMode::Control {
        lease_id: lease.id,
        holder_subject: principal.subject_id,
    })
}

/// Where Live View's screen comes from. Kept behind a trait so the choice of source can be
/// tested without a bot computer.
#[async_trait]
trait ScreenSources: Send + Sync {
    async fn desktop(
        &self,
        force: bool,
    ) -> Result<DesktopScreen, uggla_sandbox::driver::DriverError>;
    async fn browser_png(&self) -> Result<Vec<u8>, uggla_sandbox::driver::DriverError>;
}

struct SandboxScreens<'a> {
    manager: &'a SandboxManager,
    sandbox_id: SandboxId,
}

#[async_trait]
impl ScreenSources for SandboxScreens<'_> {
    async fn desktop(
        &self,
        force: bool,
    ) -> Result<DesktopScreen, uggla_sandbox::driver::DriverError> {
        self.manager
            .driver()
            .desktop_screenshot(self.sandbox_id, force)
            .await
    }

    async fn browser_png(&self) -> Result<Vec<u8>, uggla_sandbox::driver::DriverError> {
        self.manager.driver().screenshot(self.sandbox_id).await
    }
}

/// Where a person's take-control input can go. Kept behind a trait so routing can be tested
/// without a bot computer.
#[async_trait]
trait DisplayInput: Send + Sync {
    async fn browser(
        &self,
        msg: &StreamClientMessage,
    ) -> Result<(), uggla_sandbox::driver::DriverError>;
    async fn desktop(
        &self,
        msg: &StreamClientMessage,
    ) -> Result<(), uggla_sandbox::driver::DriverError>;
    /// Lets go of every key and button still held on the desktop.
    async fn release_desktop(&self) -> Result<(), uggla_sandbox::driver::DriverError>;
}

#[async_trait]
impl DisplayInput for SandboxScreens<'_> {
    async fn browser(
        &self,
        msg: &StreamClientMessage,
    ) -> Result<(), uggla_sandbox::driver::DriverError> {
        let driver = self.manager.driver();
        match msg {
            StreamClientMessage::Pointer { x, y, button } => {
                driver
                    .browser_input_pointer(self.sandbox_id, *x, *y, *button)
                    .await
            }
            StreamClientMessage::Key { key, pressed } => {
                driver
                    .browser_input_key(self.sandbox_id, key, *pressed)
                    .await
            }
            StreamClientMessage::Scroll { dx, dy } => {
                driver.browser_input_scroll(self.sandbox_id, *dx, *dy).await
            }
            _ => Ok(()),
        }
    }

    async fn desktop(
        &self,
        msg: &StreamClientMessage,
    ) -> Result<(), uggla_sandbox::driver::DriverError> {
        let driver = self.manager.driver();
        match msg {
            StreamClientMessage::Pointer { x, y, button } => {
                driver
                    .desktop_input_pointer(self.sandbox_id, *x, *y, *button)
                    .await
            }
            StreamClientMessage::Key { key, pressed } => {
                driver
                    .desktop_input_key(self.sandbox_id, key, *pressed)
                    .await
            }
            StreamClientMessage::Scroll { dx, dy } => {
                driver.desktop_input_scroll(self.sandbox_id, *dx, *dy).await
            }
            _ => Ok(()),
        }
    }

    async fn release_desktop(&self) -> Result<(), uggla_sandbox::driver::DriverError> {
        self.manager
            .driver()
            .desktop_input_release(self.sandbox_id)
            .await
    }
}

/// Sends input to the screen the person is looking at, and says which one got it. Before the
/// first frame nothing is on view yet, so input goes to the browser as it always has.
async fn route_input(
    shown: Option<ScreenSource>,
    msg: &StreamClientMessage,
    target: &dyn DisplayInput,
) -> Result<ScreenSource, uggla_sandbox::driver::DriverError> {
    if shown == Some(ScreenSource::Desktop) {
        target.desktop(msg).await?;
        Ok(ScreenSource::Desktop)
    } else {
        target.browser(msg).await?;
        Ok(ScreenSource::Browser)
    }
}

/// Whether this socket's person still holds control: the same check input goes through.
async fn control_still_held(
    gw: &StreamGateway,
    state: &ApiState,
    principal: &AuthPrincipal,
    sandbox_id: SandboxId,
    mode: &StreamMode,
) -> bool {
    let current = lease_mode(state, principal, sandbox_id).await;
    let effective = current.as_ref().unwrap_or(mode);
    gw.authorize_input(
        sandbox_id,
        effective,
        &StreamClientMessage::Scroll { dx: 0, dy: 0 },
    )
    .await
    .is_ok()
}

/// Picks what one Live View socket shows: the whole desktop once the bot computer has one
/// running, the browser page otherwise, unless the person chose one. Frames are only passed on,
/// never kept beyond the last browser image (to skip resending an unchanged page).
#[derive(Default)]
struct ScreenPicker {
    shown: Option<ScreenSource>,
    /// The screen the person chose, or `None` to let the server pick.
    wanted: Option<ScreenSource>,
    last_png: Vec<u8>,
}

impl ScreenPicker {
    /// Records the person's choice. The next frame is sent whole, even if nothing changed.
    fn want(&mut self, source: Option<ScreenSource>) {
        self.wanted = source;
        self.shown = None;
        self.last_png.clear();
    }

    /// The next frame to send, or `None` when the screen has not changed.
    async fn next(&mut self, sources: &dyn ScreenSources) -> Option<ScreenFrame> {
        if self.wanted != Some(ScreenSource::Browser)
            && let Some(frame) = self.next_desktop(sources).await
        {
            return frame;
        }
        match sources.browser_png().await {
            Ok(png)
                if !png.is_empty()
                    && (png != self.last_png || self.shown != Some(ScreenSource::Browser)) =>
            {
                self.shown = Some(ScreenSource::Browser);
                self.last_png = png.clone();
                Some(ScreenFrame::browser_png(png))
            }
            _ => None,
        }
    }

    /// `Some` when the desktop answered (a frame, or "unchanged"); `None` to fall back to the
    /// browser page because no desktop is running or it could not be read.
    async fn next_desktop(&mut self, sources: &dyn ScreenSources) -> Option<Option<ScreenFrame>> {
        // A viewer that has not seen the desktop yet gets a whole frame, not "unchanged".
        let force = self.shown != Some(ScreenSource::Desktop);
        match sources.desktop(force).await {
            Ok(DesktopScreen::Frame(frame)) => {
                self.shown = Some(ScreenSource::Desktop);
                self.last_png.clear();
                Some(Some(ScreenFrame::desktop_jpeg(
                    frame.width,
                    frame.height,
                    frame.jpeg,
                )))
            }
            Ok(DesktopScreen::Unchanged) => Some(None),
            // No desktop (yet), or it could not be read: show the browser.
            Ok(DesktopScreen::NotRunning) | Err(_) => None,
        }
    }

    /// After input, the next browser frame is sent even if the page looks the same.
    fn input_sent(&mut self) {
        self.last_png.clear();
    }
}

/// What one turn of the stream loop sends: a JSON message, or a binary screen frame.
enum StreamOut {
    Json(StreamServerMessage),
    Frame(ScreenFrame),
}

async fn forward_display_input(
    state: &ApiState,
    principal: &AuthPrincipal,
    manager: &SandboxManager,
    sandbox_id: SandboxId,
    client_msg: StreamClientMessage,
    picker: &mut ScreenPicker,
    desktop_input: &mut bool,
) -> StreamOut {
    let screens = SandboxScreens {
        manager,
        sandbox_id,
    };
    // The person may be signing in to something.
    if !matches!(client_msg, StreamClientMessage::Scroll { .. })
        && let Err(message) = manager.expect_sign_in(sandbox_id.0)
    {
        return StreamOut::Json(StreamServerMessage::Error { message });
    }
    match route_input(picker.shown, &client_msg, &screens).await {
        Ok(ScreenSource::Desktop) => *desktop_input = true,
        Ok(ScreenSource::Browser) => {}
        Err(e) => {
            return StreamOut::Json(StreamServerMessage::Error {
                message: e.to_string(),
            });
        }
    }
    // Which key or where is never recorded, only that the person sent input.
    if let Ok(scope) = state.store.scope(principal.org_id).await {
        let _ = append_audit(
            &*scope,
            principal,
            "stream.control.input",
            &sandbox_id.to_string(),
        )
        .await;
    }
    picker.input_sent();
    match picker.next(&screens).await {
        Some(frame) => StreamOut::Frame(frame),
        None => StreamOut::Json(StreamServerMessage::Pong),
    }
}

async fn handle_sandbox_stream(
    state: ApiState,
    terminal: Option<Arc<SandboxManager>>,
    principal: AuthPrincipal,
    sandbox_id: SandboxId,
    mode: StreamMode,
    socket: WebSocket,
    kind: SandboxSocket,
) {
    let gw = StreamGateway::new(Arc::new(StoreLeaseAuthorizer {
        store: Arc::clone(&state.store),
        org_id: principal.org_id,
    }));
    let (mut sender, mut receiver) = socket.split();
    let pty = Uuid::new_v4();
    let sandbox_mgr = terminal;
    let pty_mgr = match sandbox_mgr
        .as_ref()
        .filter(|_| kind == SandboxSocket::Terminal)
    {
        Some(manager) => match async {
            let scope = state
                .store
                .scope(principal.org_id)
                .await
                .map_err(|e| uggla_sandbox::driver::DriverError::Runtime(e.to_string()))?;
            manager.prepare(&*scope, sandbox_id.0).await?;
            manager.ensure(sandbox_id.0).await
        }
        .await
        {
            Ok(id) => manager
                .driver()
                .pty_open(id, pty)
                .await
                .map(|()| Arc::clone(manager)),
            Err(e) => Err(e),
        }
        .map_err(|e| tracing::warn!(err = %e, "cannot open a sandbox terminal"))
        .ok(),
        None => None,
    };
    if sandbox_mgr.is_some() {
        let status_text = if matches!(mode, StreamMode::Control { .. }) {
            "Human control active (bot paused)"
        } else {
            "Live view connected (view-only; take control to type or click)"
        };
        if let Ok(raw) = serde_json::to_string(&StreamServerMessage::StatusLine {
            text: status_text.into(),
        }) {
            let _ = sender.send(AxumWsMsg::Text(raw.into())).await;
        }
    }
    let mut picker = ScreenPicker::default();
    // Set once this socket has sent desktop input: keys it pressed may still be down, so they
    // are let go of when control ends or the socket closes.
    let mut desktop_input = false;
    let mut lease_check = 0u32;
    // The bot's own commands, for the terminal socket: everything still kept, then what follows.
    let activity_mgr = sandbox_mgr
        .clone()
        .filter(|_| kind == SandboxSocket::Terminal);
    let mut activity_cursor: Option<u64> = None;
    let mut output = tokio::time::interval(std::time::Duration::from_millis(150));
    output.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut screen_tick = tokio::time::interval(std::time::Duration::from_millis(250));
    screen_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        let reply = tokio::select! {
            _ = output.tick(), if pty_mgr.is_some() || activity_mgr.is_some() => {
                let mut data = Vec::new();
                if let Some(manager) = &activity_mgr {
                    let (bytes, next) = manager.activity_since(sandbox_id.0, activity_cursor).await;
                    activity_cursor = Some(next);
                    data.extend(bytes);
                }
                if let Some(manager) = &pty_mgr {
                    match manager.driver().pty_read(sandbox_id, pty).await {
                        Ok(bytes) => data.extend(bytes),
                        Err(_) => break,
                    }
                }
                if data.is_empty() {
                    continue;
                }
                StreamOut::Json(StreamServerMessage::TerminalOutput { session_id: pty, data })
            }
            _ = screen_tick.tick(), if sandbox_mgr.is_some() && kind == SandboxSocket::Screen => {
                let Some(manager) = &sandbox_mgr else { continue };
                // About once a second, while keys may be held: when the lease has ended (hand
                // back, release or expiry), let go of them so the bot does not inherit a held
                // Ctrl or Shift.
                if desktop_input {
                    lease_check = lease_check.wrapping_add(1);
                    if lease_check.is_multiple_of(4)
                        && !control_still_held(&gw, &state, &principal, sandbox_id, &mode).await
                    {
                        let screens = SandboxScreens { manager, sandbox_id };
                        if let Err(e) = screens.release_desktop().await {
                            tracing::warn!(err = %e, "cannot release held desktop keys");
                        }
                        desktop_input = false;
                    }
                }
                let sources = SandboxScreens { manager, sandbox_id };
                match picker.next(&sources).await {
                    Some(frame) => StreamOut::Frame(frame),
                    None => continue,
                }
            }
            inbound = receiver.next() => {
                let txt = match inbound {
                    Some(Ok(AxumWsMsg::Text(txt))) => txt,
                    Some(Ok(AxumWsMsg::Close(_))) | Some(Err(_)) | None => break,
                    Some(Ok(_)) => continue,
                };
                StreamOut::Json(match serde_json::from_str::<StreamClientMessage>(&txt) {
                    Ok(StreamClientMessage::Close) => break,
                    Ok(StreamClientMessage::Ping) => StreamServerMessage::Pong,
                    // Choosing what to watch is not input: any viewer may, with or without
                    // control. Keys still held on the desktop are let go of when the person
                    // looks away from it, since their key-up would now go to the browser.
                    Ok(StreamClientMessage::ShowScreen { source }) => {
                        let Some(manager) = &sandbox_mgr else { continue };
                        let screens = SandboxScreens { manager, sandbox_id };
                        if desktop_input && source == Some(ScreenSource::Browser) {
                            if let Err(e) = screens.release_desktop().await {
                                tracing::warn!(err = %e, "cannot release held desktop keys");
                            }
                            desktop_input = false;
                        }
                        picker.want(source);
                        match picker.next(&screens).await {
                            Some(frame) => {
                                if sender
                                    .send(AxumWsMsg::Binary(frame.encode().into()))
                                    .await
                                    .is_err()
                                {
                                    break;
                                }
                                continue;
                            }
                            None => continue,
                        }
                    }
                    Ok(client_msg) => {
                        let current = lease_mode(&state, &principal, sandbox_id).await;
                        let effective = current.as_ref().unwrap_or(&mode);
                        if let Some(manager) = &sandbox_mgr {
                            manager.touch(sandbox_id.0).await;
                        }
                        match gw.authorize_input(sandbox_id, effective, &client_msg).await {
                            Err(e) => StreamServerMessage::Error { message: e.to_string() },
                            Ok(()) => match (&client_msg, &pty_mgr, &sandbox_mgr) {
                                (StreamClientMessage::TerminalInput { data, .. }, Some(manager), _) => {
                                    match manager.driver().pty_input(sandbox_id, pty, data.clone()).await {
                                        Ok(data) => StreamServerMessage::TerminalOutput {
                                            session_id: pty,
                                            data,
                                        },
                                        Err(e) => StreamServerMessage::Error { message: e.to_string() },
                                    }
                                }
                                (StreamClientMessage::TerminalInput { .. }, None, _) => {
                                    StreamServerMessage::Error {
                                        message: "no sandbox terminal is available".into(),
                                    }
                                }
                                (
                                    StreamClientMessage::Pointer { .. }
                                    | StreamClientMessage::Key { .. }
                                    | StreamClientMessage::Scroll { .. },
                                    _,
                                    Some(manager),
                                ) => {
                                    match forward_display_input(
                                        &state,
                                        &principal,
                                        manager,
                                        sandbox_id,
                                        client_msg,
                                        &mut picker,
                                        &mut desktop_input,
                                    )
                                    .await
                                    {
                                        StreamOut::Json(msg) => msg,
                                        StreamOut::Frame(frame) => {
                                            if sender
                                                .send(AxumWsMsg::Binary(frame.encode().into()))
                                                .await
                                                .is_err()
                                            {
                                                break;
                                            }
                                            continue;
                                        }
                                    }
                                }
                                _ => StreamServerMessage::Pong,
                            },
                        }
                    }
                    Err(e) => StreamServerMessage::Error {
                        message: format!("invalid stream frame: {e}"),
                    },
                })
            }
        };
        let sent = match reply {
            StreamOut::Json(msg) => match serde_json::to_string(&msg) {
                Ok(raw) => sender.send(AxumWsMsg::Text(raw.into())).await,
                Err(_) => continue,
            },
            // Binary, so an image costs its own size; the header names the source.
            StreamOut::Frame(frame) => sender.send(AxumWsMsg::Binary(frame.encode().into())).await,
        };
        if sent.is_err() {
            break;
        }
    }
    if let Some(manager) = sandbox_mgr.as_ref().filter(|_| desktop_input) {
        let screens = SandboxScreens {
            manager,
            sandbox_id,
        };
        if let Err(e) = screens.release_desktop().await {
            tracing::warn!(err = %e, "cannot release held desktop keys");
        }
    }
    if let Some(manager) = pty_mgr {
        let _ = manager.driver().pty_close(sandbox_id, pty).await;
    }
}

#[cfg(test)]
mod screen_picker_tests {
    use std::sync::Mutex;

    use super::*;
    use uggla_sandbox::driver::DriverError;
    use uggla_sandbox::stream::DesktopFrame;
    use uggla_sandbox::stream::ScreenFormat;

    /// A bot computer whose desktop and browser are set by the test. Records each `force`.
    #[derive(Default)]
    struct FakeScreens {
        desktop: Mutex<Option<DesktopFrame>>,
        desktop_fails: Mutex<bool>,
        png: Mutex<Vec<u8>>,
        forces: Mutex<Vec<bool>>,
        last_sent: Mutex<Option<DesktopFrame>>,
    }

    impl FakeScreens {
        fn browser(&self, png: &[u8]) {
            *self.png.lock().unwrap() = png.to_vec();
        }
        fn start_desktop(&self, fill: u8) {
            *self.desktop.lock().unwrap() = Some(DesktopFrame {
                width: 1280,
                height: 800,
                jpeg: vec![0xFF, 0xD8, fill],
            });
        }
        fn stop_desktop(&self) {
            *self.desktop.lock().unwrap() = None;
            *self.last_sent.lock().unwrap() = None;
        }
    }

    #[async_trait]
    impl ScreenSources for FakeScreens {
        async fn desktop(&self, force: bool) -> Result<DesktopScreen, DriverError> {
            self.forces.lock().unwrap().push(force);
            if *self.desktop_fails.lock().unwrap() {
                return Err(DriverError::Runtime("guest busy".into()));
            }
            let current = self.desktop.lock().unwrap().clone();
            let Some(frame) = current else {
                return Ok(DesktopScreen::NotRunning);
            };
            let mut last = self.last_sent.lock().unwrap();
            if !force && last.as_ref() == Some(&frame) {
                return Ok(DesktopScreen::Unchanged);
            }
            *last = Some(frame.clone());
            Ok(DesktopScreen::Frame(frame))
        }
        async fn browser_png(&self) -> Result<Vec<u8>, DriverError> {
            Ok(self.png.lock().unwrap().clone())
        }
    }

    #[tokio::test]
    async fn shows_the_browser_until_a_desktop_runs_then_the_desktop() {
        let screens = FakeScreens::default();
        let mut picker = ScreenPicker::default();
        screens.browser(b"page-1");

        let first = picker.next(&screens).await.unwrap();
        assert_eq!(first.source, ScreenSource::Browser);
        assert_eq!(first.format, ScreenFormat::Png);
        assert!(
            picker.next(&screens).await.is_none(),
            "unchanged page resent"
        );

        screens.start_desktop(1);
        let desk = picker.next(&screens).await.unwrap();
        assert_eq!(desk.source, ScreenSource::Desktop);
        assert_eq!(desk.format, ScreenFormat::Jpeg);
        assert_eq!((desk.width, desk.height), (1280, 800));
        assert!(
            picker.next(&screens).await.is_none(),
            "unchanged desktop resent"
        );

        // Only the first desktop request of a viewer is forced.
        let forces = screens.forces.lock().unwrap().clone();
        assert_eq!(forces, [true, true, true, false]);

        screens.start_desktop(2);
        assert_eq!(
            picker.next(&screens).await.unwrap().source,
            ScreenSource::Desktop
        );

        // The desktop goes away: the same page is shown again, labelled as the browser.
        screens.stop_desktop();
        let back = picker.next(&screens).await.unwrap();
        assert_eq!(back.source, ScreenSource::Browser);
        assert_eq!(back.image, b"page-1");
    }

    #[tokio::test]
    async fn the_person_can_choose_the_browser_or_the_desktop() {
        let screens = FakeScreens::default();
        let mut picker = ScreenPicker::default();
        screens.browser(b"page-1");
        screens.start_desktop(1);
        assert_eq!(
            picker.next(&screens).await.unwrap().source,
            ScreenSource::Desktop
        );

        // The browser page, although a desktop runs. The desktop is not even asked.
        picker.want(Some(ScreenSource::Browser));
        let asked = screens.forces.lock().unwrap().len();
        let page = picker.next(&screens).await.unwrap();
        assert_eq!(page.source, ScreenSource::Browser);
        assert_eq!(screens.forces.lock().unwrap().len(), asked);
        assert!(picker.next(&screens).await.is_none());

        // Back to the desktop: a whole frame, not "unchanged".
        picker.want(Some(ScreenSource::Desktop));
        let desk = picker.next(&screens).await.unwrap();
        assert_eq!(desk.source, ScreenSource::Desktop);
        assert_eq!(screens.forces.lock().unwrap().last(), Some(&true));

        // Asking for the desktop when none runs still shows something: the browser page.
        screens.stop_desktop();
        picker.want(Some(ScreenSource::Desktop));
        assert_eq!(
            picker.next(&screens).await.unwrap().source,
            ScreenSource::Browser
        );

        // And input follows what is on view.
        picker.want(Some(ScreenSource::Browser));
        let _ = picker.next(&screens).await;
        assert_eq!(picker.shown, Some(ScreenSource::Browser));
    }

    #[tokio::test]
    async fn a_desktop_that_cannot_be_read_falls_back_to_the_browser() {
        let screens = FakeScreens::default();
        screens.browser(b"page");
        *screens.desktop_fails.lock().unwrap() = true;
        let mut picker = ScreenPicker::default();
        assert_eq!(
            picker.next(&screens).await.unwrap().source,
            ScreenSource::Browser
        );
    }

    #[tokio::test]
    async fn an_empty_browser_and_no_desktop_send_nothing() {
        let screens = FakeScreens::default();
        let mut picker = ScreenPicker::default();
        assert!(picker.next(&screens).await.is_none());
    }

    #[tokio::test]
    async fn input_makes_the_next_browser_frame_go_out_even_if_unchanged() {
        let screens = FakeScreens::default();
        screens.browser(b"page");
        let mut picker = ScreenPicker::default();
        assert!(picker.next(&screens).await.is_some());
        assert!(picker.next(&screens).await.is_none());
        picker.input_sent();
        assert!(picker.next(&screens).await.is_some());
    }

    /// Records where each piece of input went.
    #[derive(Default)]
    struct FakeInput {
        sent: Mutex<Vec<(&'static str, StreamClientMessage)>>,
        releases: Mutex<u32>,
    }

    #[async_trait]
    impl DisplayInput for FakeInput {
        async fn browser(&self, msg: &StreamClientMessage) -> Result<(), DriverError> {
            self.sent.lock().unwrap().push(("browser", msg.clone()));
            Ok(())
        }
        async fn desktop(&self, msg: &StreamClientMessage) -> Result<(), DriverError> {
            self.sent.lock().unwrap().push(("desktop", msg.clone()));
            Ok(())
        }
        async fn release_desktop(&self) -> Result<(), DriverError> {
            *self.releases.lock().unwrap() += 1;
            Ok(())
        }
    }

    #[tokio::test]
    async fn input_goes_to_the_screen_on_view() {
        let input = FakeInput::default();
        let click = StreamClientMessage::Pointer {
            x: 10,
            y: 20,
            button: 2,
        };
        let key = StreamClientMessage::Key {
            key: "Control".into(),
            pressed: true,
        };
        assert_eq!(
            route_input(Some(ScreenSource::Desktop), &click, &input)
                .await
                .unwrap(),
            ScreenSource::Desktop
        );
        assert_eq!(
            route_input(Some(ScreenSource::Desktop), &key, &input)
                .await
                .unwrap(),
            ScreenSource::Desktop
        );
        assert_eq!(
            route_input(Some(ScreenSource::Browser), &click, &input)
                .await
                .unwrap(),
            ScreenSource::Browser
        );
        // Before the first frame, input goes to the browser as it always has.
        assert_eq!(
            route_input(None, &click, &input).await.unwrap(),
            ScreenSource::Browser
        );
        let sent = input.sent.lock().unwrap();
        let places: Vec<_> = sent.iter().map(|(p, _)| *p).collect();
        assert_eq!(places, ["desktop", "desktop", "browser", "browser"]);
        assert_eq!(sent[0].1, click);
        assert_eq!(sent[1].1, key);
    }
}
