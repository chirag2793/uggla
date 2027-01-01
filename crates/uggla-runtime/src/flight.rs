//! How much a bot may do before it asks: the person's choice, kept per bot, whatever answers for
//! it, a model or a coding agent.
//!
//! It covers commands and file changes only. What reaches further (memories, bots, connector writes,
//! sending, paying, sign-ins, another MCP server's tools) is asked about at every level.

use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::json;
use uggla_core::ActorId;
use uggla_store::{NewAudit, OrgScope, StoreError};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Flight {
    /// Asks before every command and change.
    Perch,
    /// Works in the bot's own computer without asking.
    #[default]
    Glide,
    /// Also works on the person's computer without asking: a model in the folders they shared, a
    /// coding agent anywhere.
    Soar,
}

fn key(bot_id: Uuid) -> String {
    format!("flight:{bot_id}")
}

/// The bot's level now. Read for each request, so a change counts in the middle of a reply.
/// A choice that cannot be read or understood means asking.
pub async fn level(scope: &dyn OrgScope, bot_id: Uuid) -> Flight {
    match scope.desktop().get_app_setting(&key(bot_id)).await {
        Ok(None) => Flight::default(),
        Ok(Some(kept)) => serde_json::from_value(kept.value).unwrap_or(Flight::Perch),
        Err(err) => {
            tracing::warn!(%bot_id, %err, "could not read how much the bot may do; it asks");
            Flight::Perch
        }
    }
}

/// Keep the person's choice. No tool a bot has leads here.
pub async fn set_level(
    scope: &dyn OrgScope,
    bot_id: Uuid,
    level: Flight,
) -> Result<(), StoreError> {
    scope
        .desktop()
        .set_app_setting(&key(bot_id), json!(level))
        .await
        .map(drop)
}

/// Note in the audit log that something went ahead without a question.
pub async fn record(scope: &dyn OrgScope, bot_id: Uuid, run_id: Uuid, tool: &str) -> bool {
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
