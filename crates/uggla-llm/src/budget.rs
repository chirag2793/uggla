use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uggla_core::{ActorId, SubjectId};
use uggla_store::{BudgetReservationRecord, NewAudit, OrgScope, StoreError, audit};
use uuid::Uuid;

use crate::error::LlmError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OnCapAction {
    Stop,
    Ask,
    Degrade,
}

impl OnCapAction {
    /// Fail-closed parser: unknown values map to `Stop` so caps are never bypassed.
    #[must_use]
    pub fn parse_fail_closed(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "ask" => Self::Ask,
            "degrade" => Self::Degrade,
            _ => Self::Stop,
        }
    }

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stop => "stop",
            Self::Ask => "ask",
            Self::Degrade => "degrade",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReserveOutcome {
    Reserved(BudgetReservationRecord),
    CapReached {
        budget_id: Uuid,
        action: OnCapAction,
        cap_micro_eur: i64,
        spent_micro_eur: i64,
        reserved_micro_eur: i64,
    },
}

#[derive(Serialize)]
struct BudgetAuditPayload<'a> {
    budget_id: Uuid,
    run_id: Option<Uuid>,
    action: &'a str,
    amount_micro_eur: i64,
}

async fn budget_audit_hmac(
    scope: &dyn OrgScope,
    budget_id: Uuid,
    run_id: Option<Uuid>,
    action: &str,
    amount_micro_eur: i64,
) -> Result<[u8; 32], StoreError> {
    audit::scoped_payload_hmac(
        scope.audit(),
        &BudgetAuditPayload {
            budget_id,
            run_id,
            action,
            amount_micro_eur,
        },
    )
    .await
}

pub struct BudgetService;

impl BudgetService {
    /// Atomically reserves `amount_micro_eur` (`UPDATE ... WHERE spent + reserved + x <= cap`)
    /// so overshoot under concurrency is bounded to at most one in-flight reservation (`FR-010`, `SC-006`).
    pub async fn reserve(
        scope: &dyn OrgScope,
        budget_id: Uuid,
        run_id: Uuid,
        amount_micro_eur: i64,
        actor: SubjectId,
        now: DateTime<Utc>,
    ) -> Result<ReserveOutcome, LlmError> {
        let norm_now = audit::normalize_timestamp(now);
        match scope
            .budgets()
            .reserve(
                budget_id,
                run_id,
                Uuid::new_v4(),
                amount_micro_eur,
                norm_now,
            )
            .await
        {
            Ok(rec) => Ok(ReserveOutcome::Reserved(rec)),
            Err(StoreError::Conflict(msg)) if msg.contains("budget_cap_exceeded") => {
                let budget = scope
                    .budgets()
                    .get(budget_id)
                    .await
                    .map_err(|e| LlmError::InvalidConfig(format!("load budget: {e}")))?
                    .ok_or_else(|| {
                        LlmError::InvalidConfig(format!("budget {budget_id} not found"))
                    })?;
                let action = OnCapAction::parse_fail_closed(&budget.on_cap);
                // Best effort: a failed audit write must not mask the cap decision.
                if let Ok(phmac) = budget_audit_hmac(
                    scope,
                    budget_id,
                    Some(run_id),
                    action.as_str(),
                    amount_micro_eur,
                )
                .await
                {
                    let _ = scope
                        .audit()
                        .append(NewAudit {
                            id: None,
                            actor_uuid: ActorId::from_uuid(actor.as_uuid()),
                            action_class: "budget.cap_reached".into(),
                            payload_hmac: phmac,
                            created_at: Some(norm_now),
                        })
                        .await;
                }
                Ok(ReserveOutcome::CapReached {
                    budget_id,
                    action,
                    cap_micro_eur: budget.cap_micro_eur,
                    spent_micro_eur: budget.spent_micro_eur,
                    reserved_micro_eur: budget.reserved_micro_eur,
                })
            }
            Err(e) => Err(LlmError::InvalidConfig(format!("reserve budget: {e}"))),
        }
    }

    /// Reserves although the cap is reached, because going over it was allowed. The spending
    /// then counts like any other.
    pub async fn reserve_over_cap(
        scope: &dyn OrgScope,
        budget_id: Uuid,
        run_id: Uuid,
        amount_micro_eur: i64,
        now: DateTime<Utc>,
    ) -> Result<BudgetReservationRecord, LlmError> {
        let now = audit::normalize_timestamp(now);
        scope
            .budgets()
            .reserve_over_cap(budget_id, run_id, Uuid::new_v4(), amount_micro_eur, now)
            .await
            .map_err(|e| LlmError::InvalidConfig(format!("reserve budget: {e}")))
    }

    pub async fn settle(
        scope: &dyn OrgScope,
        reservation_id: Uuid,
        actual_micro_eur: i64,
    ) -> Result<BudgetReservationRecord, LlmError> {
        scope
            .budgets()
            .settle(reservation_id, actual_micro_eur)
            .await
            .map_err(|e| LlmError::InvalidConfig(format!("settle budget: {e}")))
    }

    pub async fn release(
        scope: &dyn OrgScope,
        reservation_id: Uuid,
    ) -> Result<BudgetReservationRecord, LlmError> {
        scope
            .budgets()
            .release(reservation_id)
            .await
            .map_err(|e| LlmError::InvalidConfig(format!("release budget: {e}")))
    }
}
