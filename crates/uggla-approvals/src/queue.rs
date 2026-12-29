use chrono::{DateTime, Duration, Utc};
use serde::Serialize;
use uggla_core::{ActorId, SubjectId};
use uggla_store::{ApprovalRecord, NewAudit, OrgScope, PolicyRuleRecord, StoreError, audit};
use uuid::Uuid;

use crate::decision::{ApprovalSigner, verify_decision_signature};
use crate::error::ApprovalsError;
use crate::policy::RiskClass;

#[derive(Debug, Clone)]
pub struct ApprovalRequestInput {
    pub run_id: Uuid,
    pub step_no: i32,
    pub request_hash: [u8; 32],
    /// The name policy rules match for this call, so a standing rule can name it. `None` when no
    /// name says exactly what was asked: then it can only be approved once.
    pub tool_name: Option<String>,
    pub summary: String,
    pub risk_class: String,
    pub origin: Option<String>,
    pub tainted: bool,
    pub ttl: Duration,
    pub actor: SubjectId,
    pub now: DateTime<Utc>,
}

#[derive(Serialize)]
struct ApprovalAuditPayload<'a> {
    approval_id: Uuid,
    run_id: Uuid,
    step_no: i32,
    action: &'a str,
    state: &'a str,
    tainted: bool,
}

async fn audit_hmac(
    scope: &dyn OrgScope,
    payload: &ApprovalAuditPayload<'_>,
) -> Result<[u8; 32], ApprovalsError> {
    audit::scoped_payload_hmac(scope.audit(), payload)
        .await
        .map_err(ApprovalsError::Store)
}

/// Why this request can't become a standing rule, or `None` when it can. Spending, secrets,
/// credentials, anything that can't be undone and anything unknown is asked about every time, and
/// so is a request that came from a run that has read untrusted content.
#[must_use]
pub fn always_refusal(approval: &ApprovalRecord) -> Option<&'static str> {
    if !matches!(
        RiskClass::from_db_str(&approval.risk_class),
        Some(RiskClass::Read | RiskClass::ExternalWrite | RiskClass::Send)
    ) {
        return Some("This kind of action is approved one at a time.");
    }
    if approval.tainted {
        return Some(
            "The bot had read content from outside, so this can't become a standing rule.",
        );
    }
    // Rules match as patterns, so a wildcard in what was asked would cover other things too.
    if approval.origin.as_deref().is_some_and(|o| o.contains('*')) {
        return Some("The address has a wildcard in it, so it can only be approved once.");
    }
    match approval.tool_name.as_deref() {
        Some(tool) if !tool.is_empty() && !tool.contains(['*', '?']) => None,
        _ => {
            Some("This request does not say which tool it is for, so it can only be approved once.")
        }
    }
}

pub struct ApprovalService;

impl ApprovalService {
    pub async fn request_approval(
        scope: &dyn OrgScope,
        input: ApprovalRequestInput,
    ) -> Result<ApprovalRecord, ApprovalsError> {
        let ttl = if input.ttl.num_seconds() <= 0 {
            Duration::minutes(5)
        } else {
            input.ttl
        };
        let now = audit::normalize_timestamp(input.now);
        let id = Uuid::new_v4();
        let rec = ApprovalRecord {
            id,
            org_id: scope.org_id(),
            run_id: input.run_id,
            step_no: input.step_no,
            request_hash: input.request_hash,
            tool_name: input.tool_name,
            summary: input.summary,
            risk_class: input.risk_class,
            origin: input.origin,
            tainted: input.tainted,
            state: "pending".into(),
            expires_at: audit::normalize_timestamp(now + ttl),
            decided_by: None,
            decided_at: None,
            decision_scope: None,
            decision_sig: None,
            created_at: now,
        };
        scope.approvals().create(rec.clone()).await?;

        let phmac = audit_hmac(
            scope,
            &ApprovalAuditPayload {
                approval_id: id,
                run_id: input.run_id,
                step_no: input.step_no,
                action: "request",
                state: "pending",
                tainted: input.tainted,
            },
        )
        .await?;
        scope
            .audit()
            .append(NewAudit {
                id: None,
                actor_uuid: ActorId::from_uuid(input.actor.as_uuid()),
                action_class: "approval.requested".into(),
                payload_hmac: phmac,
                created_at: Some(now),
            })
            .await?;
        Ok(rec)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn decide_approval(
        scope: &dyn OrgScope,
        approval_id: Uuid,
        approve: bool,
        decision_scope: &str,
        signer: &ApprovalSigner,
        decided_by: SubjectId,
        expected_request_hash: [u8; 32],
        now: DateTime<Utc>,
    ) -> Result<ApprovalRecord, ApprovalsError> {
        if !matches!(decision_scope, "once" | "run" | "always") {
            return Err(ApprovalsError::InvalidInput(format!(
                "invalid decision_scope `{decision_scope}`"
            )));
        }
        let mut always = None;
        if approve && decision_scope == "always" {
            let asked =
                scope.approvals().get(approval_id).await?.ok_or_else(|| {
                    ApprovalsError::InvalidInput("there is no such approval".into())
                })?;
            if let Some(why) = always_refusal(&asked) {
                return Err(ApprovalsError::InvalidInput(why.into()));
            }
            always = asked.tool_name.map(|tool| (tool, asked.origin));
        }
        let state = if approve { "approved" } else { "denied" };
        let norm_now = audit::normalize_timestamp(now);
        let sig = signer.sign_decision(
            approval_id,
            &expected_request_hash,
            state,
            decided_by,
            norm_now,
            decision_scope,
        );

        let updated = scope
            .approvals()
            .decide(
                approval_id,
                state,
                decided_by,
                norm_now,
                decision_scope,
                &sig,
                &expected_request_hash,
            )
            .await
            .map_err(|e| match e {
                StoreError::Conflict(m) => ApprovalsError::Conflict(m),
                other => ApprovalsError::Store(other),
            })?;

        verify_decision_signature(&signer.verifying_key(), &updated)?;

        if let Some((tool_glob, origin_matcher)) = always {
            let run = scope.runs().get(updated.run_id).await?;
            let bot_id = run.map(|r| r.bot_id);
            scope
                .policy_rules()
                .upsert(PolicyRuleRecord {
                    id: Uuid::new_v4(),
                    org_id: scope.org_id(),
                    bot_id,
                    tool_glob,
                    risk_class: updated.risk_class.clone(),
                    origin_matcher,
                    taint_condition: "untainted".into(),
                    effect: "allow".into(),
                    taint_safe: false, // R9: "always" rules NEVER bypass taint automatically
                    scope: "always".into(),
                    expires_at: Some(norm_now + Duration::days(30)),
                    created_by: decided_by,
                    version: 1,
                })
                .await?;
        }

        let phmac = audit_hmac(
            scope,
            &ApprovalAuditPayload {
                approval_id,
                run_id: updated.run_id,
                step_no: updated.step_no,
                action: "decide",
                state,
                tainted: updated.tainted,
            },
        )
        .await?;
        scope
            .audit()
            .append(NewAudit {
                id: None,
                actor_uuid: ActorId::from_uuid(decided_by.as_uuid()),
                action_class: "approval.decided".into(),
                payload_hmac: phmac,
                created_at: Some(norm_now),
            })
            .await?;

        Ok(updated)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(risk: &str, tainted: bool, tool: Option<&str>) -> ApprovalRecord {
        ApprovalRecord {
            id: Uuid::new_v4(),
            org_id: uggla_core::OrgId::new(),
            run_id: Uuid::new_v4(),
            step_no: 1,
            request_hash: [0; 32],
            tool_name: tool.map(str::to_string),
            summary: "s".into(),
            risk_class: risk.into(),
            origin: None,
            tainted,
            state: "pending".into(),
            expires_at: Utc::now(),
            decided_by: None,
            decided_at: None,
            decision_scope: None,
            decision_sig: None,
            created_at: Utc::now(),
        }
    }

    #[test]
    fn only_a_named_clean_and_undoable_kind_of_action_can_become_a_rule() {
        assert_eq!(
            always_refusal(&asked("send", false, Some("gmail__send"))),
            None
        );
        assert_eq!(
            always_refusal(&asked("external_write", false, Some("t"))),
            None
        );
        for risk in [
            "spend",
            "secret_use",
            "irreversible",
            "credential_change",
            "unknown",
            "?",
        ] {
            assert!(
                always_refusal(&asked(risk, false, Some("t"))).is_some(),
                "{risk}"
            );
        }
        assert!(always_refusal(&asked("send", true, Some("t"))).is_some());
        for tool in [None, Some(""), Some("*"), Some("gmail__*"), Some("sen?")] {
            assert!(
                always_refusal(&asked("send", false, tool)).is_some(),
                "{tool:?}"
            );
        }
    }
}
