use serde::{Deserialize, Serialize};
use uggla_llm::{ChatMessage, CompletionRequest, Role, ToolDefinition, UsageSummary};
use uggla_store::{MessageRole, OrgScope, RunState};
use uuid::Uuid;

use uggla_agent_types::error::AgentError;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentEvent {
    Delta {
        run_id: Uuid,
        text: String,
    },
    ToolCall {
        run_id: Uuid,
        call_id: String,
        tool: String,
        args_redacted: String,
    },
    ToolResult {
        run_id: Uuid,
        call_id: String,
        tool: String,
        summary_redacted: String,
        tainted: bool,
    },
    RunState {
        run_id: Uuid,
        state: RunState,
        reason: Option<String>,
    },
    LeaseState {
        sandbox_id: Uuid,
        lease_id: Option<Uuid>,
        holder_subject: Option<Uuid>,
        expires_at: Option<String>,
    },
    Usage {
        run_id: Uuid,
        summary: UsageSummary,
    },
    Error {
        run_id: Uuid,
        message: String,
    },
    /// A goal check finished a round (spec 018).
    Verification {
        run_id: Uuid,
        round: u32,
        max_attempts: u32,
        /// `pass`, `rework`, `giveup` or `unverified`.
        decision: String,
        score: Option<String>,
        feedback: Option<String>,
    },
}

fn map_role(role: MessageRole) -> Role {
    match role {
        MessageRole::User => Role::User,
        MessageRole::Assistant => Role::Assistant,
        MessageRole::Tool => Role::Tool,
        MessageRole::System => Role::System,
    }
}

pub async fn build_completion_request(
    scope: &dyn OrgScope,
    session_id: Uuid,
    model: String,
    system: Option<String>,
    tools: Vec<ToolDefinition>,
    extra_messages: &[ChatMessage],
) -> Result<CompletionRequest, AgentError> {
    build_steered_request(
        scope,
        session_id,
        None,
        model,
        system,
        tools,
        extra_messages,
    )
    .await
}

/// Marks a message the user sent while the bot was already working on an earlier one.
pub const STEER_MARKER: &str = "[New message from the user, sent while you were working. \
                                Take it into account now, and change course if it matters.]";

/// Like [`build_completion_request`], but a user message created after `steer_after` is not
/// placed with the older history. It goes after the run's own steps, marked as new, so the bot
/// reads it as something said while it was working and can change course without starting over.
pub async fn build_steered_request(
    scope: &dyn OrgScope,
    session_id: Uuid,
    steer_after: Option<chrono::DateTime<chrono::Utc>>,
    model: String,
    system: Option<String>,
    tools: Vec<ToolDefinition>,
    extra_messages: &[ChatMessage],
) -> Result<CompletionRequest, AgentError> {
    let mut history = SessionHistory::default();
    history.read_new(scope, session_id, steer_after).await?;
    Ok(history.request(model, system, tools, extra_messages))
}

/// A conversation as a run has read it. Each step asks for what is new, so a long conversation is
/// read and decrypted once and not once per step.
#[derive(Default)]
pub struct SessionHistory {
    /// The bot's notes and the rolling summary, read again each time: both change during a run.
    preamble: Vec<ChatMessage>,
    /// Messages up to this one are in the summary and not in `messages`.
    covered: u64,
    /// The last message read.
    read_to: u64,
    messages: Vec<ChatMessage>,
    steering: Vec<ChatMessage>,
}

impl SessionHistory {
    /// Reads what was written since the last call.
    pub async fn read_new(
        &mut self,
        scope: &dyn OrgScope,
        session_id: Uuid,
        steer_after: Option<chrono::DateTime<chrono::Utc>>,
    ) -> Result<(), AgentError> {
        // Spec 017: the rolling summary stands in for the messages it covers, and the bot's notes
        // for this conversation come first.
        let (covered, preamble) =
            crate::session_memory::context_preamble(scope, session_id).await?;
        if covered != self.covered {
            // Another summary covers other messages.
            *self = Self {
                covered,
                read_to: covered,
                ..Self::default()
            };
        }
        self.preamble = preamble;
        loop {
            let page = scope
                .messages()
                .list_paginated(session_id, self.read_to, 200)
                .await?;
            if page.is_empty() {
                return Ok(());
            }
            for m in page {
                self.read_to = m.seq;
                // Interim tool output is stored without the id of the call it answers, and a
                // `tool` message with no call to answer is rejected by the provider (HTTP 422).
                // Within a run the tool exchange is rebuilt, with ids, from the run's recorded
                // steps; across runs the assistant's reply is what carries the result forward.
                if m.role == MessageRole::Tool {
                    continue;
                }
                let plain = scope.unseal_interim(&m.content_enc)?;
                let text = String::from_utf8_lossy(&plain).to_string();
                let steers =
                    m.role == MessageRole::User && steer_after.is_some_and(|t| m.created_at > t);
                let (into, content) = if steers {
                    (&mut self.steering, format!("{STEER_MARKER}\n{text}"))
                } else {
                    (&mut self.messages, text)
                };
                into.push(ChatMessage {
                    role: map_role(m.role),
                    content,
                    tool_call_id: None,
                    tool_calls: Vec::new(),
                    images: Vec::new(),
                });
            }
        }
    }

    /// The conversation, then `extra_messages` (the run's own steps), then what the user sent
    /// meanwhile.
    #[must_use]
    pub fn request(
        &self,
        model: String,
        system: Option<String>,
        tools: Vec<ToolDefinition>,
        extra_messages: &[ChatMessage],
    ) -> CompletionRequest {
        let messages = [
            self.preamble.as_slice(),
            &self.messages,
            extra_messages,
            &self.steering,
        ]
        .concat();
        CompletionRequest {
            model,
            system,
            messages,
            tools,
            max_tokens: Some(2048),
            temperature: Some(0.0),
            enable_vision: false,
        }
    }
}

/// How many of the most recent screenshots go to the model; older ones are replaced by a note.
pub const KEEP_RECENT_IMAGES: usize = 2;
const OLDER_IMAGE_NOTE: &str = "[an older screenshot was here; take a new one to look again]";

/// Keeps only the pictures on the last `keep` messages that carry any. A screenshot from a few
/// steps back shows a screen that has since changed, and each one costs about 1,300 tokens.
pub fn drop_old_images(messages: &mut [ChatMessage], keep: usize) {
    let with_images: Vec<usize> = messages
        .iter()
        .enumerate()
        .filter(|(_, m)| !m.images.is_empty())
        .map(|(i, _)| i)
        .collect();
    let cut = with_images.len().saturating_sub(keep);
    for &i in &with_images[..cut] {
        uggla_llm::strip_images(&mut messages[i..=i], OLDER_IMAGE_NOTE);
    }
}

/// How many of the most recent tool outputs are sent to the model in full.
pub const KEEP_RECENT_TOOL_OUTPUTS: usize = 3;
/// Older tool outputs are cut to this many characters.
pub const OLD_TOOL_OUTPUT_CHARS: usize = 600;
const SHORTENED_MARKER: &str = "[older tool output shortened";

/// Shortens tool outputs older than the last `keep_recent`, because every step re-sends the
/// whole history and a page snapshot from five steps ago is rarely needed again: the model can
/// look again. Messages that are not tool outputs are never touched.
pub fn compact_old_tool_outputs(
    messages: &mut [ChatMessage],
    keep_recent: usize,
    max_chars: usize,
) {
    let tool_positions: Vec<usize> = messages
        .iter()
        .enumerate()
        .filter(|(_, m)| m.role == Role::Tool)
        .map(|(i, _)| i)
        .collect();
    let old = tool_positions.len().saturating_sub(keep_recent);
    for &i in &tool_positions[..old] {
        let total = messages[i].content.chars().count();
        if total <= max_chars || messages[i].content.contains(SHORTENED_MARKER) {
            continue;
        }
        let cut: String = messages[i].content.chars().take(max_chars).collect();
        messages[i].content = format!(
            "{cut}\n{SHORTENED_MARKER}: {max_chars} of {total} characters kept; repeat the call if you need it again]",
        );
    }
}

#[cfg(test)]
mod compaction_tests {
    use super::*;

    fn tool(id: &str, body: String) -> ChatMessage {
        ChatMessage {
            role: Role::Tool,
            content: body,
            tool_call_id: Some(id.into()),
            tool_calls: Vec::new(),
            images: Vec::new(),
        }
    }

    fn user(text: &str) -> ChatMessage {
        ChatMessage {
            role: Role::User,
            content: text.into(),
            tool_call_id: None,
            tool_calls: Vec::new(),
            images: Vec::new(),
        }
    }

    #[test]
    fn only_the_older_tool_outputs_are_shortened() {
        let mut msgs = vec![user(&"u".repeat(5000))];
        for i in 0..6 {
            msgs.push(tool(&format!("c{i}"), format!("{i}").repeat(5000)));
        }
        compact_old_tool_outputs(&mut msgs, 3, 600);
        // The three oldest are cut, the three newest are whole, the user message is untouched.
        for m in &msgs[1..4] {
            assert!(m.content.chars().count() < 800, "{}", m.content.len());
            assert!(m.content.contains("older tool output shortened"));
        }
        for m in &msgs[4..] {
            assert_eq!(m.content.chars().count(), 5000);
        }
        assert_eq!(msgs[0].content.chars().count(), 5000);
    }

    #[test]
    fn short_outputs_and_ids_are_left_alone_and_it_is_safe_to_repeat() {
        let mut msgs = vec![
            tool("a", "ok".into()),
            tool("b", "x".repeat(5000)),
            tool("c", "y".into()),
        ];
        compact_old_tool_outputs(&mut msgs, 1, 600);
        assert_eq!(msgs[0].content, "ok");
        assert_eq!(msgs[0].tool_call_id.as_deref(), Some("a"));
        let once = msgs[1].content.clone();
        compact_old_tool_outputs(&mut msgs, 1, 600);
        assert_eq!(msgs[1].content, once, "running it again changes nothing");
    }

    #[test]
    fn cutting_never_splits_a_multibyte_character() {
        let mut msgs = vec![tool("a", "日本語".repeat(1000)), tool("b", "z".into())];
        compact_old_tool_outputs(&mut msgs, 1, 601);
        assert!(msgs[0].content.starts_with("日"));
    }
}
