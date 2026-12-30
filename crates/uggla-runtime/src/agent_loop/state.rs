//! What the stages of the agent loop share.

use chrono::{DateTime, Utc};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use uggla_llm::{ChatMessage, LlmProvider, PriceTable, Role, ToolCall};
use uggla_store::{OrgScope, RunRecord, RunState};

use super::{GovernanceContext, RunConfig, ToolExecutor};
use crate::context::AgentEvent;

/// What a run is given. Nothing here changes while it runs.
#[derive(Clone, Copy)]
pub(super) struct RunCtx<'a> {
    pub scope: &'a dyn OrgScope,
    pub provider: &'a dyn LlmProvider,
    pub tools: &'a dyn ToolExecutor,
    pub run: &'a RunRecord,
    pub cfg: &'a RunConfig,
    pub price_table: &'a PriceTable,
    pub events: &'a Option<mpsc::UnboundedSender<AgentEvent>>,
    pub cancel: &'a CancellationToken,
    pub gov: &'a GovernanceContext,
    /// Messages the user sends after this moment are read as steering, not as history. A run's own
    /// `created_at` cannot say that: a task's instructions are written after its run is created.
    pub steer_after: DateTime<Utc>,
}

/// Everything that changes from one step to the next.
pub(super) struct LoopState {
    /// Goes from false to true, never back.
    pub run_tainted: bool,
    /// Set once a private value goes back into a tool call, or a saved secret into a page. From
    /// then on no screenshot is sent: the value may be on it.
    pub private_values_shown: bool,
    /// The conversation as read so far.
    pub history: crate::context::SessionHistory,
    pub replay_msgs: Vec<ChatMessage>,
    pub pending_calls: Vec<ToolCall>,
    pub next_step_no: u32,
    /// The next step was started before the run was interrupted: its intent is already stored,
    /// and its result is not.
    pub step_is_open: bool,
    /// The last step this run may take. A goal check that sends work back raises it.
    pub step_cap: u32,
    /// Goal checks already made by this run (spec 018).
    pub gate_history: crate::loops::gate::History,
    /// How many attempts in a row to summarise older steps have failed.
    pub compaction_failures: u32,
    /// Another model wrote the last reply, because the usual one could not.
    pub stood_in: bool,
}

impl LoopState {
    pub fn new(run: &RunRecord, cfg: &RunConfig) -> Self {
        Self {
            run_tainted: run.tainted,
            private_values_shown: false,
            history: crate::context::SessionHistory::default(),
            replay_msgs: Vec::new(),
            pending_calls: Vec::new(),
            next_step_no: 1,
            step_is_open: false,
            step_cap: cfg.max_steps.max(1),
            gate_history: crate::loops::gate::History::default(),
            compaction_failures: 0,
            stood_in: false,
        }
    }

    /// Moves on to the next step. Returns this one's number, and whether its intent is already
    /// stored.
    pub fn take_step(&mut self) -> (u32, bool) {
        let step_no = self.next_step_no;
        self.next_step_no += 1;
        (step_no, std::mem::take(&mut self.step_is_open))
    }

    /// Answers the calls still waiting without running them. Every call needs an answer before the
    /// model is asked again, or the provider refuses the request.
    pub fn skip_pending(&mut self) {
        for call in std::mem::take(&mut self.pending_calls) {
            self.replay_msgs.push(ChatMessage {
                role: Role::Tool,
                content: "Not run: this request is out of steps.".into(),
                tool_call_id: Some(call.id),
                tool_calls: Vec::new(),
                images: Vec::new(),
            });
        }
    }

    /// Takes a stored call off the pending ones. A call is stored with its private values in,
    /// so one that differs from what the model wrote has shown some.
    pub fn call_answered(&mut self, stored: &ToolCall) {
        self.private_values_shown |= fills_a_secret(stored);
        self.private_values_shown |= self
            .pending_calls
            .iter()
            .any(|c| c.id == stored.id && c.arguments_json != stored.arguments_json);
        self.pending_calls.retain(|c| c.id != stored.id);
    }
}

/// Whether this call types a saved secret into a page.
pub(super) fn fills_a_secret(call: &ToolCall) -> bool {
    serde_json::from_str::<serde_json::Value>(&call.arguments_json)
        .ok()
        .and_then(|a| Some(!a.get("secret_handle")?.as_str()?.is_empty()))
        .unwrap_or(false)
}

/// What the loop does after a stage.
pub(super) enum Flow {
    Continue,
    Finish(RunState),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typing_a_saved_secret_counts_as_showing_a_private_value() {
        let call = |args: &str| ToolCall {
            id: "c1".into(),
            name: "browser_type".into(),
            arguments_json: args.into(),
        };
        assert!(fills_a_secret(&call(r#"{"secret_handle":"vault:github"}"#)));
        for other in [
            r#"{"secret_handle":""}"#,
            r#"{"text":"secret_handle"}"#,
            "not json",
        ] {
            assert!(!fills_a_secret(&call(other)), "{other}");
        }
    }
}
