//! Pages: a report or dashboard a bot writes and keeps up to date, readable by the people in
//! the organisation. The bot writes Markdown; the web app shows it as sanitised text.

use async_trait::async_trait;
use axum::extract::{Path, Query, State};
use axum::routing::get;
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Arc;
use uggla_llm::{ToolCall, ToolDefinition};
use uggla_store::{OrgScope, PageRecord};
use uuid::Uuid;

use crate::agent_loop::{ToolExecutor, ToolOutput};
use crate::api::{ApiError, ApiState, AuthPrincipal, append_audit, authenticate};
use crate::automation::run_context;
use crate::error::AgentError;

pub(crate) use crate::tool_registry::names::PUBLISH_PAGE_TOOL;
const MAX_TITLE_CHARS: usize = 120;
const MAX_CONTENT_CHARS: usize = 100_000;
const MAX_SLUG_CHARS: usize = 60;
const MAX_PAGES_PER_BOT: usize = 50;

/// A slug is lowercase letters, digits and dashes, so it is safe in a link and a file name.
pub(crate) fn valid_slug(slug: &str) -> bool {
    !slug.is_empty()
        && slug.chars().count() <= MAX_SLUG_CHARS
        && !slug.starts_with('-')
        && !slug.ends_with('-')
        && slug
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// Adds `publish_page` to a bot's tools.
pub(crate) struct PageTools {
    pub inner: Arc<dyn ToolExecutor>,
    pub state: ApiState,
    pub principal: AuthPrincipal,
    pub bot_id: Uuid,
    pub run_id: Uuid,
}

fn said(summary: &str, ok: bool) -> ToolOutput {
    ToolOutput {
        summary: summary.into(),
        raw_json: json!({ "ok": ok }),
        idempotent: true,
        tainted: false,
    }
}

impl PageTools {
    async fn publish(&self, call: &ToolCall) -> Result<ToolOutput, AgentError> {
        let args = serde_json::from_str::<Value>(&call.arguments_json).unwrap_or(Value::Null);
        let slug = args.get("slug").and_then(Value::as_str).unwrap_or("");
        let title = args
            .get("title")
            .and_then(Value::as_str)
            .map(|t| t.split_whitespace().collect::<Vec<_>>().join(" "))
            .unwrap_or_default();
        let content = args.get("content").and_then(Value::as_str).unwrap_or("");
        if !valid_slug(slug) {
            return Ok(said(
                "Not published: `slug` is lowercase letters, digits and dashes, up to 60.",
                false,
            ));
        }
        if title.is_empty() || title.chars().count() > MAX_TITLE_CHARS {
            return Ok(said("Not published: give a short `title`.", false));
        }
        if content.trim().is_empty() || content.chars().count() > MAX_CONTENT_CHARS {
            return Ok(said(
                "Not published: `content` is Markdown, 1 to 100000 characters.",
                false,
            ));
        }
        let scope = self.state.store.scope(self.principal.org_id).await?;
        if scope
            .pages()
            .get_by_slug(self.bot_id, slug)
            .await?
            .is_none()
            && scope.pages().list(Some(self.bot_id)).await?.len() >= MAX_PAGES_PER_BOT
        {
            return Ok(said(
                "Not published: this bot already has the most pages it can keep.",
                false,
            ));
        }
        // Written by a run that may have read untrusted content, so say so on the page.
        let tainted = run_context::conversation_tainted(scope.as_ref(), self.run_id).await?;
        let now = Utc::now();
        let stored = scope
            .pages()
            .upsert(PageRecord {
                id: Uuid::new_v4(),
                org_id: self.principal.org_id,
                bot_id: self.bot_id,
                slug: slug.to_string(),
                title_enc: scope.seal_interim(title.as_bytes())?,
                content_enc: scope.seal_interim(content.as_bytes())?,
                tainted,
                version: 1,
                created_at: now,
                updated_at: now,
            })
            .await?;
        append_audit(
            scope.as_ref(),
            &self.principal,
            "page.publish",
            &stored.id.to_string(),
        )
        .await
        .map_err(|_| AgentError::ToolFailed("could not record the page".into()))?;
        Ok(ToolOutput {
            summary: format!(
                "Published \"{title}\" (version {}). People in the organisation can read it \
                 under Pages. Publish again with the same slug to update it.",
                stored.version
            ),
            raw_json: json!({ "ok": true, "page_id": stored.id, "version": stored.version }),
            idempotent: true,
            tainted: false,
        })
    }
}

#[async_trait]
impl ToolExecutor for PageTools {
    fn definitions(&self) -> Vec<ToolDefinition> {
        let mut defs = self.inner.definitions();
        defs.push(ToolDefinition {
            name: PUBLISH_PAGE_TOOL.into(),
            description: "Write or update a page: a report, summary or dashboard in Markdown \
                          that people in the organisation can open and read. Use the same slug \
                          to update a page you wrote before, so a recurring report stays in one \
                          place. Send the whole page every time."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "slug": { "type": "string", "description": "Lowercase letters, digits, dashes." },
                    "title": { "type": "string" },
                    "content": { "type": "string", "description": "The page, in Markdown." }
                },
                "required": ["slug", "title", "content"]
            }),
        });
        defs
    }

    fn is_idempotent(&self, tool_name: &str) -> bool {
        tool_name == PUBLISH_PAGE_TOOL || self.inner.is_idempotent(tool_name)
    }

    async fn execute(
        &self,
        call: &ToolCall,
        idempotency_key: &str,
    ) -> Result<ToolOutput, AgentError> {
        if call.name == PUBLISH_PAGE_TOOL {
            self.publish(call).await
        } else {
            self.inner.execute(call, idempotency_key).await
        }
    }
}

#[derive(Debug, Serialize)]
struct PageSummary {
    id: Uuid,
    bot_id: Uuid,
    bot_name: String,
    slug: String,
    title: String,
    version: u32,
    tainted: bool,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(Debug, Serialize)]
struct PageView {
    #[serde(flatten)]
    summary: PageSummary,
    content: String,
}

fn unseal(scope: &dyn OrgScope, sealed: &[u8]) -> Result<String, ApiError> {
    scope
        .unseal_interim(sealed)
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .map_err(|e| ApiError::internal(e.to_string()))
}

async fn summarise(scope: &dyn OrgScope, p: &PageRecord) -> Result<PageSummary, ApiError> {
    let bot_name = scope
        .bots()
        .get(p.bot_id)
        .await?
        .map(|b| b.name)
        .unwrap_or_default();
    Ok(PageSummary {
        id: p.id,
        bot_id: p.bot_id,
        bot_name,
        slug: p.slug.clone(),
        title: unseal(scope, &p.title_enc)?,
        version: p.version,
        tainted: p.tainted,
        created_at: p.created_at,
        updated_at: p.updated_at,
    })
}

#[derive(Debug, Deserialize)]
struct ListQuery {
    bot_id: Option<Uuid>,
}

async fn list_pages(
    State(state): State<ApiState>,
    headers: axum::http::HeaderMap,
    Query(q): Query<ListQuery>,
) -> Result<Json<Vec<PageSummary>>, ApiError> {
    let (_principal, scope) = authenticate(&state, &headers).await?;
    let mut out = Vec::new();
    for page in scope.pages().list(q.bot_id).await? {
        out.push(summarise(scope.as_ref(), &page).await?);
    }
    Ok(Json(out))
}

async fn get_page(
    State(state): State<ApiState>,
    headers: axum::http::HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<PageView>, ApiError> {
    let (_principal, scope) = authenticate(&state, &headers).await?;
    let page = scope
        .pages()
        .get(id)
        .await?
        .ok_or_else(|| ApiError::not_found("page not found"))?;
    let content = unseal(scope.as_ref(), &page.content_enc)?;
    Ok(Json(PageView {
        summary: summarise(scope.as_ref(), &page).await?,
        content,
    }))
}

async fn delete_page(
    State(state): State<ApiState>,
    headers: axum::http::HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<axum::http::StatusCode, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    if !scope.pages().delete(id).await? {
        return Err(ApiError::not_found("page not found"));
    }
    append_audit(scope.as_ref(), &principal, "page.delete", &id.to_string()).await?;
    Ok(axum::http::StatusCode::NO_CONTENT)
}

pub(crate) fn routes() -> Router<ApiState> {
    Router::new()
        .route("/v1/pages", get(list_pages))
        .route("/v1/pages/{id}", get(get_page).delete(delete_page))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs_are_safe_in_a_link() {
        for ok in ["weekly-report", "a", "q3-2026"] {
            assert!(valid_slug(ok), "{ok}");
        }
        for bad in [
            "",
            "Weekly",
            "a b",
            "a/b",
            "../x",
            "-a",
            "a-",
            "a_b",
            &"x".repeat(61),
        ] {
            assert!(!valid_slug(bad), "{bad}");
        }
    }
}
