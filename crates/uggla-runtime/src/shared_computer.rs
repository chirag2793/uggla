//! Whether a bot works on another bot's computer, which its parent conversation lent it.

use serde_json::Value;
use uggla_store::OrgScope;
use uuid::Uuid;

use uggla_agent_types::error::AgentError;

/// Lending this bot's computer to another bot gives it this bot's files and signed-in sites.
pub fn wants_shared_computer(args: &Value) -> bool {
    args.get("share_computer").and_then(Value::as_bool) == Some(true)
}

/// Ends the title of a task session that works on its parent's computer.
pub const SHARED_TITLE_SUFFIX: &str = " [shared computer]";

/// The bot whose computer a task should work on, when its parent lent it: the parent
/// conversation's bot. `None` for a task on its own computer, and for anything else.
pub async fn shared_computer_owner(
    scope: &dyn OrgScope,
    run_id: Uuid,
) -> Result<Option<Uuid>, AgentError> {
    let Some(task) = scope.background_tasks().get(run_id).await? else {
        return Ok(None);
    };
    let Some(session) = scope.sessions().get(task.task_session_id).await? else {
        return Ok(None);
    };
    if !session
        .title
        .as_deref()
        .is_some_and(|t| t.ends_with(SHARED_TITLE_SUFFIX))
    {
        return Ok(None);
    }
    Ok(scope
        .sessions()
        .get(task.parent_session_id)
        .await?
        .map(|p| p.bot_id))
}
