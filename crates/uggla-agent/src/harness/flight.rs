//! How much a bot's coding agent may do before it asks: the person's choice, kept per bot.
//!
//! It covers commands and file changes only. What reaches further (memories, bots, connector writes,
//! sending, paying, sign-ins, another MCP server's tools) is asked about at every level.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Arc;
use uggla_core::ActorId;
use uggla_store::{NewAudit, OrgScope};
use uuid::Uuid;

use super::mcp_tools::{COMPUTER_SHELL, COMPUTER_WRITE_FILE};
use crate::api::{ApiError, ApiState, append_audit, authenticate};
use crate::sandbox::{SandboxManager, can_reach_sign_ins};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Flight {
    /// Asks before every command and change.
    Perch,
    /// Works in the bot's own computer without asking, as Uggla's own loop does.
    #[default]
    Glide,
    /// Also runs commands and changes files on the person's computer without asking.
    Soar,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct FlightLevel {
    pub level: Flight,
}

fn key(bot_id: Uuid) -> String {
    format!("flight:{bot_id}")
}

/// The bot's level now. Read for each request, so a change counts in the middle of a reply.
/// A choice that cannot be read or understood means asking.
pub(crate) async fn level(scope: &dyn OrgScope, bot_id: Uuid) -> Flight {
    match scope.desktop().get_app_setting(&key(bot_id)).await {
        Ok(None) => Flight::default(),
        Ok(Some(kept)) => serde_json::from_value(kept.value).unwrap_or(Flight::Perch),
        Err(err) => {
            tracing::warn!(%bot_id, %err, "could not read how much the bot may do; it asks");
            Flight::Perch
        }
    }
}

impl Flight {
    /// Whether one of Uggla's own tools goes ahead. `sign_ins` says that the call could reach
    /// what the person signed in to on the bot's computer.
    pub(super) fn covers_ours(self, tool: &str, sign_ins: bool) -> bool {
        self != Self::Perch && !sign_ins && matches!(tool, COMPUTER_SHELL | COMPUTER_WRITE_FILE)
    }

    /// Whether a tool of the harness itself goes ahead. It acts on the person's own computer.
    pub(super) fn covers_theirs(self, kind: &str, tool_call: &Value) -> bool {
        self == Self::Soar
            && matches!(
                kind,
                "execute" | "edit" | "delete" | "move" | "read" | "search"
            )
            && !of_another_server(tool_call)
    }
}

/// Whether the harness wants to use a tool of an MCP server the person gave it. That can be their
/// signed-in browser or their mail, whatever kind the harness says it is.
fn of_another_server(call: &Value) -> bool {
    let named = |at: &str| call.pointer(at).is_some_and(|v| !v.is_null());
    ["rawInput", "args"].iter().any(|at| {
        ["ServerName", "server_name", "server"]
            .iter()
            .any(|key| named(&format!("/{at}/{key}")))
    }) || call
        .pointer("/_meta/claudeCode/toolName")
        .and_then(Value::as_str)
        .is_some_and(|name| name.starts_with("mcp__"))
}

/// Whether a call in the bot's computer could take or use what the person signed in to there.
pub(super) fn reaches_sign_ins(
    computers: Option<&Arc<SandboxManager>>,
    bot_id: Uuid,
    tool: &str,
    args: &Value,
    tainted: bool,
) -> bool {
    let name = match tool {
        COMPUTER_SHELL => "shell_exec",
        COMPUTER_WRITE_FILE => "write_file",
        _ => return false,
    };
    computers.is_some_and(|c| {
        can_reach_sign_ins(name, args, tainted) && c.commands_reach_sign_ins(bot_id)
    })
}

/// Note in the audit log that something went ahead without a question.
pub(super) async fn record(scope: &dyn OrgScope, bot_id: Uuid, run_id: Uuid, tool: &str) -> bool {
    let audit = scope.audit();
    let Ok(payload_hmac) =
        uggla_store::audit::scoped_payload_hmac(audit, &("run", run_id, tool)).await
    else {
        return false;
    };
    audit
        .append(NewAudit {
            id: None,
            actor_uuid: ActorId::from_uuid(bot_id),
            action_class: "approval.not_asked".into(),
            payload_hmac,
            created_at: Some(Utc::now()),
        })
        .await
        .is_ok()
}

async fn known(scope: &dyn OrgScope, bot_id: Uuid) -> Result<(), ApiError> {
    scope
        .bots()
        .get(bot_id)
        .await?
        .map(drop)
        .ok_or_else(|| ApiError::not_found("bot not found"))
}

/// `GET /v1/bots/{id}/flight`
pub(crate) async fn get_flight(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(bot_id): Path<Uuid>,
) -> Result<Json<FlightLevel>, ApiError> {
    let (_, scope) = authenticate(&state, &headers).await?;
    known(scope.as_ref(), bot_id).await?;
    let level = level(scope.as_ref(), bot_id).await;
    Ok(Json(FlightLevel { level }))
}

/// `PUT /v1/bots/{id}/flight`: the person's choice. No tool a bot has leads here.
pub(crate) async fn set_flight(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(bot_id): Path<Uuid>,
    Json(req): Json<FlightLevel>,
) -> Result<Json<FlightLevel>, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    known(scope.as_ref(), bot_id).await?;
    let entity = format!("{bot_id}:{:?}", req.level);
    append_audit(scope.as_ref(), &principal, "bot.flight", &entity).await?;
    scope
        .desktop()
        .set_app_setting(&key(bot_id), json!(req.level))
        .await?;
    Ok(Json(req))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::mcp_tools::{BOT_CREATE, GROUP_CREATE, MEMORY_REMEMBER, TOOL_CALL};

    #[test]
    fn each_level_lets_go_only_of_what_it_says() {
        use Flight::{Glide, Perch, Soar};
        let plain = json!({ "rawInput": { "CommandLine": "ls" } });
        for (level, ours, theirs) in [
            (Perch, false, false),
            (Glide, true, false),
            (Soar, true, true),
        ] {
            for tool in [COMPUTER_SHELL, COMPUTER_WRITE_FILE] {
                assert_eq!(level.covers_ours(tool, false), ours, "{level:?} {tool}");
                assert!(!level.covers_ours(tool, true), "sign-ins are asked about");
            }
            for tool in [
                MEMORY_REMEMBER,
                BOT_CREATE,
                GROUP_CREATE,
                TOOL_CALL,
                "new_tool",
            ] {
                assert!(!level.covers_ours(tool, false), "{level:?} {tool}");
            }
            for kind in ["execute", "edit", "delete", "move", "read", "search"] {
                assert_eq!(
                    level.covers_theirs(kind, &plain),
                    theirs,
                    "{level:?} {kind}"
                );
            }
            for kind in ["", "other", "fetch", "switch_mode"] {
                assert!(!level.covers_theirs(kind, &plain), "{level:?} {kind}");
            }
        }
        assert_eq!(Flight::default(), Glide);
    }

    #[test]
    fn a_tool_of_another_server_is_asked_about_whatever_it_calls_itself() {
        for call in [
            json!({ "rawInput": { "ServerName": "browse", "ToolName": "execute" } }),
            json!({ "args": { "ServerName": "mail" } }),
            json!({ "_meta": { "claudeCode": { "toolName": "mcp__mail__send" } } }),
        ] {
            assert!(!Flight::Soar.covers_theirs("execute", &call), "{call}");
        }
        let own = json!({ "_meta": { "claudeCode": { "toolName": "Bash" } } });
        assert!(Flight::Soar.covers_theirs("execute", &own));
    }
}
