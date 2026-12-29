//! The routes of a conversation's memory: its summary and notes, and branching, handing over,
//! exporting, searching and its timeline.

use axum::{
    Json,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uggla_llm::ProviderCallContext;
use uggla_store::{
    MessageRecord, MessageRole, OrgScope, SessionNoteKind, SessionNoteRecord, SessionRecord,
};
use uuid::Uuid;

use crate::api::{ApiError, ApiState, GovernanceHandles, append_audit, authenticate};
use crate::error::AgentError;
use crate::session_memory::{
    MAX_NOTES_CHARS, MAX_SUMMARY_CHARS, bounded, maybe_summarise, seal, unseal,
};

/// Runs [`maybe_summarise`] after a run and logs instead of failing: a missing summary only
/// means the next turn sends more history.
pub(crate) async fn summarise_quietly(
    state: &ApiState,
    gov: &GovernanceHandles,
    principal: &crate::api::AuthPrincipal,
    session_id: Uuid,
    run_id: Uuid,
    model: &str,
) {
    let Ok(scope) = state.store.scope(principal.org_id).await else {
        return;
    };
    let ctx = ProviderCallContext {
        org_residency: principal.residency,
        waiver: crate::model_settings::stored_waiver(scope.as_ref(), state.provider.kind()).await,
        now: Utc::now(),
    };
    let bot_fast = match scope.sessions().get(session_id).await {
        Ok(Some(session)) => match scope.bots().get(session.bot_id).await {
            Ok(Some(bot)) => crate::model_routing::bot_fast_model(&bot.config),
            _ => None,
        },
        _ => None,
    };
    let server_fast = crate::model_routing::fast_model_from_env();
    let model =
        crate::model_routing::summary_model(model, bot_fast.as_deref(), server_fast.as_deref());
    if let Err(err) = maybe_summarise(
        scope.as_ref(),
        state.provider.as_ref(),
        Some(gov.vault.as_ref()),
        &ctx,
        &state.price_table,
        session_id,
        run_id,
        model,
        gov.enforces_policy(),
    )
    .await
    {
        tracing::warn!(%session_id, %err, "could not update the conversation summary");
    }
}

#[derive(Serialize)]
pub(crate) struct SessionMemoryView {
    summary: Option<String>,
    /// The summary covers messages up to and including this one.
    summary_covers_seq: u64,
    summary_updated_at: Option<DateTime<Utc>>,
    notes: Option<String>,
    notes_updated_at: Option<DateTime<Utc>>,
}

async fn require_session(
    scope: &dyn OrgScope,
    session_id: Uuid,
) -> Result<SessionRecord, ApiError> {
    scope
        .sessions()
        .get(session_id)
        .await?
        .ok_or_else(|| ApiError::not_found("session not found"))
}

fn internal(err: &AgentError) -> ApiError {
    ApiError::internal(err.to_string())
}

pub(crate) async fn get_memory(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(session_id): Path<Uuid>,
) -> Result<Json<SessionMemoryView>, ApiError> {
    let (_principal, scope) = authenticate(&state, &headers).await?;
    require_session(scope.as_ref(), session_id).await?;
    let summary = scope
        .session_notes()
        .get(session_id, SessionNoteKind::Summary)
        .await?;
    let notes = scope
        .session_notes()
        .get(session_id, SessionNoteKind::Notes)
        .await?;
    let open = |r: &Option<SessionNoteRecord>| -> Result<Option<String>, ApiError> {
        r.as_ref()
            .map(|r| unseal(scope.as_ref(), &r.body_enc).map_err(|e| internal(&e)))
            .transpose()
    };
    Ok(Json(SessionMemoryView {
        summary: open(&summary)?,
        summary_covers_seq: summary.as_ref().map_or(0, |s| s.covers_seq),
        summary_updated_at: summary.as_ref().map(|s| s.updated_at),
        notes: open(&notes)?,
        notes_updated_at: notes.as_ref().map(|n| n.updated_at),
    }))
}

#[derive(Deserialize)]
pub(crate) struct TextBody {
    text: String,
}

async fn put_note(
    state: &ApiState,
    headers: &HeaderMap,
    session_id: Uuid,
    kind: SessionNoteKind,
    text: &str,
) -> Result<StatusCode, ApiError> {
    let (principal, scope) = authenticate(state, headers).await?;
    require_session(scope.as_ref(), session_id).await?;
    let max = match kind {
        SessionNoteKind::Summary => MAX_SUMMARY_CHARS,
        SessionNoteKind::Notes => MAX_NOTES_CHARS,
    };
    let text = bounded(text, max);
    // An edited summary keeps what it covers, so the edit replaces the model's version.
    let covers_seq = scope
        .session_notes()
        .get(session_id, kind)
        .await?
        .map_or(0, |r| r.covers_seq);
    scope
        .session_notes()
        .upsert(SessionNoteRecord {
            org_id: principal.org_id,
            session_id,
            kind,
            body_enc: seal(scope.as_ref(), &text).map_err(|e| internal(&e))?,
            covers_seq,
            tainted: false,
            updated_at: Utc::now(),
        })
        .await?;
    append_audit(
        &*scope,
        &principal,
        &format!("session.{}.edit", kind.as_db_str()),
        &session_id.to_string(),
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn put_summary(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(session_id): Path<Uuid>,
    Json(body): Json<TextBody>,
) -> Result<StatusCode, ApiError> {
    put_note(
        &state,
        &headers,
        session_id,
        SessionNoteKind::Summary,
        &body.text,
    )
    .await
}

pub(crate) async fn put_notes(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(session_id): Path<Uuid>,
    Json(body): Json<TextBody>,
) -> Result<StatusCode, ApiError> {
    put_note(
        &state,
        &headers,
        session_id,
        SessionNoteKind::Notes,
        &body.text,
    )
    .await
}

/// All messages of a conversation, oldest first.
async fn all_messages(
    scope: &dyn OrgScope,
    session_id: Uuid,
) -> Result<Vec<MessageRecord>, ApiError> {
    let mut out = Vec::new();
    let mut after = 0;
    loop {
        let page = scope
            .messages()
            .list_paginated(session_id, after, 200)
            .await?;
        let Some(last) = page.last() else { break };
        after = last.seq;
        out.extend(page);
    }
    Ok(out)
}

/// Copies a conversation's messages (up to `up_to_seq`, all when `None`) and its notes into a
/// new conversation with `bot_id`. Tool output is not copied; replies carry results forward.
async fn copy_into_new(
    scope: &dyn OrgScope,
    principal: &crate::api::AuthPrincipal,
    from: &SessionRecord,
    bot_id: Uuid,
    title: String,
    up_to_seq: Option<u64>,
) -> Result<SessionRecord, ApiError> {
    let session = SessionRecord {
        id: Uuid::new_v4(),
        org_id: principal.org_id,
        bot_id,
        subject_id: principal.subject_id,
        title: Some(title),
        created_at: Utc::now(),
    };
    scope.sessions().create(session.clone()).await?;
    for m in all_messages(scope, from.id).await? {
        if up_to_seq.is_some_and(|s| m.seq > s) {
            break;
        }
        if m.role == MessageRole::Tool {
            continue;
        }
        scope
            .messages()
            .append(
                session.id,
                session.subject_id,
                m.role,
                m.content_enc,
                &m.content_key_ref,
                m.tainted,
            )
            .await?;
    }
    if let Some(notes) = scope
        .session_notes()
        .get(from.id, SessionNoteKind::Notes)
        .await?
    {
        scope
            .session_notes()
            .upsert(SessionNoteRecord {
                session_id: session.id,
                updated_at: Utc::now(),
                ..notes
            })
            .await?;
    }
    Ok(session)
}

#[derive(Deserialize)]
pub(crate) struct BranchReq {
    /// Keep messages up to and including this one. All of them when absent.
    up_to_seq: Option<u64>,
}

/// Starts a new conversation from this one as it was at `up_to_seq`, to try another way
/// without losing the original.
pub(crate) async fn branch_session(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(session_id): Path<Uuid>,
    Json(req): Json<BranchReq>,
) -> Result<(StatusCode, Json<SessionRecord>), ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let from = require_session(scope.as_ref(), session_id).await?;
    let title = format!(
        "Branch of {}",
        from.title
            .clone()
            .unwrap_or_else(|| "a conversation".into())
    );
    let branch = copy_into_new(
        scope.as_ref(),
        &principal,
        &from,
        from.bot_id,
        bounded(&title, 120),
        req.up_to_seq,
    )
    .await?;
    append_audit(
        &*scope,
        &principal,
        "session.branch",
        &branch.id.to_string(),
    )
    .await?;
    Ok((StatusCode::CREATED, Json(branch)))
}

#[derive(Deserialize)]
pub(crate) struct HandoverReq {
    bot_id: Uuid,
}

/// Continues this conversation with another bot: a new conversation for it with the same
/// messages and notes. Nothing runs until the person writes.
pub(crate) async fn handover_session(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(session_id): Path<Uuid>,
    Json(req): Json<HandoverReq>,
) -> Result<(StatusCode, Json<SessionRecord>), ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let from = require_session(scope.as_ref(), session_id).await?;
    let from_bot = scope.bots().get(from.bot_id).await?;
    let to_bot = scope
        .bots()
        .get(req.bot_id)
        .await?
        .ok_or_else(|| ApiError::not_found("bot not found"))?;
    if to_bot.state == uggla_store::BotState::Deleting {
        return Err(ApiError::bad_request("that bot is being deleted"));
    }
    let title = format!(
        "Handed over from {}: {}",
        from_bot.map_or_else(|| "another bot".into(), |b| b.name),
        from.title
            .clone()
            .unwrap_or_else(|| "a conversation".into())
    );
    let new = copy_into_new(
        scope.as_ref(),
        &principal,
        &from,
        to_bot.id,
        bounded(&title, 120),
        None,
    )
    .await?;
    append_audit(&*scope, &principal, "session.handover", &new.id.to_string()).await?;
    Ok((StatusCode::CREATED, Json(new)))
}

/// The conversation as Markdown: summary, notes, then every message.
pub(crate) async fn export_session(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(session_id): Path<Uuid>,
) -> Result<([(axum::http::HeaderName, &'static str); 2], String), ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let session = require_session(scope.as_ref(), session_id).await?;
    let mut md = format!(
        "# {}\n\nExported {}\n\n",
        session
            .title
            .clone()
            .unwrap_or_else(|| "Conversation".into()),
        Utc::now().format("%Y-%m-%d %H:%M UTC")
    );
    for (kind, heading) in [
        (SessionNoteKind::Summary, "Summary"),
        (SessionNoteKind::Notes, "Notes"),
    ] {
        if let Some(r) = scope.session_notes().get(session_id, kind).await? {
            let body = unseal(scope.as_ref(), &r.body_enc).map_err(|e| internal(&e))?;
            md.push_str(&format!("## {heading}\n\n{body}\n\n"));
        }
    }
    md.push_str("## Messages\n\n");
    for m in all_messages(scope.as_ref(), session_id).await? {
        if m.role == MessageRole::Tool {
            continue;
        }
        let who = match m.role {
            MessageRole::User => "You",
            MessageRole::Assistant => "Bot",
            _ => "System",
        };
        let text = unseal(scope.as_ref(), &m.content_enc).map_err(|e| internal(&e))?;
        md.push_str(&format!(
            "**{who}** · {}\n\n{text}\n\n",
            m.created_at.format("%Y-%m-%d %H:%M")
        ));
    }
    append_audit(
        &*scope,
        &principal,
        "session.export",
        &session_id.to_string(),
    )
    .await?;
    Ok((
        [
            (
                axum::http::header::CONTENT_TYPE,
                "text/markdown; charset=utf-8",
            ),
            (
                axum::http::header::CONTENT_DISPOSITION,
                "attachment; filename=\"conversation.md\"",
            ),
        ],
        md,
    ))
}

#[derive(Deserialize)]
pub(crate) struct SearchQuery {
    q: String,
    bot_id: Option<Uuid>,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
pub(crate) struct SearchHit {
    session_id: Uuid,
    session_title: Option<String>,
    bot_id: Uuid,
    seq: u64,
    role: MessageRole,
    snippet: String,
    created_at: DateTime<Utc>,
}

const MAX_HITS: usize = 50;
/// Conversations are read in pages of this many; every page is read.
const SESSION_PAGE: u32 = 200;

/// Up to 160 characters around the first case-insensitive match of `needle`, or `None`.
#[must_use]
pub(crate) fn snippet(text: &str, needle_lower: &str) -> Option<String> {
    let lower = text.to_lowercase();
    let at = lower.find(needle_lower)?;
    // Work in characters so the cut never splits one. A character can become several in lower
    // case, so the place in `lower` is counted back to the one in `text`.
    let at_lower = lower[..at].chars().count();
    let mut passed = 0;
    let at_char = text
        .chars()
        .take_while(|c| {
            passed += c.to_lowercase().count();
            passed <= at_lower
        })
        .count();
    let chars: Vec<char> = text.chars().collect();
    let start = at_char.saturating_sub(60);
    let end = (at_char + needle_lower.chars().count() + 100).min(chars.len());
    let mut s: String = chars[start..end].iter().collect();
    s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if start > 0 {
        s.insert(0, '…');
    }
    if end < chars.len() {
        s.push('…');
    }
    Some(s)
}

/// Finds messages containing the words, newest conversations first. Messages are sealed, so
/// this reads them on the server, every conversation of each bot, a page at a time. Only the
/// newest hits are kept, so memory stays bounded however long the history is.
pub(crate) async fn search(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Query(q): Query<SearchQuery>,
) -> Result<Json<Vec<SearchHit>>, ApiError> {
    let (_principal, scope) = authenticate(&state, &headers).await?;
    let needle = q.q.trim().to_lowercase();
    if needle.chars().count() < 2 {
        return Err(ApiError::bad_request("search for at least two characters"));
    }
    let task_sessions = scope.background_tasks().task_session_ids().await?;
    let bots: Vec<Uuid> = match q.bot_id {
        Some(id) => vec![id],
        None => scope
            .bots()
            .list(false)
            .await?
            .into_iter()
            .map(|b| b.id)
            .collect(),
    };
    let mut hits = Vec::new();
    for bot in bots {
        let mut offset = 0u32;
        loop {
            let page = scope
                .sessions()
                .list_by_bot(bot, SESSION_PAGE, offset)
                .await?;
            let Some(read) = u32::try_from(page.len()).ok().filter(|n| *n > 0) else {
                break;
            };
            offset = offset.saturating_add(read);
            for session in page {
                if task_sessions.contains(&session.id) {
                    continue;
                }
                for m in all_messages(scope.as_ref(), session.id).await? {
                    if m.role == MessageRole::Tool {
                        continue;
                    }
                    let text = unseal(scope.as_ref(), &m.content_enc).map_err(|e| internal(&e))?;
                    if let Some(snippet) = snippet(&text, &needle) {
                        hits.push(SearchHit {
                            session_id: session.id,
                            session_title: session.title.clone(),
                            bot_id: session.bot_id,
                            seq: m.seq,
                            role: m.role,
                            snippet,
                            created_at: m.created_at,
                        });
                    }
                }
                if hits.len() > MAX_HITS * 4 {
                    hits.sort_by_key(|h| std::cmp::Reverse(h.created_at));
                    hits.truncate(MAX_HITS);
                }
            }
            if read < SESSION_PAGE {
                break;
            }
        }
    }
    hits.sort_by_key(|h| std::cmp::Reverse(h.created_at));
    hits.truncate(MAX_HITS);
    Ok(Json(hits))
}

#[derive(Serialize)]
pub(crate) struct TimelineEntry {
    run_id: Uuid,
    state: uggla_store::RunState,
    created_at: DateTime<Utc>,
    finished_at: Option<DateTime<Utc>>,
    cost_micro_eur: i64,
    approvals: usize,
    paused: bool,
}

/// Every run of a conversation with its cost and approvals, oldest first.
pub(crate) async fn timeline(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(session_id): Path<Uuid>,
) -> Result<Json<Vec<TimelineEntry>>, ApiError> {
    let (_principal, scope) = authenticate(&state, &headers).await?;
    require_session(scope.as_ref(), session_id).await?;
    let mut runs = scope.runs().list_by_session(session_id).await?;
    runs.sort_by_key(|r| r.created_at);
    let mut out = Vec::with_capacity(runs.len());
    for run in runs {
        let cost_micro_eur = scope
            .usage()
            .list_by_run(run.id)
            .await?
            .iter()
            .filter_map(|u| u.cost_micro_eur)
            .sum();
        out.push(TimelineEntry {
            approvals: scope.approvals().list_by_run(run.id).await?.len(),
            paused: scope.run_pauses().is_paused(run.id).await?,
            run_id: run.id,
            state: run.state,
            created_at: run.created_at,
            finished_at: run.finished_at,
            cost_micro_eur,
        });
    }
    Ok(Json(out))
}

#[cfg(test)]
mod snippet_tests {
    use super::snippet;

    #[test]
    fn a_snippet_shows_the_match_in_context_without_splitting_characters() {
        let text = format!(
            "{} the Zürich offsite is booked {}",
            "ä".repeat(100),
            "ö".repeat(200)
        );
        let s = snippet(&text, "zürich").unwrap();
        assert!(s.contains("Zürich offsite"));
        assert!(s.starts_with('…') && s.ends_with('…'));
        assert_eq!(snippet("nothing here", "zürich"), None);
    }

    #[test]
    fn text_that_grows_in_lower_case_is_cut_at_the_match() {
        let text = format!("{}x marks the spot", "İ".repeat(200));
        let found = snippet(&text, "x marks").unwrap();
        assert!(found.ends_with("İx marks the spot"), "{found}");
        assert_eq!(snippet(&"İ".repeat(200), "x"), None);
        assert!(snippet(&"İ".repeat(200), "i").is_some());
    }
}
