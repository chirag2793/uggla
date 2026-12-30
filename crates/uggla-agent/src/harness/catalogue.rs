//! The tools a harness can look up instead of being given all at once.
//!
//! The browser of the bot's computer and the owner's connectors can come to a hundred tools.
//! Listing them all would fill the harness's context, and most turns use none. So the MCP server
//! offers three small tools (`tool_search`, `tool_describe` and `tool_call`) and everything else is
//! found through them.
//!
//! `tool_call` decides nothing new: each target goes through the same policy, grants and
//! approvals as when Uggla's own loop calls it.

use std::sync::Arc;

use chrono::Utc;
use serde_json::{Value, json};
use uggla_approvals::policy::{InitiatorKind, PolicyEffect, PolicyInput, RiskClass, evaluate};
use uggla_core::SubjectId;
use uggla_llm::{ToolCall, ToolDefinition};
use uggla_store::{OrgScope, RunRecord, Store};
use uuid::Uuid;

use super::mcp_server::Verdict;
use crate::agent_loop::ToolExecutor;
use crate::api::{AuthPrincipal, GovernanceHandles};
use crate::connector_dispatch::{ConnectorAuthOutcome, DispatchTarget};
use crate::sandbox::{ASK_HUMAN_TOOL, SandboxTools, VaultFillContext, is_browser_tool};

/// Most tools one search answers with.
const MAX_FOUND: usize = 12;
const SUMMARY_CHARS: usize = 220;

pub(super) struct Catalogue<'a> {
    pub store: &'a Arc<dyn Store>,
    pub gov: &'a Arc<GovernanceHandles>,
    pub scope: &'a dyn OrgScope,
    pub principal: &'a AuthPrincipal,
    pub run: RunRecord,
}

/// How well a tool fits the words of a query; 0 is not at all.
fn score(def: &ToolDefinition, words: &[String]) -> usize {
    let name = def.name.to_lowercase();
    let about = def.description.to_lowercase();
    words
        .iter()
        .map(|w| {
            if name.contains(w.as_str()) {
                3
            } else {
                usize::from(about.contains(w.as_str()))
            }
        })
        .sum()
}

fn first_chars(text: &str, max: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out: String = flat.chars().take(max).collect();
    if out.len() < flat.len() {
        out.push('…');
    }
    out
}

fn found(defs: &[ToolDefinition], query: &str) -> String {
    let words: Vec<String> = query
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.len() > 1)
        .map(str::to_string)
        .collect();
    let mut hits: Vec<(usize, &ToolDefinition)> = defs
        .iter()
        .map(|d| (score(d, &words), d))
        .filter(|(s, _)| *s > 0)
        .collect();
    hits.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.name.cmp(&b.1.name)));
    if hits.is_empty() {
        let mut names: Vec<&str> = defs.iter().map(|d| d.name.as_str()).collect();
        names.sort_unstable();
        return if names.is_empty() {
            "There are no more tools: this bot has no computer and no connectors.".into()
        } else {
            format!("Nothing matches. All the tools: {}", names.join(", "))
        };
    }
    let more = hits.len().saturating_sub(MAX_FOUND);
    let mut out: Vec<String> = hits
        .iter()
        .take(MAX_FOUND)
        .map(|(_, d)| {
            format!(
                "- {}: {}",
                d.name,
                first_chars(&d.description, SUMMARY_CHARS)
            )
        })
        .collect();
    if more > 0 {
        out.push(format!(
            "({more} more; search with other words to see them)"
        ));
    }
    out.push("Read a tool's arguments with tool_describe, then run it with tool_call.".into());
    out.join("\n")
}

/// The target of a `tool_call`, and the arguments for it.
pub(super) fn target(args: &Value) -> Result<(String, Value), String> {
    let name = args
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .ok_or("`name` is needed: a tool found with tool_search")?;
    let inner = match args.get("arguments") {
        None | Some(Value::Null) => json!({}),
        Some(v @ Value::Object(_)) => v.clone(),
        // Some models write the object as text.
        Some(Value::String(s)) => serde_json::from_str::<Value>(s)
            .ok()
            .filter(Value::is_object)
            .ok_or("`arguments` must be an object")?,
        Some(_) => return Err("`arguments` must be an object".into()),
    };
    Ok((name.to_string(), inner))
}

impl Catalogue<'_> {
    fn browser(&self) -> Option<SandboxTools> {
        let manager = self.gov.sandboxes.clone()?;
        Some(
            SandboxTools::new(manager, self.run.bot_id).with_vault_context(VaultFillContext {
                store: Arc::clone(self.store),
                vault: Arc::clone(&self.gov.vault),
                org_id: self.principal.org_id,
                actor: self.principal.subject_id,
            }),
        )
    }

    async fn defs(&self) -> Result<Vec<ToolDefinition>, String> {
        let mut defs: Vec<ToolDefinition> = self
            .browser()
            .map(|b| b.definitions())
            .unwrap_or_default()
            .into_iter()
            // Asking for help pauses Uggla's own loop; a harness asks in its reply instead.
            .filter(|d| is_browser_tool(&d.name) && d.name != ASK_HUMAN_TOOL)
            .collect();
        if let Some(cd) = &self.gov.connector_dispatch {
            defs.extend(
                cd.tool_definitions_for_bot(self.scope, self.run.bot_id)
                    .await
                    .map_err(|e| e.to_string())?,
            );
        }
        Ok(defs)
    }

    pub async fn search(&self, query: &str) -> Result<String, String> {
        Ok(found(&self.defs().await?, query))
    }

    async fn find(&self, name: &str) -> Result<ToolDefinition, String> {
        self.defs()
            .await?
            .into_iter()
            .find(|d| d.name == name)
            .ok_or_else(|| format!("there is no tool called `{name}`; use tool_search"))
    }

    pub async fn describe(&self, name: &str) -> Result<String, String> {
        let def = self.find(name).await?;
        Ok(format!(
            "{}\n\n{}\n\nArguments (JSON Schema):\n{}",
            def.name, def.description, def.input_schema
        ))
    }

    /// Whether this call may run, waits for the person, or is refused.
    pub async fn judge(&self, name: &str, args: &Value) -> Verdict {
        if let Err(why) = self.find(name).await {
            return Verdict::Refuse(why);
        }
        if let Some(cd) = &self.gov.connector_dispatch
            && let Some(DispatchTarget::Connector {
                connector_id,
                tool_name,
                connector,
            }) = cd.resolve_target(name)
        {
            return match cd
                .authorize_connector_call(
                    self.scope,
                    &self.run,
                    SubjectId::from_uuid(self.run.bot_id),
                    &connector_id,
                    &tool_name,
                    connector,
                    self.run.tainted,
                    true,
                    false,
                    Utc::now(),
                )
                .await
            {
                Ok(ConnectorAuthOutcome::Authorized(_)) => Verdict::Run,
                Ok(ConnectorAuthOutcome::ApprovalRequired { risk_class, .. }) => {
                    Verdict::Ask(risk_class.as_db_str())
                }
                Err(err) => Verdict::Refuse(err.to_string()),
            };
        }
        let risk = if is_browser_tool(name) {
            self.browser_risk(name, args).await
        } else {
            RiskClass::Read
        };
        let now = Utc::now();
        let rules = match self
            .scope
            .policy_rules()
            .list_applicable(Some(self.run.bot_id), now)
            .await
        {
            Ok(rules) => rules,
            Err(err) => return Verdict::Refuse(err.to_string()),
        };
        let decision = evaluate(
            &rules,
            &PolicyInput {
                org_id: self.scope.org_id(),
                bot_id: self.run.bot_id,
                tool_name: name.to_string(),
                risk_class: Some(risk),
                origin: args.get("url").and_then(Value::as_str).map(str::to_string),
                tainted: self.run.tainted,
                initiator: InitiatorKind::Bot,
                now,
            },
        );
        match decision.effect {
            PolicyEffect::Allow => Verdict::Run,
            PolicyEffect::Ask => Verdict::Ask(decision.risk_class.as_db_str()),
            PolicyEffect::Deny => Verdict::Refuse(decision.reason),
        }
    }

    /// As in Uggla's own loop: a browser on the person's own machine acts as them, so it is held
    /// to the strict rules.
    async fn browser_risk(&self, name: &str, args: &Value) -> RiskClass {
        let Some(computers) = &self.gov.sandboxes else {
            return crate::sandbox::classify_browser_tool_risk(name, args, None);
        };
        let local = computers.local_browser();
        if local.is_active(self.run.bot_id).await {
            let target = local.seen_element(self.run.bot_id, args);
            crate::sandbox::classify_browser_tool_risk(name, args, target.as_ref())
        } else {
            let target = computers.seen_element(self.run.bot_id, args);
            crate::sandbox::classify_container_browser_risk(name, args, target.as_ref())
        }
    }

    /// Run a call [`Self::judge`] let through; `approved` when a person did.
    pub async fn call(&self, name: &str, args: &Value, approved: bool) -> Result<String, String> {
        let call = ToolCall {
            id: Uuid::new_v4().to_string(),
            name: name.to_string(),
            arguments_json: args.to_string(),
        };
        let actor = SubjectId::from_uuid(self.run.bot_id);
        let out = match self
            .gov
            .connector_dispatch
            .as_ref()
            .and_then(|cd| Some((cd, cd.resolve_target(name)?)))
        {
            Some((
                cd,
                DispatchTarget::Connector {
                    connector_id,
                    tool_name,
                    connector,
                },
            )) => {
                let now = Utc::now();
                // Checked again: the grant may have changed while the person was deciding.
                match cd
                    .authorize_connector_call(
                        self.scope,
                        &self.run,
                        actor,
                        &connector_id,
                        &tool_name,
                        connector,
                        self.run.tainted,
                        true,
                        approved,
                        now,
                    )
                    .await
                    .map_err(|e| e.to_string())?
                {
                    ConnectorAuthOutcome::Authorized(prepared) => {
                        cd.execute_prepared_call(
                            self.scope, &self.run, actor, *prepared, &call, now,
                        )
                        .await
                    }
                    ConnectorAuthOutcome::ApprovalRequired { reason, .. } => return Err(reason),
                }
            }
            Some((cd, DispatchTarget::Search { .. })) => cd.execute_search_call(&call).await,
            None => {
                let browser = self
                    .browser()
                    .filter(|_| is_browser_tool(name))
                    .ok_or_else(|| format!("there is no tool called `{name}`"))?;
                if let Some(manager) = &self.gov.sandboxes {
                    manager
                        .prepare(self.scope, self.run.bot_id)
                        .await
                        .map_err(|e| format!("could not prepare the computer: {e}"))?;
                    // The person's own browser is not part of the computer they took over.
                    if !manager.local_browser().is_active(self.run.bot_id).await {
                        super::mcp_tools::leave_the_person_alone(
                            self.scope,
                            manager,
                            self.run.bot_id,
                        )
                        .await?;
                    }
                }
                browser.execute(&call, &call.id).await
            }
        }
        .map_err(|e| e.to_string())?;
        super::mcp_tools::mark_tainted(self.scope, self.run.id).await;
        Ok(format!(
            "<uggla_tool_output tool=\"{}\" trust=\"untrusted\">\n{}\n</uggla_tool_output>",
            name.replace('"', "'"),
            out.summary
                .replace("</uggla_tool_output", "<\\/uggla_tool_output")
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn def(name: &str, description: &str) -> ToolDefinition {
        ToolDefinition {
            name: name.into(),
            description: description.into(),
            input_schema: json!({}),
        }
    }

    #[test]
    fn a_search_puts_the_tool_named_like_it_first() {
        let defs = [
            def("browser_open", "Open a page, or a calendar"),
            def("google:calendar_list", "List events"),
            def("github:issues", "List issues"),
        ];
        let out = found(&defs, "Calendar");
        let (a, b) = (
            out.find("google:calendar_list").unwrap(),
            out.find("browser_open").unwrap(),
        );
        assert!(a < b && !out.contains("github"), "{out}");
        assert!(found(&defs, "zebra").contains("github:issues"));
        assert!(found(&[], "zebra").contains("no more tools"));
    }

    #[test]
    fn a_call_names_a_tool_and_gives_an_object() {
        let (n, a) = target(&json!({ "name": "x", "arguments": "{\"a\":1}" })).unwrap();
        assert_eq!((n.as_str(), &a["a"]), ("x", &json!(1)));
        assert_eq!(target(&json!({ "name": "x" })).unwrap().1, json!({}));
        assert!(target(&json!({ "name": "x", "arguments": [1] })).is_err());
        assert!(target(&json!({ "arguments": {} })).is_err());
    }
}
