//! Decides whether a tool call may run, and how it will be run.

use std::sync::Arc;

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use uggla_approvals::decision::{compute_request_hash, verify_decision_signature};
use uggla_approvals::policy::{
    InitiatorKind, PolicyDecision, PolicyEffect, PolicyInput, RiskClass, evaluate,
};
use uggla_approvals::queue::{ApprovalRequestInput, ApprovalService};
use uggla_core::{ActorId, SubjectId};
use uggla_llm::ToolCall;
use uggla_mcp::Connector;
use uggla_store::{NewAudit, PolicyRuleRecord, RunState};
use uuid::Uuid;

use super::state::RunCtx;
use super::{emit, run_audit_hmac};
use crate::connector_dispatch::{
    ConnectorAuthOutcome, ConnectorDispatchContext, DispatchTarget, PreparedConnectorCall,
};
use crate::context::AgentEvent;
use crate::error::AgentError;

/// A tool call as the model wrote it, before private values go back in, and the step it would
/// be. Approvals are for exactly this.
pub(super) struct ProposedCall<'a> {
    pub tc: &'a ToolCall,
    pub step_no: u32,
    pub run_tainted: bool,
    pub now: DateTime<Utc>,
}

/// What runs an authorized call.
pub(super) enum CallTarget {
    Connector(Arc<ConnectorDispatchContext>, Box<PreparedConnectorCall>),
    Search(Arc<ConnectorDispatchContext>),
    BuiltIn,
}

pub(super) enum Authorization {
    /// Waiting for a person. The run is already stored as suspended.
    Suspended,
    Authorized {
        /// None only when policy is off, which only tests can do.
        decision: Option<PolicyDecision>,
        idempotent: bool,
        target: CallTarget,
    },
}

/// Checks one call against policy and approvals. An error means the call was refused and the
/// run is already stored as failed, unless the check itself could not be made.
pub(super) async fn authorize(
    ctx: &RunCtx<'_>,
    call: &ProposedCall<'_>,
) -> Result<Authorization, AgentError> {
    let name = &call.tc.name;
    if let Some(cd) = ctx.gov.connector_dispatch.as_ref()
        && let Some(target) = cd.resolve_target(name)
    {
        return match target {
            DispatchTarget::Connector {
                connector_id,
                tool_name,
                connector,
            } => authorize_connector(ctx, call, cd, &connector_id, &tool_name, connector).await,
            DispatchTarget::Search { .. } => authorize_search(ctx, call, cd).await,
        };
    }
    authorize_built_in(ctx, call).await
}

async fn authorize_connector(
    ctx: &RunCtx<'_>,
    call: &ProposedCall<'_>,
    cd: &Arc<ConnectorDispatchContext>,
    connector_id: &str,
    tool_name: &str,
    connector: Arc<dyn Connector>,
) -> Result<Authorization, AgentError> {
    let check = |connector: Arc<dyn Connector>, human_approved: bool| {
        cd.authorize_connector_call(
            ctx.scope,
            ctx.run,
            SubjectId::from_uuid(ctx.run.bot_id),
            connector_id,
            tool_name,
            connector,
            call.run_tainted,
            ctx.gov.enforce_policy,
            human_approved,
            call.now,
        )
    };
    let authorized = |decision: PolicyDecision, prepared: Box<PreparedConnectorCall>| {
        Authorization::Authorized {
            decision: Some(decision),
            idempotent: prepared.classified.idempotent,
            target: CallTarget::Connector(Arc::clone(cd), prepared),
        }
    };
    match check(Arc::clone(&connector), false).await {
        Ok(ConnectorAuthOutcome::Authorized(prepared)) => {
            Ok(authorized(prepared.decision.clone(), prepared))
        }
        Ok(ConnectorAuthOutcome::ApprovalRequired {
            risk_class,
            origin,
            reason: _,
        }) => {
            // The names connector rules match: its own tool and its address. Without an address
            // the tool's name alone could also mean another connector's.
            let rule_tool = origin.is_some().then(|| tool_name.to_string());
            let app_dec =
                match check_or_request_approval(ctx, call, rule_tool, risk_class, origin).await? {
                    ApprovalCheckOutcome::Suspended => return Ok(Authorization::Suspended),
                    ApprovalCheckOutcome::Approved(app_dec) => app_dec,
                };
            // The install or grant may have changed while the person was deciding.
            match check(connector, true).await {
                Ok(ConnectorAuthOutcome::Authorized(prepared)) => Ok(authorized(app_dec, prepared)),
                Ok(ConnectorAuthOutcome::ApprovalRequired { reason, .. }) => {
                    Err(AgentError::PolicyDenied(reason))
                }
                Err(err) => refuse(ctx, call, err).await,
            }
        }
        Err(err) => refuse(ctx, call, err).await,
    }
}

async fn authorize_search(
    ctx: &RunCtx<'_>,
    call: &ProposedCall<'_>,
    cd: &Arc<ConnectorDispatchContext>,
) -> Result<Authorization, AgentError> {
    let mut decision = None;
    if ctx.gov.enforce_policy {
        let rules = applicable_rules(ctx, call).await?;
        let dec = evaluate_policy(ctx, call, &rules, Some(RiskClass::Read), None);
        crate::loops::policy::record_rule_hits(ctx.scope, &dec.matched_rule_ids).await;
        decision = match dec.effect {
            PolicyEffect::Deny => return deny(ctx, call, dec.reason).await,
            PolicyEffect::Ask => {
                let rule_tool = Some(call.tc.name.clone());
                match check_or_request_approval(ctx, call, rule_tool, dec.risk_class, None).await? {
                    ApprovalCheckOutcome::Suspended => return Ok(Authorization::Suspended),
                    ApprovalCheckOutcome::Approved(app_dec) => Some(app_dec),
                }
            }
            PolicyEffect::Allow => Some(dec),
        };
    }
    Ok(Authorization::Authorized {
        decision,
        idempotent: true,
        target: CallTarget::Search(Arc::clone(cd)),
    })
}

async fn authorize_built_in(
    ctx: &RunCtx<'_>,
    call: &ProposedCall<'_>,
) -> Result<Authorization, AgentError> {
    let tc = call.tc;
    let mut decision = None;
    if ctx.gov.enforce_policy {
        let origin = destination(tc);
        let dec = evaluate_built_in(ctx, call, origin.clone()).await?;
        crate::loops::policy::record_rule_hits(ctx.scope, &dec.matched_rule_ids).await;
        decision = match dec.effect {
            PolicyEffect::Deny => return deny(ctx, call, dec.reason).await,
            PolicyEffect::Ask => {
                let rule_tool = Some(tc.name.clone());
                match check_or_request_approval(ctx, call, rule_tool, dec.risk_class, origin)
                    .await?
                {
                    ApprovalCheckOutcome::Suspended => return Ok(Authorization::Suspended),
                    ApprovalCheckOutcome::Approved(app_dec) => Some(app_dec),
                }
            }
            PolicyEffect::Allow => Some(dec),
        };
    }
    Ok(Authorization::Authorized {
        decision,
        idempotent: ctx.tools.is_idempotent(&tc.name),
        target: CallTarget::BuiltIn,
    })
}

/// Refuses a call because policy forbids it, and records that. A connector's own check records
/// its refusals itself.
async fn deny(
    ctx: &RunCtx<'_>,
    call: &ProposedCall<'_>,
    reason: String,
) -> Result<Authorization, AgentError> {
    let RunCtx { scope, run, .. } = *ctx;
    let _ = scope
        .audit()
        .append(NewAudit {
            id: None,
            actor_uuid: ActorId::from_uuid(run.bot_id),
            action_class: "policy.denied".into(),
            payload_hmac: run_audit_hmac(scope.audit(), run.id, &call.tc.name).await,
            created_at: None,
        })
        .await;
    refuse(ctx, call, AgentError::PolicyDenied(reason)).await
}

/// Stores the run as failed and returns why.
async fn refuse(
    ctx: &RunCtx<'_>,
    call: &ProposedCall<'_>,
    err: AgentError,
) -> Result<Authorization, AgentError> {
    ctx.scope
        .runs()
        .update_state(
            ctx.run.id,
            RunState::Failed,
            call.run_tainted,
            Some(Utc::now()),
        )
        .await?;
    Err(err)
}

async fn applicable_rules(
    ctx: &RunCtx<'_>,
    call: &ProposedCall<'_>,
) -> Result<Vec<PolicyRuleRecord>, AgentError> {
    Ok(ctx
        .scope
        .policy_rules()
        .list_applicable(Some(ctx.run.bot_id), call.now)
        .await?)
}

fn evaluate_policy(
    ctx: &RunCtx<'_>,
    call: &ProposedCall<'_>,
    rules: &[PolicyRuleRecord],
    risk_class: Option<RiskClass>,
    origin: Option<String>,
) -> PolicyDecision {
    evaluate(
        rules,
        &PolicyInput {
            org_id: ctx.scope.org_id(),
            bot_id: ctx.run.bot_id,
            tool_name: call.tc.name.clone(),
            risk_class,
            origin,
            tainted: call.run_tainted,
            initiator: InitiatorKind::Bot,
            now: call.now,
        },
    )
}

async fn evaluate_built_in(
    ctx: &RunCtx<'_>,
    call: &ProposedCall<'_>,
    origin: Option<String>,
) -> Result<PolicyDecision, AgentError> {
    let rules = applicable_rules(ctx, call).await?;
    let risk_class = built_in_risk_class(ctx, call).await?;
    let dec = evaluate_policy(ctx, call, &rules, risk_class, origin);
    Ok(crate::local_files::require_asking(&call.tc.name, dec))
}

/// The risk of one of Uggla's own tools, or `None` to let policy go by its name.
async fn built_in_risk_class(
    ctx: &RunCtx<'_>,
    call: &ProposedCall<'_>,
) -> Result<Option<RiskClass>, AgentError> {
    let RunCtx {
        scope, run, gov, ..
    } = *ctx;
    let tc = call.tc;
    let args: serde_json::Value =
        serde_json::from_str(&tc.arguments_json).unwrap_or(serde_json::Value::Null);
    let risk_class = if tc.name == crate::automation::run_context::REMEMBER_TOOL
        || tc.name == crate::plan::UPDATE_PLAN_TOOL
        || tc.name == crate::session_memory::UPDATE_NOTES_TOOL
        || tc.name == crate::pages::PUBLISH_PAGE_TOOL
        || tc.name == crate::background_calls::TASK_RESULT_TOOL
        || tc.name == crate::ask_user::ASK_USER_TOOL
        || crate::automation::flow::is_flow_tool(&tc.name)
    {
        Some(RiskClass::Read)
    } else if let Some(risk) = crate::automation::coworker::tool_risk(&tc.name) {
        Some(risk)
    } else if let Some(risk) = crate::vault_handles::tool_risk(&tc.name) {
        Some(risk)
    } else if let Some(risk) = crate::tasks::tool_risk_for(&tc.name, &args) {
        Some(risk)
    } else if crate::local_files::is_local_files_tool(&tc.name) {
        Some(crate::local_files::classify(scope, run.bot_id, &tc.name, &args).await)
    } else if crate::sandbox::is_computer_tool(&tc.name) {
        let reaches = crate::sandbox::can_reach_sign_ins(&tc.name, &args, call.run_tainted);
        Some(match &gov.sandboxes {
            // What it read may be telling it to take or use what the person signed in to.
            Some(computers) if reaches && computers.holds_sign_ins(computer_of(ctx).await?) => {
                RiskClass::SecretUse
            }
            // The bot's own computer: routine work goes ahead without asking.
            _ => RiskClass::Read,
        })
    } else if crate::sandbox::is_browser_tool(&tc.name) {
        // A visible browser on the person's own machine acts as them, so it is held
        // to the strict rules; the bot's container browser is not.
        let computer = computer_of(ctx).await?;
        let local = match gov.local_browser.as_ref() {
            Some(local) if local.is_active(computer).await => Some((local, computer)),
            Some(local) if local.is_active(run.bot_id).await => Some((local, run.bot_id)),
            _ => None,
        };
        Some(match (local, &gov.sandboxes) {
            (Some((local, bot)), _) => {
                let target = local.seen_element(bot, &args);
                crate::sandbox::classify_browser_tool_risk(&tc.name, &args, target.as_ref())
            }
            (None, computers) => {
                let target = computers
                    .as_ref()
                    .and_then(|c| c.seen_element(computer, &args));
                crate::sandbox::classify_container_browser_risk(&tc.name, &args, target.as_ref())
            }
        })
    } else {
        None
    };
    Ok(risk_class)
}

/// Whose computer this run uses: the bot's own, or that of the bot that lent it.
async fn computer_of(ctx: &RunCtx<'_>) -> Result<Uuid, AgentError> {
    Ok(crate::tasks::shared_computer_owner(ctx.scope, ctx.run.id)
        .await?
        .unwrap_or(ctx.run.bot_id))
}

/// Whether the person already allowed this tool for the rest of this run. Only for running
/// commands and using the desktop, where one task can take many calls.
async fn allowed_for_run(
    ctx: &RunCtx<'_>,
    tool: &str,
    risk_class: RiskClass,
) -> Result<Option<Uuid>, AgentError> {
    if !crate::sandbox::controls_computer(tool) {
        return Ok(None);
    }
    let Some(key) = ctx.gov.approval_verifying_key.as_deref() else {
        return Ok(None);
    };
    let given = ctx.scope.approvals().list_by_run(ctx.run.id).await?;
    Ok(given
        .into_iter()
        .find(|a| {
            a.state == "approved"
                && a.decision_scope.as_deref() == Some("run")
                && a.tool_name.as_deref() == Some(tool)
                && a.risk_class == risk_class.as_db_str()
                && verify_decision_signature(key, a).is_ok()
        })
        .map(|a| a.id))
}

enum ApprovalCheckOutcome {
    Approved(PolicyDecision),
    Suspended,
}

async fn check_or_request_approval(
    ctx: &RunCtx<'_>,
    call: &ProposedCall<'_>,
    rule_tool: Option<String>,
    risk_class: RiskClass,
    origin: Option<String>,
) -> Result<ApprovalCheckOutcome, AgentError> {
    let tc = call.tc;
    if let Some(id) = allowed_for_run(ctx, &tc.name, risk_class).await? {
        return Ok(ApprovalCheckOutcome::Approved(PolicyDecision {
            effect: PolicyEffect::Allow,
            risk_class,
            matched_rule_ids: vec![id],
            reason: "human approved for this run".into(),
        }));
    }
    let question = Question {
        step_no: call.step_no,
        request_hash: compute_request_hash(
            ctx.run.id,
            call.step_no as i32,
            &tc.name,
            tc.arguments_json.as_bytes(),
            origin.as_deref(),
            call.run_tainted,
        ),
        run_tainted: call.run_tainted,
        waiting_reason: "awaiting_approval",
        now: call.now,
    };
    let answer = match question.answer(ctx).await? {
        Some(answer) => answer,
        None => {
            if let Some(files) = &ctx.gov.local_files {
                files
                    .remember_preview(
                        ctx.scope,
                        ctx.run.bot_id,
                        &tc.name,
                        &tc.arguments_json,
                        question.request_hash,
                    )
                    .await;
            }
            let summary =
                super::approval_card::summary(tc, risk_class.as_db_str(), &approval_detail(tc));
            question
                .ask(
                    ctx,
                    rule_tool,
                    summary,
                    risk_class.as_db_str().into(),
                    origin,
                )
                .await?
        }
    };
    Ok(match answer {
        Answer::Suspended => ApprovalCheckOutcome::Suspended,
        Answer::Approved(id) => ApprovalCheckOutcome::Approved(PolicyDecision {
            effect: PolicyEffect::Allow,
            risk_class,
            matched_rule_ids: vec![id],
            reason: "human approved".into(),
        }),
    })
}

/// What an approval for a batch of bots is about: how many, and the first few names.
fn create_bots_detail(tc: &ToolCall) -> String {
    let Ok(args) = serde_json::from_str::<serde_json::Value>(&tc.arguments_json) else {
        return String::new();
    };
    let Some(list) = args.get("bots").and_then(serde_json::Value::as_array) else {
        return String::new();
    };
    let names: Vec<String> = list
        .iter()
        .filter_map(|b| b.get("name").and_then(serde_json::Value::as_str))
        .map(|n| n.chars().filter(|c| !c.is_control()).take(60).collect())
        .collect();
    let shown = names.iter().take(8).cloned().collect::<Vec<_>>().join(", ");
    let more = names.len().saturating_sub(8);
    if more > 0 {
        format!(" — creates {} bots: {shown} and {more} more", names.len())
    } else {
        format!(" — creates {} bots: {shown}", names.len())
    }
}

/// What an approval for an upload is about, so the person sees which file goes where. Only for
/// the upload tool: other approvals keep their short summary.
fn approval_detail(tc: &ToolCall) -> String {
    if tc.name == crate::tasks::CREATE_BOTS_TOOL {
        return create_bots_detail(tc);
    }
    if tc.name != crate::workspace_tools::UPLOAD_FILE {
        return String::new();
    }
    let Ok(args) = serde_json::from_str::<serde_json::Value>(&tc.arguments_json) else {
        return String::new();
    };
    let field = |key: &str| -> String {
        args.get(key)
            .and_then(serde_json::Value::as_str)
            .unwrap_or("?")
            .chars()
            .filter(|c| !c.is_control())
            .take(200)
            .collect()
    };
    format!(
        " — sends your workspace file `{}` to {}",
        field("path"),
        field("url")
    )
}

/// Where one of Uggla's own tools sends or gets something: the `url` it acts on. Any other tool
/// has none, since an address it ignores would only be the model's claim.
fn destination(tc: &ToolCall) -> Option<String> {
    use crate::workspace_tools::{DOWNLOAD_FILE, FETCH_URL, UPLOAD_FILE};
    if !["browser_open", FETCH_URL, DOWNLOAD_FILE, UPLOAD_FILE].contains(&tc.name.as_str()) {
        return None;
    }
    let args: serde_json::Value = serde_json::from_str(&tc.arguments_json).ok()?;
    args.get("url")?.as_str().map(str::to_string)
}

/// One thing a person must allow. The hash ties their answer to exactly this.
pub(super) struct Question {
    pub step_no: u32,
    pub request_hash: [u8; 32],
    pub run_tainted: bool,
    /// Shown with the suspended state while the run waits.
    pub waiting_reason: &'static str,
    pub now: DateTime<Utc>,
}

pub(super) enum Answer {
    /// Allowed, by the approval with this id.
    Approved(Uuid),
    /// Not answered yet. The run is stored as suspended.
    Suspended,
}

impl Question {
    /// The answer so far, or `None` if this was never asked. A refusal or a late answer fails
    /// the run.
    pub async fn answer(&self, ctx: &RunCtx<'_>) -> Result<Option<Answer>, AgentError> {
        let existing = ctx.scope.approvals().list_by_run(ctx.run.id).await?;
        let Some(appr) = existing
            .into_iter()
            .rfind(|a| a.step_no == self.step_no as i32 && a.request_hash == self.request_hash)
        else {
            return Ok(None);
        };
        if appr.state == "approved" {
            if let Some(vk) = ctx.gov.approval_verifying_key.as_deref() {
                verify_decision_signature(vk, &appr).map_err(|e| {
                    AgentError::PolicyDenied(format!("invalid approval signature: {e}"))
                })?;
            }
            return Ok(Some(Answer::Approved(appr.id)));
        }
        if appr.state == "denied" || appr.state == "expired" || appr.expires_at <= self.now {
            ctx.scope
                .runs()
                .update_state(
                    ctx.run.id,
                    RunState::Failed,
                    self.run_tainted,
                    Some(Utc::now()),
                )
                .await?;
            return Err(AgentError::PolicyDenied(
                "approval denied or expired".into(),
            ));
        }
        self.suspend(ctx).await.map(Some)
    }

    pub async fn ask(
        &self,
        ctx: &RunCtx<'_>,
        tool_name: Option<String>,
        summary: String,
        risk_class: String,
        origin: Option<String>,
    ) -> Result<Answer, AgentError> {
        let ttl_secs = if ctx.gov.approval_ttl_secs > 0 {
            ctx.gov.approval_ttl_secs
        } else {
            900
        };
        ApprovalService::request_approval(
            ctx.scope,
            ApprovalRequestInput {
                run_id: ctx.run.id,
                step_no: self.step_no as i32,
                request_hash: self.request_hash,
                tool_name,
                summary,
                risk_class,
                origin,
                tainted: self.run_tainted,
                ttl: ChronoDuration::seconds(ttl_secs),
                actor: SubjectId::from_uuid(ctx.run.bot_id),
                now: self.now,
            },
        )
        .await
        .map_err(|e| AgentError::PolicyDenied(e.to_string()))?;
        self.suspend(ctx).await
    }

    async fn suspend(&self, ctx: &RunCtx<'_>) -> Result<Answer, AgentError> {
        ctx.scope
            .runs()
            .update_state(
                ctx.run.id,
                RunState::SuspendedApproval,
                self.run_tainted,
                None,
            )
            .await?;
        emit(
            ctx.events,
            AgentEvent::RunState {
                run_id: ctx.run.id,
                state: RunState::SuspendedApproval,
                reason: Some(self.waiting_reason.into()),
            },
        );
        Ok(Answer::Suspended)
    }
}
