//! Spec 017 long-running work: how far a run has got, whether it is stuck, what it has cost,
//! what a job is likely to cost before it starts, and restarting a stuck run.

use std::sync::Arc;

use axum::{
    Extension, Json,
    extract::{Path, Query, State},
    http::HeaderMap,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uggla_store::{BudgetRecord, OrgScope, RunRecord, RunState, StoreError};
use uuid::Uuid;

use crate::api::{
    ApiError, ApiState, GovernanceHandles, RUN_LEASE_SECS, append_audit, authenticate, run_model,
    spawn_run_boxed,
};
use crate::context::AgentEvent;

/// Minutes without progress after which a running job is flagged as stuck.
const DEFAULT_STALL_MINUTES: i64 = 10;
/// A budget this full (percent) is flagged so the user can act before it runs out.
pub(crate) const BUDGET_WARNING_PCT: u32 = 80;

fn stall_after() -> chrono::Duration {
    let minutes = std::env::var("UGGLA_STALL_MINUTES")
        .ok()
        .and_then(|v| v.trim().parse::<i64>().ok())
        .filter(|m| *m > 0)
        .unwrap_or(DEFAULT_STALL_MINUTES);
    chrono::Duration::minutes(minutes)
}

/// A run is stuck when it says it is running, is not paused, and nothing has started or
/// finished for longer than `after`.
#[must_use]
pub(crate) fn is_stalled(
    state: RunState,
    paused: bool,
    last_progress_at: DateTime<Utc>,
    now: DateTime<Utc>,
    after: chrono::Duration,
) -> bool {
    state == RunState::Running && !paused && now - last_progress_at > after
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct BudgetUse {
    pub budget_id: Uuid,
    pub scope: String,
    pub used_pct: u32,
    /// At or past [`BUDGET_WARNING_PCT`].
    pub warning: bool,
}

/// How much of a budget is spent or held for runs in progress.
#[must_use]
pub(crate) fn budget_use(b: &BudgetRecord) -> BudgetUse {
    let used = b
        .spent_micro_eur
        .saturating_add(b.reserved_micro_eur)
        .max(0);
    let used_pct = if b.cap_micro_eur <= 0 {
        0
    } else {
        u32::try_from(used.saturating_mul(100) / b.cap_micro_eur).unwrap_or(u32::MAX)
    };
    BudgetUse {
        budget_id: b.id,
        scope: b.scope.clone(),
        used_pct,
        warning: used_pct >= BUDGET_WARNING_PCT,
    }
}

#[derive(Debug, Serialize)]
pub(crate) struct RunProgress {
    pub run_id: Uuid,
    pub state: RunState,
    pub paused: bool,
    pub steps: usize,
    pub last_progress_at: DateTime<Utc>,
    pub stalled: bool,
    pub elapsed_secs: i64,
    pub cost_micro_eur: i64,
    /// The budgets that apply to this run: the organisation's, the bot's and the conversation's.
    pub budgets: Vec<BudgetUse>,
}

pub(crate) async fn run_progress(
    scope: &dyn OrgScope,
    run: &RunRecord,
    now: DateTime<Utc>,
) -> Result<RunProgress, StoreError> {
    let steps = scope.steps().list_steps(run.id).await?;
    let last_progress_at = steps
        .iter()
        .map(|s| s.finished_at.unwrap_or(s.started_at))
        .max()
        .unwrap_or(run.created_at)
        .max(run.created_at);
    let paused = scope.run_pauses().is_paused(run.id).await?;
    let cost_micro_eur = scope
        .usage()
        .list_by_run(run.id)
        .await?
        .iter()
        .filter_map(|u| u.cost_micro_eur)
        .sum();
    let budgets = scope
        .budgets()
        .list()
        .await?
        .iter()
        .filter(|b| {
            b.scope == "org"
                || (b.scope == "bot" && b.scope_id == Some(run.bot_id))
                || (b.scope == "session" && b.scope_id == Some(run.session_id))
        })
        .map(budget_use)
        .collect();
    let end = run.finished_at.unwrap_or(now);
    Ok(RunProgress {
        run_id: run.id,
        state: run.state,
        paused,
        steps: steps.len(),
        last_progress_at,
        stalled: is_stalled(run.state, paused, last_progress_at, now, stall_after()),
        elapsed_secs: (end - run.created_at).num_seconds().max(0),
        cost_micro_eur,
        budgets,
    })
}

pub(crate) async fn get_run_progress(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(run_id): Path<Uuid>,
) -> Result<Json<RunProgress>, ApiError> {
    let (_principal, scope) = authenticate(&state, &headers).await?;
    let run = scope
        .runs()
        .get(run_id)
        .await?
        .ok_or_else(|| ApiError::not_found("run not found"))?;
    Ok(Json(run_progress(&*scope, &run, Utc::now()).await?))
}

/// Restarts a stuck run from its last checkpoint. The stuck execution is abandoned (its
/// in-flight step is dropped, nothing is marked failed), then the run is replayed: finished
/// steps are not repeated.
pub(crate) async fn restart_run(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    Path(run_id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let run = scope
        .runs()
        .get(run_id)
        .await?
        .ok_or_else(|| ApiError::not_found("run not found"))?;
    if run.state != RunState::Running {
        return Err(ApiError::bad_request("only a running job can be restarted"));
    }
    let abandon = gov.run_abandons.lock().await.get(&run_id).cloned();
    let Some(abandon) = abandon else {
        // Not executing here: another worker has it, or it lost its executor and the recovery
        // loop takes it over once its lease runs out.
        return Ok(Json(
            serde_json::json!({ "run_id": run_id, "restarted": false }),
        ));
    };
    append_audit(&*scope, &principal, "run.restart", &run_id.to_string()).await?;
    abandon.cancel();
    // Wait for the old execution to finish tidying up, so its clean-up cannot remove the new
    // execution's handles.
    for _ in 0..100 {
        if !gov.run_abandons.lock().await.contains_key(&run_id) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    if gov.run_abandons.lock().await.contains_key(&run_id) {
        return Err(ApiError::internal(
            "the stuck job did not let go; try again",
        ));
    }
    let restarted = scope
        .runs()
        .claim(run_id, &gov.worker_id, Utc::now(), RUN_LEASE_SECS)
        .await?;
    if restarted && let Some(model) = run_model(&gov, &*scope, &run).await {
        let _ = state
            .ws_hub
            .publish(
                run.session_id,
                AgentEvent::RunState {
                    run_id,
                    state: RunState::Running,
                    reason: Some("restarted_from_checkpoint".into()),
                },
            )
            .await;
        spawn_run_boxed(
            state.clone(),
            Arc::clone(&gov),
            principal.clone(),
            run.session_id,
            run_id,
            model,
        )
        .await;
    }
    Ok(Json(
        serde_json::json!({ "run_id": run_id, "restarted": restarted }),
    ))
}

#[derive(Debug, Serialize, PartialEq, Eq)]
pub(crate) struct JobForecast {
    pub estimated_micro_eur: i64,
    pub high_micro_eur: i64,
    /// Typical minutes a job of this bot takes, when there is history.
    pub typical_minutes: Option<i64>,
    pub sample_count: usize,
    /// `history` from the bot's finished jobs, or `estimate` from the model price alone.
    pub basis: &'static str,
}

/// Median of a list, or `None` when empty.
fn median(mut v: Vec<i64>) -> Option<i64> {
    if v.is_empty() {
        return None;
    }
    v.sort_unstable();
    Some(v[v.len() / 2])
}

/// A forecast from finished jobs: `(cost, minutes)` pairs, newest first.
#[must_use]
pub(crate) fn forecast_from(samples: &[(i64, i64)], model: &str) -> JobForecast {
    let costs: Vec<i64> = samples.iter().map(|(c, _)| *c).filter(|c| *c > 0).collect();
    let f = uggla_forecast::forecast::compute_forecast_from_samples(
        Uuid::nil(),
        model,
        8,
        &costs,
        &uggla_forecast::PriceTable::default_v2026_12(),
    );
    let history = costs.len() >= 2;
    JobForecast {
        estimated_micro_eur: f.estimated_micro_eur,
        high_micro_eur: if history {
            f.p90_micro_eur
        } else {
            f.high_micro_eur
        },
        typical_minutes: median(samples.iter().map(|(_, m)| *m).collect()),
        sample_count: costs.len(),
        basis: if history { "history" } else { "estimate" },
    }
}

#[derive(Deserialize)]
pub(crate) struct ForecastQuery {
    model: Option<String>,
}

/// What a job for this bot is likely to cost and take, from its last finished jobs.
pub(crate) async fn bot_forecast(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(bot_id): Path<Uuid>,
    Query(q): Query<ForecastQuery>,
) -> Result<Json<JobForecast>, ApiError> {
    let (_principal, scope) = authenticate(&state, &headers).await?;
    let bot = scope
        .bots()
        .get(bot_id)
        .await?
        .ok_or_else(|| ApiError::not_found("bot not found"))?;
    let model = q
        .model
        .or_else(|| {
            bot.config
                .get("model")
                .and_then(|v| v.as_str())
                .map(str::to_string)
        })
        .unwrap_or_default();
    let mut samples = Vec::new();
    'sessions: for session in scope.sessions().list_by_bot(bot_id, 50, 0).await? {
        for run in scope.runs().list_by_session(session.id).await? {
            if run.state != RunState::Completed {
                continue;
            }
            let Some(done) = run.finished_at else {
                continue;
            };
            let cost: i64 = scope
                .usage()
                .list_by_run(run.id)
                .await?
                .iter()
                .filter_map(|u| u.cost_micro_eur)
                .sum();
            samples.push((cost, (done - run.created_at).num_minutes().max(0)));
            if samples.len() >= 20 {
                break 'sessions;
            }
        }
    }
    Ok(Json(forecast_from(&samples, &model)))
}

/// Something a finished job produced, for its result page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct JobOutput {
    /// `file` or `page`.
    pub kind: &'static str,
    /// The file path or the page slug.
    pub label: String,
}

/// What a tool call produced, from the arguments the model asked for.
#[must_use]
pub(crate) fn output_of(tool: &str, args_json: &str) -> Option<JobOutput> {
    let args: serde_json::Value = serde_json::from_str(args_json).ok()?;
    let (kind, key) = match tool {
        "write_file" | "edit_file" => ("file", "path"),
        "publish_page" => ("page", "slug"),
        _ => return None,
    };
    let label = args.get(key)?.as_str()?.trim();
    (!label.is_empty()).then(|| JobOutput {
        kind,
        label: label.to_string(),
    })
}

/// Web links in a text, in order, without repeats, at most 20.
#[must_use]
pub(crate) fn links_in(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for word in text.split(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | '<' | '>' | '"'))
    {
        let Some(start) = word.find("https://").or_else(|| word.find("http://")) else {
            continue;
        };
        let link = word[start..].trim_end_matches(['.', ',', ';', ':', '!', '?', ']', '\'', '*']);
        let has_host = link
            .split("://")
            .nth(1)
            .is_some_and(|rest| !rest.is_empty() && !rest.starts_with('/'));
        if has_host && !out.iter().any(|l| l == link) {
            out.push(link.to_string());
            if out.len() == 20 {
                break;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(min: i64) -> DateTime<Utc> {
        DateTime::<Utc>::from_timestamp(1_800_000_000, 0).unwrap() + chrono::Duration::minutes(min)
    }

    #[test]
    fn only_a_running_unpaused_job_without_progress_is_stuck() {
        let ten = chrono::Duration::minutes(10);
        assert!(is_stalled(RunState::Running, false, at(0), at(11), ten));
        assert!(!is_stalled(RunState::Running, false, at(0), at(9), ten));
        assert!(!is_stalled(RunState::Running, true, at(0), at(60), ten));
        assert!(!is_stalled(
            RunState::SuspendedApproval,
            false,
            at(0),
            at(60),
            ten
        ));
        assert!(!is_stalled(RunState::Completed, false, at(0), at(60), ten));
    }

    fn budget(cap: i64, spent: i64, reserved: i64) -> BudgetRecord {
        BudgetRecord {
            id: Uuid::nil(),
            org_id: uggla_core::OrgId::new(),
            scope: "bot".into(),
            scope_id: None,
            period: "month".into(),
            cap_micro_eur: cap,
            spent_micro_eur: spent,
            reserved_micro_eur: reserved,
            on_cap: "ask".into(),
        }
    }

    #[test]
    fn a_budget_warns_at_eighty_percent_counting_what_is_held() {
        assert!(!budget_use(&budget(1000, 700, 0)).warning);
        let u = budget_use(&budget(1000, 700, 100));
        assert_eq!((u.used_pct, u.warning), (80, true));
        assert_eq!(
            budget_use(&budget(0, 5, 0)).used_pct,
            0,
            "no cap, no warning"
        );
    }

    #[test]
    fn a_forecast_uses_history_once_there_is_enough() {
        let none = forecast_from(&[], "gpt-x");
        assert_eq!((none.basis, none.typical_minutes), ("estimate", None));
        let some = forecast_from(&[(300, 4), (100, 2), (200, 30)], "gpt-x");
        assert_eq!(some.basis, "history");
        assert_eq!(some.estimated_micro_eur, 200);
        assert_eq!(some.typical_minutes, Some(4));
        assert_eq!(some.sample_count, 3);
    }

    #[test]
    fn outputs_come_from_file_writes_and_pages_only() {
        assert_eq!(
            output_of(
                "write_file",
                r#"{"path":"/workspace/report.md","content":"x"}"#
            ),
            Some(JobOutput {
                kind: "file",
                label: "/workspace/report.md".into()
            })
        );
        assert_eq!(
            output_of("publish_page", r#"{"slug":"weekly"}"#).map(|o| o.kind),
            Some("page")
        );
        assert_eq!(output_of("read_file", r#"{"path":"/a"}"#), None);
        assert_eq!(output_of("write_file", "not json"), None);
    }

    #[test]
    fn links_are_found_once_without_trailing_punctuation() {
        let text = "See https://example.com/a. Also (https://example.com/b), and https://example.com/a again; not ftp://x.";
        assert_eq!(
            links_in(text),
            ["https://example.com/a", "https://example.com/b"]
        );
    }
}

/// Stops jobs whose approval request ran out of time with nobody answering (spec 017), with a
/// reason the person can read, and tells the conversation that asked for them. Routine runs
/// are handled the same way by the scheduler. Runs every recovery tick.
pub(crate) async fn stop_unanswered(state: &ApiState, gov: &GovernanceHandles) {
    let Ok(orgs) = state.store.list_org_ids().await else {
        return;
    };
    let now = Utc::now();
    for org_id in orgs {
        let Ok(scope) = state.store.scope(org_id).await else {
            continue;
        };
        let Ok(pending) = scope.approvals().list_pending().await else {
            continue;
        };
        let overdue: Vec<_> = pending
            .into_iter()
            .filter(|a| a.expires_at <= now)
            .collect();
        if overdue.is_empty() {
            continue;
        }
        if let Err(err) = scope.approvals().expire_overdue(now).await {
            tracing::warn!(%err, "could not expire overdue approvals");
            continue;
        }
        for approval in overdue {
            let run_id = approval.run_id;
            let Ok(Some(run)) = scope.runs().get(run_id).await else {
                continue;
            };
            if run.state != RunState::SuspendedApproval {
                continue;
            }
            let still_asking = scope
                .approvals()
                .list_by_run(run_id)
                .await
                .is_ok_and(|all| all.iter().any(|a| a.state == "pending"));
            if still_asking {
                continue;
            }
            let reason = format!(
                "nobody answered the approval request in time ({}), so the job stopped",
                approval.summary.chars().take(120).collect::<String>()
            );
            if scope
                .runs()
                .update_state(run_id, RunState::Failed, run.tainted, Some(now))
                .await
                .is_err()
            {
                continue;
            }
            crate::run_failure::record_failure(scope.as_ref(), run_id, &reason).await;
            let _ = state
                .ws_hub
                .publish(
                    run.session_id,
                    AgentEvent::RunState {
                        run_id,
                        state: RunState::Failed,
                        reason: Some("approval_expired".into()),
                    },
                )
                .await;
            crate::automation::receipts::settle_quietly(scope.as_ref(), &gov.automation, run_id)
                .await;
            crate::tasks::report_quietly(scope.as_ref(), run_id).await;
        }
    }
}

#[cfg(test)]
mod unanswered_tests {
    use std::collections::HashMap;

    use tokio::sync::Mutex;
    use uggla_core::{Edition, SubjectId};
    use uggla_store::{
        ApprovalRecord, BotRecord, BotState, RunRecord, RunState, SessionRecord, Store,
    };
    use uggla_store_sqlite::{SqliteKeySource, SqliteStore, SqliteStoreConfig};

    use super::*;
    use crate::api::StaticTokenVerifier;
    use crate::ws::WsHub;

    async fn state() -> (tempfile::TempDir, ApiState, Arc<SqliteStore>) {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(
            SqliteStore::open(SqliteStoreConfig {
                db_path: dir.path().join("s.db"),
                key_source: SqliteKeySource::RawKey(zeroize::Zeroizing::new([0x71u8; 32])),
                audit_kek: Some([0x72u8; 32]),
                max_connections: 2,
            })
            .await
            .unwrap(),
        );
        store.migrate().await.unwrap();
        let state = ApiState {
            store: store.clone(),
            edition: Edition::Local,
            provider: Arc::new(uggla_llm::FakeProvider::new(None)),
            tools: Arc::new(crate::api::NoopToolExecutor),
            default_provider_kind: uggla_llm::ProviderKind::OpenAiCompat,
            price_table: uggla_llm::PriceTable::embedded_v1(),
            auth: Arc::new(StaticTokenVerifier::new()),
            allowed_origins: Vec::new(),
            ws_hub: Arc::new(WsHub::default()),
            run_cancels: Arc::new(Mutex::new(HashMap::new())),
        };
        (dir, state, store)
    }

    /// A run waiting on one approval that expires at `expires_at`.
    async fn waiting_run(store: &SqliteStore, expires_at: DateTime<Utc>) -> Uuid {
        let scope = store.local_scope().await.unwrap();
        let now = Utc::now();
        let subject = SubjectId::new();
        let bot = Uuid::new_v4();
        scope
            .bots()
            .upsert(BotRecord {
                id: bot,
                org_id: scope.org_id(),
                name: "b".into(),
                owner_subject: subject,
                config: serde_json::json!({}),
                state: BotState::Active,
                created_at: now,
                updated_at: now,
            })
            .await
            .unwrap();
        let session = Uuid::new_v4();
        scope
            .sessions()
            .create(SessionRecord {
                id: session,
                org_id: scope.org_id(),
                bot_id: bot,
                subject_id: subject,
                title: None,
                created_at: now,
            })
            .await
            .unwrap();
        let run = Uuid::new_v4();
        scope
            .runs()
            .create(RunRecord {
                id: run,
                org_id: scope.org_id(),
                session_id: session,
                bot_id: bot,
                state: RunState::SuspendedApproval,
                claimed_by: None,
                claim_expires_at: None,
                tainted: false,
                created_at: now,
                finished_at: None,
            })
            .await
            .unwrap();
        scope
            .approvals()
            .create(ApprovalRecord {
                id: Uuid::new_v4(),
                org_id: scope.org_id(),
                run_id: run,
                step_no: 1,
                request_hash: [7; 32],
                tool_name: Some("send_mail".into()),
                summary: "Send the newsletter".into(),
                risk_class: "external_write".into(),
                origin: None,
                tainted: false,
                state: "pending".into(),
                expires_at,
                decided_by: None,
                decided_at: None,
                decision_scope: None,
                decision_sig: None,
                created_at: now - chrono::Duration::hours(1),
            })
            .await
            .unwrap();
        run
    }

    #[tokio::test]
    async fn a_job_whose_approval_ran_out_of_time_is_stopped_not_left_waiting() {
        let (_dir, state, store) = state().await;
        let gov = GovernanceHandles::new(true);
        let late = waiting_run(&store, Utc::now() - chrono::Duration::minutes(1)).await;
        let in_time = waiting_run(&store, Utc::now() + chrono::Duration::hours(1)).await;
        stop_unanswered(&state, &gov).await;
        let scope = store.local_scope().await.unwrap();
        let late = scope.runs().get(late).await.unwrap().unwrap();
        assert_eq!(late.state, RunState::Failed);
        assert!(late.finished_at.is_some());
        let in_time = scope.runs().get(in_time).await.unwrap().unwrap();
        assert_eq!(in_time.state, RunState::SuspendedApproval);
    }
}
