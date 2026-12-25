//! Approvals waiting for a person, and their decisions.

use std::collections::HashMap;
use std::sync::Arc;

use axum::Json;
use axum::extract::{Extension, Path, State};
use axum::http::{HeaderMap, StatusCode};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use uggla_approvals::queue::ApprovalService;
use uggla_store::{ApprovalRecord, OrgScope, RunState};
use uuid::Uuid;

use super::{
    ApiError, ApiState, AuthPrincipal, GovernanceHandles, RUN_LEASE_SECS, authenticate, run_model,
    spawn_run_execution,
};
use crate::automation::receipts;
use crate::context::AgentEvent;
use crate::tasks;

#[derive(Debug, Deserialize)]
pub struct DecideApprovalReq {
    pub approve: bool,
    #[serde(default = "default_decision_scope")]
    pub scope: String,
    pub request_hash_hex: Option<String>,
    pub tool_glob: Option<String>,
    pub origin_matcher: Option<String>,
}

fn default_decision_scope() -> String {
    "once".to_string()
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ApprovalView {
    pub id: Uuid,
    pub run_id: Uuid,
    pub step_no: i32,
    pub request_hash_hex: String,
    pub summary: String,
    pub risk_class: String,
    pub origin: Option<String>,
    pub tainted: bool,
    pub state: String,
    pub decision_scope: Option<String>,
    pub expires_at: String,
    /// The bot that asked, so the person knows who wants to act (004 US4).
    pub bot_id: Option<Uuid>,
    pub bot_name: Option<String>,
}

impl ApprovalView {
    /// Names the bot behind each approval, looking each run up once.
    async fn with_bots(
        scope: &dyn OrgScope,
        rows: Vec<ApprovalRecord>,
    ) -> Result<Vec<Self>, ApiError> {
        let mut bots: HashMap<Uuid, Option<(Uuid, String)>> = HashMap::new();
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let bot = match bots.get(&row.run_id) {
                Some(known) => known.clone(),
                None => {
                    let found = match scope.runs().get(row.run_id).await? {
                        Some(run) => scope
                            .bots()
                            .get(run.bot_id)
                            .await?
                            .map(|bot| (bot.id, bot.name)),
                        None => None,
                    };
                    bots.insert(row.run_id, found.clone());
                    found
                }
            };
            let mut view = Self::from(row);
            if let Some((id, name)) = bot {
                view.bot_id = Some(id);
                view.bot_name = Some(name);
            }
            out.push(view);
        }
        Ok(out)
    }
}

impl From<ApprovalRecord> for ApprovalView {
    fn from(r: ApprovalRecord) -> Self {
        Self {
            id: r.id,
            run_id: r.run_id,
            step_no: r.step_no,
            request_hash_hex: hex::encode(r.request_hash),
            summary: r.summary,
            risk_class: r.risk_class,
            origin: r.origin,
            tainted: r.tainted,
            state: r.state,
            decision_scope: r.decision_scope,
            expires_at: r.expires_at.to_rfc3339(),
            bot_id: None,
            bot_name: None,
        }
    }
}

pub(super) async fn list_approvals(
    State(state): State<ApiState>,
    headers: HeaderMap,
) -> Result<Json<Vec<ApprovalView>>, ApiError> {
    let (_principal, scope) = authenticate(&state, &headers).await?;
    let rows = scope.approvals().list_pending().await?;
    Ok(Json(ApprovalView::with_bots(&*scope, rows).await?))
}

pub(super) async fn get_approval(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(approval_id): Path<Uuid>,
) -> Result<Json<ApprovalView>, ApiError> {
    let (_principal, scope) = authenticate(&state, &headers).await?;
    let row = scope
        .approvals()
        .get(approval_id)
        .await?
        .ok_or_else(|| ApiError::not_found("approval not found"))?;
    let mut views = ApprovalView::with_bots(&*scope, vec![row]).await?;
    Ok(Json(views.remove(0)))
}

/// What approving would do to one of the person's own files: the lines it would change. Kept in
/// memory only, so it is gone after a restart (and the approval then shows no preview).
pub(super) async fn get_approval_preview(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    Path(approval_id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let (_principal, scope) = authenticate(&state, &headers).await?;
    let row = scope
        .approvals()
        .get(approval_id)
        .await?
        .ok_or_else(|| ApiError::not_found("approval not found"))?;
    let preview = gov.local_files.preview(&row.request_hash);
    Ok(Json(serde_json::json!({ "preview": preview })))
}

pub(super) async fn decide_approval(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    Path(approval_id): Path<Uuid>,
    Json(req): Json<DecideApprovalReq>,
) -> Result<Json<ApprovalView>, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let decided = decide(&state, &gov, scope.as_ref(), &principal, approval_id, &req).await?;
    Ok(Json(ApprovalView::from(decided)))
}

/// Records a person's decision and lets the run that waited for it go on, or ends it.
pub(crate) async fn decide(
    state: &ApiState,
    gov: &Arc<GovernanceHandles>,
    scope: &dyn OrgScope,
    principal: &AuthPrincipal,
    approval_id: Uuid,
    req: &DecideApprovalReq,
) -> Result<ApprovalRecord, ApiError> {
    let existing = scope
        .approvals()
        .get(approval_id)
        .await?
        .ok_or_else(|| ApiError::not_found("approval not found"))?;

    let expected_hash = match req.request_hash_hex.as_deref() {
        Some(h) => {
            let decoded = hex::decode(h.trim())
                .map_err(|_| ApiError::bad_request("invalid request_hash_hex"))?;
            let arr: [u8; 32] = decoded
                .try_into()
                .map_err(|_| ApiError::bad_request("request_hash_hex must be 32 bytes"))?;
            arr
        }
        None => existing.request_hash,
    };

    // Overwriting or deleting the person's own files is approved one action at a time (011).
    if req.approve
        && req.scope != "once"
        && crate::local_files::one_at_a_time(&existing.summary, &existing.risk_class)
    {
        return Err(ApiError::bad_request(
            "Replacing or deleting your files is approved one action at a time.",
        ));
    }
    let always_target = req
        .tool_glob
        .as_deref()
        .map(|tg| (tg, req.origin_matcher.as_deref()));
    let decided = ApprovalService::decide_approval(
        scope,
        approval_id,
        req.approve,
        &req.scope,
        &gov.signer,
        principal.subject_id,
        expected_hash,
        always_target,
        Utc::now(),
    )
    .await
    .map_err(|e| match e {
        uggla_approvals::error::ApprovalsError::Conflict(m) => {
            ApiError::new(StatusCode::CONFLICT, m)
        }
        uggla_approvals::error::ApprovalsError::InvalidInput(m) => ApiError::bad_request(m),
        other => ApiError::internal(other.to_string()),
    })?;

    // A harness waiting on this decision reads it and carries on with its own turn.
    if let Some(run) = scope.runs().get(decided.run_id).await?
        && run.state == RunState::SuspendedApproval
        && !gov.harnesses.owns_run(run.id)
    {
        if req.approve {
            let Some(model) = run_model(gov, scope, &run).await else {
                return Err(ApiError::internal("cannot tell which model the run used"));
            };
            // Claim before queueing, so recovery cannot start the run a second time.
            // `false` means another executor already holds it and will carry on.
            let claimed = scope
                .runs()
                .claim(run.id, &gov.worker_id, Utc::now(), RUN_LEASE_SECS)
                .await?;
            scope
                .runs()
                .update_state(run.id, RunState::Queued, run.tainted, None)
                .await?;
            if claimed {
                spawn_run_execution(
                    state.clone(),
                    Arc::clone(gov),
                    principal.clone(),
                    run.session_id,
                    run.id,
                    model,
                )
                .await;
            }
        } else {
            scope
                .runs()
                .update_state(run.id, RunState::Cancelled, run.tainted, Some(Utc::now()))
                .await?;
            // Without this the chat would go on showing the run as working.
            let _ = state
                .ws_hub
                .publish(
                    run.session_id,
                    AgentEvent::RunState {
                        run_id: run.id,
                        state: RunState::Cancelled,
                        reason: Some("approval_denied".into()),
                    },
                )
                .await;
            receipts::settle_quietly(scope, &gov.automation, run.id).await;
            tasks::report_quietly(scope, run.id).await;
        }
    }

    Ok(decided)
}
