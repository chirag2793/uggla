use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Json;
use axum::extract::{Extension, Path as AxumPath, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uggla_core::SandboxId;
use uggla_sandbox::driver::DriverError;
use uggla_store::{
    BotEgressRuleRecord, BotFileDirection, BotFileRecord, EgressRuleEffect, HelpRequestRecord,
    HelpRequestState, OrgScope, RunRecord, RunState,
};
use uuid::Uuid;

use crate::api::{
    ApiError, ApiState, AuthPrincipal, GovernanceHandles, RUN_LEASE_SECS, append_audit,
    authenticate, run_model, spawn_run_execution,
};
use crate::automation::receipts;
use crate::context::AgentEvent;
use crate::sandbox::{MAX_BOT_FILE_BYTES, SandboxManager, sanitize_bot_filename};

#[derive(Debug, Deserialize)]
pub(crate) struct ResolveHelpReq {
    #[serde(default)]
    pub help_request_id: Option<Uuid>,
    #[serde(default = "default_accept_true")]
    pub accept: bool,
}

fn default_accept_true() -> bool {
    true
}

#[derive(Debug, Deserialize)]
pub(crate) struct UploadBotFileReq {
    pub filename: String,
    pub content_base64: String,
    #[serde(default)]
    pub run_id: Option<Uuid>,
    #[serde(default)]
    pub direction: Option<BotFileDirection>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct UpsertEgressRuleReq {
    pub domain_suffix: String,
    pub effect: EgressRuleEffect,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct BotFileView {
    #[serde(flatten)]
    pub record: BotFileRecord,
    pub tainted: bool,
}

impl From<BotFileRecord> for BotFileView {
    fn from(record: BotFileRecord) -> Self {
        let tainted = record.direction == BotFileDirection::FromBot;
        Self { record, tainted }
    }
}

fn fallback_workspaces_root() -> PathBuf {
    // The temp folder is shared between accounts, so `private_root` closes this to the current
    // user before anything in it is read or written.
    // nosemgrep: rust.lang.security.temp-dir.temp-dir
    std::env::temp_dir().join("uggla-workspaces")
}

fn fallback_workspace_dir(bot_id: Uuid) -> PathBuf {
    fallback_workspaces_root().join(bot_id.to_string())
}

/// Creates `root` if needed and limits it to the current user. Fails when another account owns
/// it, so files are never exchanged through a folder somebody else controls.
fn private_root(root: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(root)?;
    uggla_core::private_fs::restrict_to_owner(root)
}

pub(crate) fn host_workspace_dir(
    gov: &GovernanceHandles,
    bot_id: Uuid,
) -> Result<PathBuf, ApiError> {
    if let Some(manager) = gov.sandboxes.as_ref() {
        return Ok(manager.workspace_dir_for(bot_id));
    }
    private_root(&fallback_workspaces_root()).map_err(|e| ApiError::internal(e.to_string()))?;
    Ok(fallback_workspace_dir(bot_id))
}

/// The bot computers, when only the guest can see a bot's files (a microVM's own disk).
pub(crate) fn guest_only_files(gov: &GovernanceHandles) -> Option<&Arc<SandboxManager>> {
    gov.sandboxes.as_ref().filter(|sb| !sb.files_on_host())
}

/// A file could not be reached through the guest: it is not there, or the computer did not start.
pub(crate) fn computer_unavailable(err: DriverError) -> ApiError {
    use uggla_sandbox::protocol::ProtocolErrorCode;
    match err {
        DriverError::Protocol {
            code: ProtocolErrorCode::Timeout,
            message,
        } => ApiError::new(StatusCode::GATEWAY_TIMEOUT, message),
        DriverError::Protocol { .. } => ApiError::not_found("file not found"),
        other => {
            tracing::warn!(%other, "a bot's files could not be reached");
            ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "the bot's computer is not available right now",
            )
        }
    }
}

fn ensure_confined_child(root: &Path, filename: &str) -> Result<PathBuf, ApiError> {
    let safe = sanitize_bot_filename(filename).map_err(ApiError::bad_request)?;
    std::fs::create_dir_all(root).map_err(|e| ApiError::internal(e.to_string()))?;
    let canonical_root =
        std::fs::canonicalize(root).map_err(|e| ApiError::internal(e.to_string()))?;
    let candidate = canonical_root.join(&safe);
    if candidate
        .parent()
        .is_none_or(|p| p != canonical_root.as_path())
    {
        return Err(ApiError::bad_request("invalid file path"));
    }
    // The bot can write to this folder. A link it left there would lead this process, with the
    // person's rights, to any file on the machine.
    match std::fs::symlink_metadata(&candidate) {
        Ok(meta) if !meta.is_file() => Err(ApiError::bad_request(
            "that name is taken in the bot's folder by something that is not a file",
        )),
        _ => Ok(candidate),
    }
}

/// Writes a new file beside `path` and moves it there, so a link that appears at `path` in the
/// meantime is replaced rather than followed.
fn write_in_place(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    let part = path.with_file_name(format!(".upload-{}", Uuid::new_v4().simple()));
    let written = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&part)
        .and_then(|mut file| file.write_all(bytes))
        .and_then(|()| std::fs::rename(&part, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    written
}

/// Reads a regular file and nothing else. The open file is compared with what is at `path`, so a
/// link put there after the check is noticed.
fn read_in_place(path: &Path) -> std::io::Result<Vec<u8>> {
    use std::io::Read as _;
    let not_a_file = || std::io::Error::from(std::io::ErrorKind::InvalidInput);
    if !std::fs::symlink_metadata(path)?.is_file() {
        return Err(not_a_file());
    }
    let mut file = std::fs::File::open(path)?;
    let now = std::fs::symlink_metadata(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        let opened = file.metadata()?;
        if (opened.dev(), opened.ino()) != (now.dev(), now.ino()) {
            return Err(not_a_file());
        }
    }
    if !now.is_file() {
        return Err(not_a_file());
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn normalize_domain_suffix(raw: &str) -> Result<String, ApiError> {
    let trimmed = raw.trim().trim_start_matches('.').to_ascii_lowercase();
    if trimmed.is_empty()
        || trimmed.len() > 253
        || trimmed.contains(['/', '\\', ':', '*', '?', ' '])
    {
        return Err(ApiError::bad_request("invalid domain suffix"));
    }
    Ok(trimmed)
}

pub(crate) async fn list_run_help(
    State(state): State<ApiState>,
    headers: HeaderMap,
    AxumPath(run_id): AxumPath<Uuid>,
) -> Result<Json<Vec<HelpRequestRecord>>, ApiError> {
    let (_principal, scope) = authenticate(&state, &headers).await?;
    if scope.runs().get(run_id).await?.is_none() {
        return Err(ApiError::not_found("run not found"));
    }
    let rows = scope.computer().list_help_requests_for_run(run_id).await?;
    Ok(Json(rows))
}

/// Starts a run again that stopped for a person who has now answered.
pub(crate) async fn carry_on(
    state: &ApiState,
    gov: &Arc<GovernanceHandles>,
    principal: AuthPrincipal,
    scope: &dyn OrgScope,
    run: &RunRecord,
    reason: &str,
) -> Result<(), ApiError> {
    let Some(model) = run_model(gov, scope, run).await else {
        return Err(ApiError::internal("cannot tell which model the run used"));
    };
    let claimed = scope
        .runs()
        .claim(run.id, &gov.worker_id, Utc::now(), RUN_LEASE_SECS)
        .await?;
    scope
        .runs()
        .update_state(run.id, RunState::Queued, run.tainted, None)
        .await?;
    let _ = state
        .ws_hub
        .publish(
            run.session_id,
            AgentEvent::RunState {
                run_id: run.id,
                state: RunState::Queued,
                reason: Some(reason.into()),
            },
        )
        .await;
    if claimed {
        spawn_run_execution(
            state.clone(),
            Arc::clone(gov),
            principal,
            run.session_id,
            run.id,
            model,
        )
        .await;
    }
    Ok(())
}

pub(crate) async fn resolve_run_help(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    AxumPath(run_id): AxumPath<Uuid>,
    Json(req): Json<ResolveHelpReq>,
) -> Result<Json<HelpRequestRecord>, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let Some(run) = scope.runs().get(run_id).await? else {
        return Err(ApiError::not_found("run not found"));
    };
    let all = scope.computer().list_help_requests_for_run(run_id).await?;
    let target = match req.help_request_id {
        Some(hid) => all.into_iter().find(|r| r.id == hid),
        None => all
            .into_iter()
            .rfind(|r| r.state == HelpRequestState::Waiting),
    }
    .ok_or_else(|| ApiError::not_found("waiting help request not found"))?;

    if target.state != HelpRequestState::Waiting {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "help request already resolved",
        ));
    }
    let next_state = if req.accept {
        HelpRequestState::Done
    } else {
        HelpRequestState::Declined
    };
    let changed = scope
        .computer()
        .transition_help_request(target.id, HelpRequestState::Waiting, next_state)
        .await?;
    if !changed {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "help request state changed concurrently",
        ));
    }
    append_audit(&*scope, &principal, "help.resolved", &run_id.to_string()).await?;

    if run.state == RunState::NeedsAttention {
        if req.accept {
            carry_on(&state, &gov, principal, &*scope, &run, "help_resolved").await?;
        } else {
            scope
                .runs()
                .update_state(run.id, RunState::Cancelled, run.tainted, Some(Utc::now()))
                .await?;
            let _ = state
                .ws_hub
                .publish(
                    run.session_id,
                    AgentEvent::RunState {
                        run_id: run.id,
                        state: RunState::Cancelled,
                        reason: Some("help_declined".into()),
                    },
                )
                .await;
            receipts::settle_quietly(&*scope, &gov.automation, run.id).await;
        }
    }

    let updated = scope
        .computer()
        .get_help_request(target.id)
        .await?
        .ok_or_else(|| ApiError::not_found("help request disappeared"))?;
    Ok(Json(updated))
}

pub(crate) async fn list_bot_files(
    State(state): State<ApiState>,
    headers: HeaderMap,
    AxumPath(bot_id): AxumPath<Uuid>,
) -> Result<Json<Vec<BotFileView>>, ApiError> {
    let (_principal, scope) = authenticate(&state, &headers).await?;
    if scope.bots().get(bot_id).await?.is_none() {
        return Err(ApiError::not_found("bot not found"));
    }
    let files = scope
        .computer()
        .list_bot_files(bot_id)
        .await?
        .into_iter()
        .map(BotFileView::from)
        .collect();
    Ok(Json(files))
}

pub(crate) async fn upload_bot_file(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    AxumPath(bot_id): AxumPath<Uuid>,
    Json(req): Json<UploadBotFileReq>,
) -> Result<(StatusCode, Json<BotFileView>), ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    if scope.bots().get(bot_id).await?.is_none() {
        return Err(ApiError::not_found("bot not found"));
    }
    let safe_name = sanitize_bot_filename(&req.filename).map_err(ApiError::bad_request)?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(req.content_base64.trim())
        .map_err(|_| ApiError::bad_request("invalid base64 payload"))?;
    if bytes.len() > MAX_BOT_FILE_BYTES {
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            format!("file exceeds {MAX_BOT_FILE_BYTES} byte limit"),
        ));
    }

    if let Some(sb) = guest_only_files(&gov) {
        sb.write_file(&*scope, bot_id, &safe_name, &bytes)
            .await
            .map_err(computer_unavailable)?;
    } else {
        let workspace = host_workspace_dir(&gov, bot_id)?;
        let path = ensure_confined_child(&workspace, &safe_name)?;
        write_in_place(&path, &bytes).map_err(|e| ApiError::internal(e.to_string()))?;
    }

    if let Some(sb) = gov.sandboxes.as_ref().filter(|sb| sb.files_on_host()) {
        let sbx_id = SandboxId::from_uuid(bot_id);
        if sb.driver().health(sbx_id).await.is_ok() {
            let _ = sb.driver().put_file(sbx_id, &safe_name, &bytes).await;
        }
    }

    let digest: [u8; 32] = Sha256::digest(&bytes).into();
    let direction = req.direction.unwrap_or(BotFileDirection::FromUser);
    let rec = BotFileRecord {
        id: Uuid::new_v4(),
        org_id: scope.org_id(),
        bot_id,
        run_id: req.run_id,
        name: safe_name,
        size_bytes: bytes.len() as i64,
        digest,
        direction,
        created_at: Utc::now(),
    };
    scope.computer().record_bot_file(rec.clone()).await?;
    append_audit(
        &*scope,
        &principal,
        "bot.file.transfer",
        &bot_id.to_string(),
    )
    .await?;
    Ok((StatusCode::CREATED, Json(BotFileView::from(rec))))
}

pub(crate) async fn download_bot_file(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    AxumPath((bot_id, file_id)): AxumPath<(Uuid, Uuid)>,
) -> Result<Response, ApiError> {
    let (_principal, scope) = authenticate(&state, &headers).await?;
    let Some(rec) = scope.computer().get_bot_file(file_id).await? else {
        return Err(ApiError::not_found("file not found"));
    };
    if rec.bot_id != bot_id {
        return Err(ApiError::not_found("file not found"));
    }
    let safe_name = sanitize_bot_filename(&rec.name).map_err(ApiError::bad_request)?;

    let bytes = if let Some(sb) = guest_only_files(&gov) {
        sb.read_file(&*scope, bot_id, &safe_name)
            .await
            .map_err(computer_unavailable)?
    } else if let Some(ref sb) = gov.sandboxes {
        let sbx_id = SandboxId::from_uuid(bot_id);
        match sb.driver().get_file(sbx_id, &safe_name).await {
            Ok(b) => b,
            Err(_) => {
                let workspace = host_workspace_dir(&gov, bot_id)?;
                let path = ensure_confined_child(&workspace, &safe_name)?;
                read_in_place(&path).map_err(|_| ApiError::not_found("file bytes not found"))?
            }
        }
    } else {
        let workspace = host_workspace_dir(&gov, bot_id)?;
        let path = ensure_confined_child(&workspace, &safe_name)?;
        read_in_place(&path).map_err(|_| ApiError::not_found("file bytes not found"))?
    };

    if bytes.len() > MAX_BOT_FILE_BYTES {
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            format!("file exceeds {MAX_BOT_FILE_BYTES} byte limit"),
        ));
    }

    let ct = HeaderValue::from_static("application/octet-stream");
    let disp_val = format!("attachment; filename=\"{safe_name}\"");
    let cd =
        HeaderValue::from_str(&disp_val).unwrap_or_else(|_| HeaderValue::from_static("attachment"));

    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, ct),
            (header::CONTENT_DISPOSITION, cd),
        ],
        bytes,
    )
        .into_response())
}

pub(crate) async fn clear_bot_profile(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    AxumPath(bot_id): AxumPath<Uuid>,
) -> Result<StatusCode, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let Some(bot) = scope.bots().get(bot_id).await? else {
        return Err(ApiError::not_found("bot not found"));
    };
    // The stored id names the files to delete, not the one from the request.
    let bot_id = bot.id;
    let _ = scope.computer().delete_browser_profile(bot_id).await?;
    if let Some(ref sb) = gov.sandboxes {
        sb.clear_browser_profile(&*scope, bot_id)
            .await
            .map_err(computer_unavailable)?;
    }
    append_audit(
        &*scope,
        &principal,
        "bot.profile.cleared",
        &bot_id.to_string(),
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn list_bot_egress_rules(
    State(state): State<ApiState>,
    headers: HeaderMap,
    AxumPath(bot_id): AxumPath<Uuid>,
) -> Result<Json<Vec<BotEgressRuleRecord>>, ApiError> {
    let (_principal, scope) = authenticate(&state, &headers).await?;
    if scope.bots().get(bot_id).await?.is_none() {
        return Err(ApiError::not_found("bot not found"));
    }
    let rules = scope.computer().list_egress_rules(bot_id).await?;
    Ok(Json(rules))
}

pub(crate) async fn upsert_bot_egress_rule(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    AxumPath(bot_id): AxumPath<Uuid>,
    Json(req): Json<UpsertEgressRuleReq>,
) -> Result<Json<BotEgressRuleRecord>, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    if scope.bots().get(bot_id).await?.is_none() {
        return Err(ApiError::not_found("bot not found"));
    }
    let suffix = normalize_domain_suffix(&req.domain_suffix)?;
    let rule = BotEgressRuleRecord {
        bot_id,
        org_id: scope.org_id(),
        suffix,
        effect: req.effect,
    };
    scope.computer().upsert_egress_rule(rule.clone()).await?;
    apply_egress_rules(&gov, &*scope, bot_id).await?;
    append_audit(
        &*scope,
        &principal,
        "bot.egress.updated",
        &bot_id.to_string(),
    )
    .await?;
    Ok(Json(rule))
}

/// Applies the bot's stored rules to its running computer, so a change takes effect on the next
/// connection instead of the next restart.
pub(crate) async fn apply_egress_rules(
    gov: &GovernanceHandles,
    scope: &dyn uggla_store::OrgScope,
    bot_id: Uuid,
) -> Result<(), ApiError> {
    if let Some(sb) = &gov.sandboxes {
        sb.prepare(scope, bot_id)
            .await
            .map_err(|e| ApiError::internal(e.to_string()))?;
    }
    Ok(())
}

pub(crate) async fn delete_bot_egress_rule(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    AxumPath((bot_id, suffix)): AxumPath<(Uuid, String)>,
) -> Result<StatusCode, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let normalized = normalize_domain_suffix(&suffix)?;
    if !scope
        .computer()
        .delete_egress_rule(bot_id, &normalized)
        .await?
    {
        return Err(ApiError::not_found("egress rule not found"));
    }
    apply_egress_rules(&gov, &*scope, bot_id).await?;
    append_audit(
        &*scope,
        &principal,
        "bot.egress.deleted",
        &bot_id.to_string(),
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize)]
pub(crate) struct EnableLocalBrowserReq {
    /// How long the grant lasts, in minutes. Default 60, at most 480.
    pub ttl_minutes: Option<i64>,
}

fn local_browser_manager(
    gov: &GovernanceHandles,
) -> Result<&Arc<crate::local_browser::LocalBrowserManager>, ApiError> {
    gov.sandboxes
        .as_ref()
        .map(|sb| sb.local_browser())
        .ok_or_else(|| {
            ApiError::bad_request("computers are not enabled on this server (UGGLA_SANDBOX)")
        })
}

/// Whether a bot's computer is running. It goes to sleep after a while unused, and wakes when
/// the bot needs it or the person asks.
#[derive(Debug, Serialize)]
pub(crate) struct ComputerStatus {
    /// `awake`, `asleep`, or `unavailable` when this server has no computers.
    state: &'static str,
    /// The container service runs as root on this machine, so a program that broke out of a
    /// computer would be root too.
    rootful: bool,
}

impl ComputerStatus {
    async fn of(sandboxes: Option<&Arc<SandboxManager>>, state: &'static str) -> Self {
        let rootful = match sandboxes {
            Some(sb) => sb.driver().host_is_root().await,
            None => false,
        };
        Self { state, rootful }
    }
}

pub(crate) async fn computer_status(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    AxumPath(bot_id): AxumPath<Uuid>,
) -> Result<Json<ComputerStatus>, ApiError> {
    let (_principal, scope) = authenticate(&state, &headers).await?;
    if scope.bots().get(bot_id).await?.is_none() {
        return Err(ApiError::not_found("bot not found"));
    }
    let state = match &gov.sandboxes {
        None => "unavailable",
        Some(sb) if sb.is_awake(bot_id).await => "awake",
        Some(_) => "asleep",
    };
    Ok(Json(
        ComputerStatus::of(gov.sandboxes.as_ref(), state).await,
    ))
}

/// Starts the bot's computer, for a person who wants to look at it before the bot needs it.
pub(crate) async fn wake_computer(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    AxumPath(bot_id): AxumPath<Uuid>,
) -> Result<Json<ComputerStatus>, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    if scope.bots().get(bot_id).await?.is_none() {
        return Err(ApiError::not_found("bot not found"));
    }
    let sandboxes = gov.sandboxes.as_ref().ok_or_else(|| {
        ApiError::bad_request("computers are not enabled on this server (UGGLA_SANDBOX)")
    })?;
    apply_egress_rules(&gov, &*scope, bot_id).await?;
    sandboxes
        .ensure(bot_id)
        .await
        .map_err(|e| ApiError::internal(format!("could not wake the computer: {e}")))?;
    append_audit(
        &*scope,
        &principal,
        "bot.computer.woken",
        &bot_id.to_string(),
    )
    .await?;
    Ok(Json(ComputerStatus::of(Some(sandboxes), "awake").await))
}

pub(crate) async fn local_browser_status(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    AxumPath(bot_id): AxumPath<Uuid>,
) -> Result<Json<crate::local_browser::LocalBrowserStatus>, ApiError> {
    let (_principal, scope) = authenticate(&state, &headers).await?;
    if scope.bots().get(bot_id).await?.is_none() {
        return Err(ApiError::not_found("bot not found"));
    }
    Ok(Json(local_browser_manager(&gov)?.status(bot_id).await))
}

/// Grants the bot the local browser for a limited time. This is the user's explicit consent;
/// there is no other way to turn it on.
pub(crate) async fn enable_local_browser(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    AxumPath(bot_id): AxumPath<Uuid>,
    Json(req): Json<EnableLocalBrowserReq>,
) -> Result<Json<crate::local_browser::LocalBrowserStatus>, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let bot = scope
        .bots()
        .get(bot_id)
        .await?
        .ok_or_else(|| ApiError::not_found("bot not found"))?;
    let status = local_browser_manager(&gov)?
        .enable(bot_id, Some(&bot.name), req.ttl_minutes)
        .await
        .map_err(ApiError::bad_request)?;
    // Load the bot's site rules now, so they apply from its first page.
    apply_egress_rules(&gov, &*scope, bot_id).await?;
    append_audit(
        &*scope,
        &principal,
        "bot.local_browser.enabled",
        &bot_id.to_string(),
    )
    .await?;
    Ok(Json(status))
}

#[derive(Serialize)]
pub(crate) struct LocalBrowserFocus {
    /// `false` when the window has not opened yet: it opens on the bot's first page.
    shown: bool,
}

/// Brings the bot's local browser window to the front, so the user can watch it or sign in.
pub(crate) async fn focus_local_browser(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    AxumPath(bot_id): AxumPath<Uuid>,
) -> Result<Json<LocalBrowserFocus>, ApiError> {
    let (_principal, scope) = authenticate(&state, &headers).await?;
    if scope.bots().get(bot_id).await?.is_none() {
        return Err(ApiError::not_found("bot not found"));
    }
    let shown = local_browser_manager(&gov)?
        .bring_to_front(bot_id)
        .await
        .map_err(ApiError::bad_request)?;
    Ok(Json(LocalBrowserFocus { shown }))
}

/// The kill switch: ends the grant and closes the window at once. Safe to call when off.
pub(crate) async fn revoke_local_browser(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    AxumPath(bot_id): AxumPath<Uuid>,
) -> Result<StatusCode, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    if scope.bots().get(bot_id).await?.is_none() {
        return Err(ApiError::not_found("bot not found"));
    }
    if local_browser_manager(&gov)?.revoke(bot_id).await {
        append_audit(
            &*scope,
            &principal,
            "bot.local_browser.revoked",
            &bot_id.to_string(),
        )
        .await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) fn openapi_paths() -> serde_json::Value {
    serde_json::json!({
        "/v1/runs/{id}/help": {
            "get": {"summary": "List help requests for run"}
        },
        "/v1/runs/{id}/help/resolve": {
            "post": {"summary": "Mark human help request done or declined and resume run"}
        },
        "/v1/bots/{id}/files": {
            "get": {"summary": "List bot computer uploaded/downloaded files"},
            "post": {"summary": "Upload a file into the bot workspace"}
        },
        "/v1/bots/{id}/files/{file_id}": {
            "get": {"summary": "Download a bot computer file with size and path confinement checks"}
        },
        "/v1/bots/{id}/profile": {
            "delete": {"summary": "Clear persistent encrypted browser profile for bot"}
        },
        "/v1/bots/{id}/egress": {
            "get": {"summary": "List per-bot egress allow/block domain suffix rules"},
            "put": {"summary": "Add or update a per-bot egress domain suffix rule"}
        },
        "/v1/bots/{id}/local-browser": {
            "get": {"summary": "Whether the bot may use the visible local browser, and until when"},
            "post": {"summary": "Grant the bot the local browser for a limited time (explicit user consent)"},
            "delete": {"summary": "Revoke the grant and close the local browser window"}
        },
        "/v1/bots/{id}/egress/{suffix}": {
            "delete": {"summary": "Remove a per-bot egress domain suffix rule"}
        }
    })
}

pub(crate) async fn cleanup_bot_computer(
    scope: &dyn uggla_store::OrgScope,
    sandboxes: Option<&Arc<SandboxManager>>,
    bot_id: Uuid,
) {
    let _ = scope.computer().delete_browser_profile(bot_id).await;
    let _ = scope.computer().delete_bot_files_for_bot(bot_id).await;
    let _ = std::fs::remove_dir_all(fallback_workspace_dir(bot_id));
    if let Some(sb) = sandboxes {
        sb.delete_bot_computer_state(bot_id).await;
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn the_shared_temp_root_is_closed_to_other_accounts() {
        let root = std::env::temp_dir() // nosemgrep
            .join(format!("uggla-private-root-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();
        super::private_root(&root).unwrap();
        let mode = std::fs::metadata(&root).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
        std::fs::remove_dir_all(&root).unwrap();
    }
}

#[cfg(all(test, unix))]
mod planted_link_tests {
    use super::*;

    #[test]
    fn a_link_the_bot_left_is_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        let (mine, bots) = (dir.path().join("mine"), dir.path().join("bot"));
        std::fs::write(&mine, b"private").unwrap();
        std::fs::create_dir(&bots).unwrap();
        let link = bots.join("report.csv");
        std::os::unix::fs::symlink(&mine, &link).unwrap();

        let refused = ensure_confined_child(&bots, "report.csv").err().unwrap();
        assert_eq!(refused.into_response().status(), StatusCode::BAD_REQUEST);
        // Also when the link appears after that check.
        assert!(read_in_place(&link).is_err());
        write_in_place(&link, b"upload").unwrap();
        assert_eq!(std::fs::read(&mine).unwrap(), b"private");
        assert_eq!(read_in_place(&link).unwrap(), b"upload");
        assert_eq!(std::fs::read_dir(&bots).unwrap().count(), 1);

        let path = ensure_confined_child(&bots, "report.csv").ok().unwrap();
        write_in_place(&path, b"newer").unwrap();
        assert_eq!(read_in_place(&path).unwrap(), b"newer");
    }
}
