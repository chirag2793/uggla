//! Asks a person to allow something, and reads their answer when the run is resumed.

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use uggla_approvals::decision::verify_decision_signature;
use uggla_approvals::queue::{ApprovalRequestInput, ApprovalService};
use uggla_core::SubjectId;
use uggla_store::RunState;
use uuid::Uuid;

use super::emit;
use super::state::RunCtx;
use crate::context::AgentEvent;
use crate::error::AgentError;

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
