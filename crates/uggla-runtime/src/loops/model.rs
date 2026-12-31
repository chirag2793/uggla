//! One governed model call without tools, for the evaluator, the reviewer and the experiment
//! proposer. Same rules as a run step: the provider residency guard, budgets reserved first,
//! private values tokenized before they leave the server, usage recorded against the run.

use futures_util::StreamExt;
use uggla_core::SubjectId;
use uggla_llm::budget::BudgetService;
use uggla_llm::{
    ChatMessage, CompletionRequest, Delta, LlmProvider, PriceTable, ProviderCallContext, Role,
    stream_with_guard, usage_from_response,
};
use uggla_store::{OrgScope, UsageRecord};
use uggla_tools::tokenize::Tokenizer;
use uggla_vault::VaultService;
use uuid::Uuid;

use uggla_agent_types::error::AgentError;

#[derive(Clone, Copy)]
pub struct OneShot<'a> {
    pub scope: &'a dyn OrgScope,
    pub provider: &'a dyn LlmProvider,
    pub ctx: &'a ProviderCallContext,
    pub price_table: &'a PriceTable,
    /// Tokenizes the request when set (the run's vault, unless the model is local).
    pub vault: Option<&'a VaultService>,
    pub enforce_budgets: bool,
    pub run_id: Uuid,
    pub session_id: Uuid,
    pub bot_id: Option<Uuid>,
    pub subject: SubjectId,
}

impl OneShot<'_> {
    /// Asks `model` once. `Ok(None)` when a budget is at its cap and the call was skipped.
    pub async fn ask(
        &self,
        model: &str,
        system: &str,
        user: &str,
        max_tokens: u32,
    ) -> Result<Option<String>, AgentError> {
        let now = chrono::Utc::now();
        let mut content = user.to_string();
        if let Some(vault) = self.vault {
            content = Tokenizer::tokenize_and_persist(
                self.scope,
                vault,
                self.run_id,
                self.subject,
                &content,
                now + chrono::Duration::hours(24),
                now,
            )
            .await
            .map_err(|e| AgentError::PolicyDenied(e.to_string()))?;
        }
        let req = CompletionRequest {
            model: model.to_string(),
            system: Some(system.to_string()),
            messages: vec![ChatMessage {
                role: Role::User,
                content,
                tool_call_id: None,
                tool_calls: Vec::new(),
                images: Vec::new(),
            }],
            tools: Vec::new(),
            max_tokens: Some(crate::context_window::side_job_limit(model, max_tokens)),
            temperature: Some(0.0),
            enable_vision: false,
        };
        let held = if self.enforce_budgets {
            let estimate = crate::session_memory::summary_estimate(
                self.price_table,
                self.provider.kind(),
                model,
                &req,
            );
            match crate::session_memory::reserve_for_summary(
                self.scope,
                self.run_id,
                self.session_id,
                self.bot_id,
                estimate,
                self.subject,
            )
            .await?
            {
                Some(held) => held,
                None => return Ok(None),
            }
        } else {
            Vec::new()
        };
        let called = async {
            let mut stream = stream_with_guard(
                self.provider,
                self.ctx,
                req,
                tokio_util::sync::CancellationToken::new(),
            )
            .await?;
            let mut text = String::new();
            let mut usage = uggla_llm::TokenUsage::default();
            while let Some(item) = stream.next().await {
                match item? {
                    Delta::Text(chunk) => text.push_str(&chunk),
                    Delta::Usage(u) => usage = u,
                    _ => {}
                }
            }
            Ok::<_, AgentError>((text, usage))
        }
        .await;
        let (text, usage) = match called {
            Ok(done) => done,
            Err(err) => {
                for rid in &held {
                    let _ = BudgetService::release(self.scope, *rid).await;
                }
                return Err(err);
            }
        };
        let cost = usage_from_response(self.provider.kind(), model, None, usage, self.price_table);
        for rid in &held {
            let _ = BudgetService::settle(self.scope, *rid, cost.cost_micro_eur.unwrap_or(0)).await;
        }
        self.scope
            .usage()
            .record(UsageRecord {
                id: Uuid::new_v4(),
                org_id: self.scope.org_id(),
                run_id: Some(self.run_id),
                provider: serde_json::to_string(&self.provider.kind())
                    .unwrap_or_default()
                    .trim_matches('"')
                    .to_string(),
                model: model.to_string(),
                input_tokens: Some(usage.input_tokens as i64),
                output_tokens: Some(usage.output_tokens as i64),
                cached_tokens: usage.cached_tokens.and_then(|n| i64::try_from(n).ok()),
                figure_kind: if cost.cost_micro_eur.is_some() {
                    "estimated".into()
                } else {
                    "computed".into()
                },
                cost_micro_eur: cost.cost_micro_eur,
                reported_cost_micro: None,
                reported_currency: None,
                price_table_version: cost.price_table_version.clone(),
                created_at: chrono::Utc::now(),
            })
            .await?;
        Ok(Some(text))
    }
}

/// The first JSON object in a model reply, which may be wrapped in prose or a fence.
pub fn json_object(reply: &str) -> Option<serde_json::Value> {
    let start = reply.find('{')?;
    let end = reply.rfind('}')?;
    if end <= start {
        return None;
    }
    serde_json::from_str(&reply[start..=end])
        .ok()
        .filter(serde_json::Value::is_object)
}

#[cfg(test)]
mod tests {
    use super::json_object;

    #[test]
    fn finds_the_object_in_a_reply() {
        let v = json_object("Sure.\n```json\n{\"met\": true, \"reason\": \"ok\"}\n```").unwrap();
        assert_eq!(v["met"], true);
        assert!(json_object("no json here").is_none());
        assert!(json_object("} {").is_none());
    }
}
