//! Usage, budgets, the approved fallback and provider limits.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Extension, State};
use axum::http::{HeaderMap, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::json;
use uggla_core::OrgId;
use uggla_llm::fallback::StoredFallbackChain;
use uggla_store::{BudgetRecord, UsageRecord};
use uuid::Uuid;

use super::{ApiError, ApiState, GovernanceHandles, append_audit, authenticate};

pub(super) async fn list_usage(
    State(state): State<ApiState>,
    headers: HeaderMap,
) -> Result<Json<Vec<UsageRecord>>, ApiError> {
    let (_principal, scope) = authenticate(&state, &headers).await?;
    let rows = scope.usage().list_org(200).await?;
    Ok(Json(rows))
}

#[derive(Debug, Deserialize)]
pub(super) struct UpsertBudgetReq {
    id: Option<Uuid>,
    scope: String,
    scope_id: Option<Uuid>,
    period: String,
    cap_micro_eur: i64,
    on_cap: String,
}

#[derive(Debug, Serialize)]
pub(super) struct LabelledBudgetView {
    id: Uuid,
    org_id: OrgId,
    scope: String,
    scope_id: Option<Uuid>,
    period: String,
    cap_micro_eur: i64,
    cap_figure_kind: &'static str,
    spent_micro_eur: i64,
    spent_figure_kind: &'static str,
    reserved_micro_eur: i64,
    remaining_micro_eur: i64,
    on_cap: String,
}

impl From<BudgetRecord> for LabelledBudgetView {
    fn from(b: BudgetRecord) -> Self {
        let remaining = (b.cap_micro_eur - b.spent_micro_eur - b.reserved_micro_eur).max(0);
        Self {
            id: b.id,
            org_id: b.org_id,
            scope: b.scope,
            scope_id: b.scope_id,
            period: b.period,
            cap_micro_eur: b.cap_micro_eur,
            cap_figure_kind: "computed",
            spent_micro_eur: b.spent_micro_eur,
            spent_figure_kind: "computed",
            reserved_micro_eur: b.reserved_micro_eur,
            remaining_micro_eur: remaining,
            on_cap: b.on_cap,
        }
    }
}

pub(super) async fn list_budgets(
    State(state): State<ApiState>,
    headers: HeaderMap,
) -> Result<Json<Vec<LabelledBudgetView>>, ApiError> {
    let (_principal, scope) = authenticate(&state, &headers).await?;
    let rows = scope.budgets().list().await?;
    Ok(Json(
        rows.into_iter().map(LabelledBudgetView::from).collect(),
    ))
}

pub(super) async fn upsert_budget(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(req): Json<UpsertBudgetReq>,
) -> Result<(StatusCode, Json<LabelledBudgetView>), ApiError> {
    if !matches!(req.scope.as_str(), "org" | "bot" | "session") {
        return Err(ApiError::bad_request("scope must be org, bot, or session"));
    }
    if !matches!(req.period.as_str(), "daily" | "monthly" | "total") {
        return Err(ApiError::bad_request(
            "period must be daily, monthly, or total",
        ));
    }
    if !matches!(req.on_cap.as_str(), "stop" | "ask" | "degrade") {
        return Err(ApiError::bad_request(
            "on_cap must be stop, ask, or degrade",
        ));
    }
    if req.cap_micro_eur < 0 {
        return Err(ApiError::bad_request("cap_micro_eur must be non-negative"));
    }

    let (principal, scope) = authenticate(&state, &headers).await?;
    let id = req.id.unwrap_or_else(Uuid::new_v4);
    let existing = scope.budgets().get(id).await?;
    let rec = BudgetRecord {
        id,
        org_id: principal.org_id,
        scope: req.scope,
        scope_id: req.scope_id,
        period: req.period,
        cap_micro_eur: req.cap_micro_eur,
        spent_micro_eur: existing.as_ref().map_or(0, |b| b.spent_micro_eur),
        reserved_micro_eur: existing.as_ref().map_or(0, |b| b.reserved_micro_eur),
        on_cap: req.on_cap,
    };
    scope.budgets().upsert(rec.clone()).await?;
    append_audit(&*scope, &principal, "budget.upsert", &rec.id.to_string()).await?;
    Ok((StatusCode::CREATED, Json(LabelledBudgetView::from(rec))))
}

pub(super) async fn set_usage_fallback(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    Json(chain): Json<StoredFallbackChain>,
) -> Result<Json<StoredFallbackChain>, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    gov.fallback_chains
        .lock()
        .await
        .insert(principal.org_id, chain.clone());
    append_audit(
        &*scope,
        &principal,
        "usage.fallback.set",
        &format!("approved={},len={}", chain.user_approved, chain.chain.len()),
    )
    .await?;
    Ok(Json(chain))
}

pub(super) async fn get_usage_limits(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let budgets: Vec<LabelledBudgetView> = scope
        .budgets()
        .list()
        .await?
        .into_iter()
        .map(LabelledBudgetView::from)
        .collect();
    // Summed by the store over every record. `list_org` is capped, so totals taken from it were
    // silently short for an org with more rows than the cap.
    let totals = scope.usage().totals().await?;
    let fallback_chain = gov
        .fallback_chains
        .lock()
        .await
        .get(&principal.org_id)
        .cloned()
        .unwrap_or_default();

    Ok(Json(json!({
        "budgets": budgets,
        "usage_summary": {
            "total_records": totals.total_records,
            "total_cost_micro_eur": totals.total_cost_micro_eur,
            "cost_figure_kind": "estimated",
        },
        "fallback_chain": fallback_chain,
    })))
}
