//! `list_vault_handles`: which saved logins this bot may use.
//!
//! The bot gets the handle, the kind and the origin the secret is allowed on, and nothing else.
//! The record type behind this has no value field, and the output is built field by field from
//! those three, so a value, ciphertext or key cannot reach the model through here. Only secrets
//! with an active grant for the bot are listed. The bot and organisation are fixed when the run
//! starts; the tool takes no arguments, so the model cannot ask about anyone else.
//!
//! The name is chosen with the approval policy in mind: a name containing `secret`, `password`
//! or `credential` would be classed as using a secret or changing a credential. This tool only
//! reads, so [`tool_risk`] says so explicitly rather than leaving it to name matching.

use std::sync::Arc;

use async_trait::async_trait;
use serde_json::json;
use uggla_approvals::policy::RiskClass;
use uggla_core::OrgId;
use uggla_llm::{ToolCall, ToolDefinition};
use uuid::Uuid;

use crate::agent_loop::{ToolExecutor, ToolOutput};
use crate::error::AgentError;

pub(crate) const LIST_VAULT_HANDLES_TOOL: &str = "list_vault_handles";

/// Explicit risk class, so the tool never depends on the name-based fallback.
pub(crate) fn tool_risk(name: &str) -> Option<RiskClass> {
    (name == LIST_VAULT_HANDLES_TOOL).then_some(RiskClass::Read)
}

/// What a bot is told about saved logins. Added only to runs that have the sandbox browser,
/// the same runs that get [`LIST_VAULT_HANDLES_TOOL`] and `browser_type` with `secret_handle`.
pub(crate) const VAULT_NOTE: &str = "\
Saved logins:
- To sign in to a site, call list_vault_handles to see the logins you may use, then pass the handle as `secret_handle` to browser_type while the page is on the origin that login allows. You never see the secret itself.
- If there is no suitable handle, ask the person to add one on the Vault page and grant this bot access. The Vault page is shown when Settings > Interface > Advanced tools is on.
- Never ask the person to paste a password or token into the chat.
- Saved logins are not used in the local browser: if you are working in the person's own browser window, ask them to sign in there themselves.
- Saved logins cannot be used in terminal commands. Do not say or suggest that they can.";

/// Adds [`VAULT_NOTE`] to the prompt when the run can use saved logins.
pub(crate) fn with_vault_note(prompt: String, has_vault: bool) -> String {
    if has_vault {
        format!("{prompt}\n\n{VAULT_NOTE}")
    } else {
        prompt
    }
}

pub(crate) struct VaultHandlesTools {
    pub inner: Arc<dyn ToolExecutor>,
    pub store: Arc<dyn uggla_store::Store>,
    pub org_id: OrgId,
    /// The bot whose grants `browser_type` checks when it fills a secret.
    pub bot_id: Uuid,
}

#[async_trait]
impl ToolExecutor for VaultHandlesTools {
    fn definitions(&self) -> Vec<ToolDefinition> {
        let mut defs = self.inner.definitions();
        defs.push(ToolDefinition {
            name: LIST_VAULT_HANDLES_TOOL.into(),
            description: "List the saved logins you may use: for each, its handle, kind and the \
                          origin it is allowed on. Pass a handle as `secret_handle` to \
                          browser_type while the page is on that origin. You never see the \
                          secret itself."
                .into(),
            input_schema: json!({"type": "object", "properties": {}}),
        });
        defs
    }

    fn is_idempotent(&self, tool_name: &str) -> bool {
        tool_name == LIST_VAULT_HANDLES_TOOL || self.inner.is_idempotent(tool_name)
    }

    async fn execute(
        &self,
        call: &ToolCall,
        idempotency_key: &str,
    ) -> Result<ToolOutput, AgentError> {
        if call.name != LIST_VAULT_HANDLES_TOOL {
            return self.inner.execute(call, idempotency_key).await;
        }
        let scope = self.store.scope(self.org_id).await?;
        let granted = scope.secrets().list_granted_to_bot(self.bot_id).await?;
        let handles: Vec<_> = granted
            .iter()
            .map(|s| {
                json!({
                    "handle": s.handle,
                    "kind": s.kind,
                    "origin_pattern": s.origin_pattern,
                })
            })
            .collect();
        let summary = if handles.is_empty() {
            "No saved logins are shared with you. If you need one, ask the person to add it on \
             the Vault page and grant you access."
                .to_string()
        } else {
            serde_json::to_string(&handles).unwrap_or_default()
        };
        Ok(ToolOutput {
            summary,
            raw_json: json!({ "handles": handles }),
            idempotent: true,
            tainted: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use tempfile::TempDir;
    use uggla_approvals::policy::{InitiatorKind, PolicyEffect, PolicyInput, evaluate};
    use uggla_core::SubjectId;
    use uggla_store::{
        BotRecord, BotState, DekEnvelopeRecord, NewSecretRecord, OrgScope, SecretGrantRecord,
        Store, audit,
    };
    use uggla_store_sqlite::{SqliteKeySource, SqliteStore, SqliteStoreConfig};
    use zeroize::Zeroizing;

    /// A distinctive ciphertext, so a leak is easy to see in the output.
    const CIPHERTEXT: [u8; 6] = [0xDE, 0xAD, 0xBE, 0xEF, 0xCA, 0xFE];

    struct NoTools;

    #[async_trait]
    impl ToolExecutor for NoTools {
        fn definitions(&self) -> Vec<ToolDefinition> {
            Vec::new()
        }
        fn is_idempotent(&self, _: &str) -> bool {
            false
        }
        async fn execute(&self, call: &ToolCall, _: &str) -> Result<ToolOutput, AgentError> {
            Ok(ToolOutput {
                summary: format!("inner:{}", call.name),
                raw_json: json!({}),
                idempotent: false,
                tainted: false,
            })
        }
    }

    struct Fixture {
        _dir: TempDir,
        store: Arc<SqliteStore>,
        org: OrgId,
        key_id: Uuid,
    }

    async fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let store = SqliteStore::open(SqliteStoreConfig {
            db_path: dir.path().join("vault-handles.db"),
            key_source: SqliteKeySource::RawKey(Zeroizing::new([0x37u8; 32])),
            audit_kek: Some([0x47u8; 32]),
            max_connections: 4,
        })
        .await
        .unwrap();
        store.migrate().await.unwrap();
        let scope = store.local_scope().await.unwrap();
        let org = scope.org_id();
        let key_id = Uuid::new_v4();
        scope
            .dek_envelopes()
            .upsert(DekEnvelopeRecord {
                key_id,
                org_id: org,
                scope: "subject".into(),
                subject_id: Some(SubjectId::new()),
                wrapped_dek: vec![1, 2, 3],
                kek_ref: "local://test".into(),
                state: "active".into(),
                created_at: audit::normalize_timestamp(Utc::now()),
                shredded_at: None,
            })
            .await
            .unwrap();
        Fixture {
            _dir: dir,
            store: Arc::new(store),
            org,
            key_id,
        }
    }

    impl Fixture {
        async fn scope(&self) -> Box<dyn OrgScope> {
            self.store.scope(self.org).await.unwrap()
        }

        async fn bot(&self, name: &str) -> Uuid {
            let now = audit::normalize_timestamp(Utc::now());
            let id = Uuid::new_v4();
            self.scope()
                .await
                .bots()
                .upsert(BotRecord {
                    id,
                    org_id: self.org,
                    name: name.into(),
                    owner_subject: SubjectId::new(),
                    config: json!({}),
                    state: BotState::Active,
                    created_at: now,
                    updated_at: now,
                })
                .await
                .unwrap();
            id
        }

        async fn secret(&self, handle: &str, origin: &str) -> Uuid {
            let id = Uuid::new_v4();
            self.scope()
                .await
                .secrets()
                .put_sealed(NewSecretRecord {
                    id,
                    org_id: self.org,
                    handle: handle.into(),
                    kind: "password".into(),
                    value_enc: CIPHERTEXT.to_vec(),
                    key_id: self.key_id,
                    origin_pattern: origin.into(),
                    created_at: audit::normalize_timestamp(Utc::now()),
                })
                .await
                .unwrap();
            id
        }

        async fn grant(&self, secret_id: Uuid, bot_id: Uuid) -> Uuid {
            let id = Uuid::new_v4();
            self.scope()
                .await
                .secret_grants()
                .grant(SecretGrantRecord {
                    any_field: false,
                    id,
                    org_id: self.org,
                    secret_id,
                    bot_id,
                    granted_by: SubjectId::new(),
                    revoked_at: None,
                    created_at: audit::normalize_timestamp(Utc::now()),
                })
                .await
                .unwrap();
            id
        }

        fn tools(&self, org: OrgId, bot_id: Uuid) -> VaultHandlesTools {
            VaultHandlesTools {
                inner: Arc::new(NoTools),
                store: self.store.clone(),
                org_id: org,
                bot_id,
            }
        }
    }

    fn call(name: &str) -> ToolCall {
        ToolCall {
            id: "c".into(),
            name: name.into(),
            arguments_json: "{}".into(),
        }
    }

    async fn list(tools: &VaultHandlesTools) -> ToolOutput {
        tools
            .execute(&call(LIST_VAULT_HANDLES_TOOL), "k")
            .await
            .unwrap()
    }

    fn names(out: &ToolOutput) -> Vec<String> {
        out.raw_json["handles"]
            .as_array()
            .unwrap()
            .iter()
            .map(|h| h["handle"].as_str().unwrap().to_string())
            .collect()
    }

    #[tokio::test]
    async fn a_granted_secret_is_listed_with_handle_kind_and_origin_only() {
        let f = fixture().await;
        let bot = f.bot("a").await;
        let secret = f.secret("github", "https://github.com").await;
        f.grant(secret, bot).await;
        let out = list(&f.tools(f.org, bot)).await;
        assert_eq!(
            out.raw_json,
            json!({"handles": [{
                "handle": "github", "kind": "password", "origin_pattern": "https://github.com"
            }]})
        );
        assert!(out.idempotent && !out.tainted);
    }

    #[tokio::test]
    async fn a_secret_that_is_not_granted_is_not_listed() {
        let f = fixture().await;
        let bot = f.bot("a").await;
        f.secret("github", "https://github.com").await;
        let out = list(&f.tools(f.org, bot)).await;
        assert!(names(&out).is_empty());
        assert!(out.summary.contains("Vault page"));
    }

    #[tokio::test]
    async fn a_revoked_grant_is_not_listed() {
        let f = fixture().await;
        let bot = f.bot("a").await;
        let kept = f.secret("kept", "https://kept.example").await;
        let gone = f.secret("gone", "https://gone.example").await;
        f.grant(kept, bot).await;
        let grant = f.grant(gone, bot).await;
        let now = audit::normalize_timestamp(Utc::now());
        assert!(
            f.scope()
                .await
                .secret_grants()
                .revoke(grant, now)
                .await
                .unwrap()
        );
        assert_eq!(names(&list(&f.tools(f.org, bot)).await), ["kept"]);
    }

    #[tokio::test]
    async fn a_deleted_secret_is_not_listed() {
        let f = fixture().await;
        let bot = f.bot("a").await;
        let kept = f.secret("kept", "https://kept.example").await;
        let doomed = f.secret("doomed", "https://doomed.example").await;
        f.grant(kept, bot).await;
        // The store refuses to delete a secret that still has a grant, so the grant is revoked
        // and the secret deleted only if it never had one. Either way it must not be listed.
        assert!(f.scope().await.secrets().delete(doomed).await.unwrap());
        assert_eq!(names(&list(&f.tools(f.org, bot)).await), ["kept"]);
    }

    #[tokio::test]
    async fn another_bots_grant_is_not_this_bots() {
        let f = fixture().await;
        let mine = f.bot("mine").await;
        let theirs = f.bot("theirs").await;
        let secret = f.secret("theirs-only", "https://x.example").await;
        f.grant(secret, theirs).await;
        assert!(names(&list(&f.tools(f.org, mine)).await).is_empty());
        assert_eq!(names(&list(&f.tools(f.org, theirs)).await), ["theirs-only"]);
    }

    #[tokio::test]
    async fn another_organisation_sees_nothing() {
        let f = fixture().await;
        let bot = f.bot("a").await;
        let secret = f.secret("github", "https://github.com").await;
        f.grant(secret, bot).await;
        // Same bot id, different organisation: either nothing is listed or the call fails; it
        // must never list this organisation's handle.
        let other = f.tools(OrgId::new(), bot);
        if let Ok(out) = other.execute(&call(LIST_VAULT_HANDLES_TOOL), "k").await {
            assert!(names(&out).is_empty());
        }
    }

    #[tokio::test]
    async fn no_value_ciphertext_or_key_is_in_the_output() {
        let f = fixture().await;
        let bot = f.bot("a").await;
        let secret = f.secret("github", "https://github.com").await;
        f.grant(secret, bot).await;
        let out = list(&f.tools(f.org, bot)).await;
        let everything = format!("{} {}", out.summary, out.raw_json).to_lowercase();
        for banned in ["value", "enc", "cipher", "key", "dek", "222", "173"] {
            assert!(
                !everything.contains(banned),
                "leaked `{banned}`: {everything}"
            );
        }
        let fields: Vec<_> = out.raw_json["handles"][0]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        assert_eq!(fields, ["handle", "kind", "origin_pattern"]);
    }

    #[tokio::test]
    async fn other_tools_pass_through_and_the_tool_is_advertised_without_arguments() {
        let f = fixture().await;
        let tools = f.tools(f.org, f.bot("a").await);
        let def = tools
            .definitions()
            .into_iter()
            .find(|d| d.name == LIST_VAULT_HANDLES_TOOL)
            .unwrap();
        assert_eq!(def.input_schema["properties"], json!({}));
        assert!(tools.is_idempotent(LIST_VAULT_HANDLES_TOOL));
        assert!(!tools.is_idempotent("other"));
        let out = tools.execute(&call("other"), "k").await.unwrap();
        assert_eq!(out.summary, "inner:other");
    }

    #[tokio::test]
    async fn arguments_cannot_name_another_bot_or_org() {
        let f = fixture().await;
        let mine = f.bot("mine").await;
        let theirs = f.bot("theirs").await;
        let secret = f.secret("theirs-only", "https://x.example").await;
        f.grant(secret, theirs).await;
        let sneaky = ToolCall {
            id: "c".into(),
            name: LIST_VAULT_HANDLES_TOOL.into(),
            arguments_json: json!({"bot_id": theirs, "org_id": f.org}).to_string(),
        };
        let out = f.tools(f.org, mine).execute(&sneaky, "k").await.unwrap();
        assert!(names(&out).is_empty());
    }

    #[test]
    fn the_note_is_added_only_where_saved_logins_can_be_used() {
        let with = with_vault_note("Base.".into(), true);
        assert!(with.starts_with("Base."));
        assert!(with.ends_with(VAULT_NOTE));
        assert_eq!(with_vault_note("Base.".into(), false), "Base.");
    }

    #[test]
    fn the_note_says_what_a_bot_needs_and_no_more() {
        for needed in [
            LIST_VAULT_HANDLES_TOOL,
            "secret_handle",
            "browser_type",
            "Vault page",
            "Settings > Interface > Advanced tools",
            "Never ask the person to paste a password or token",
            "not used in the local browser",
            "cannot be used in terminal commands",
        ] {
            assert!(VAULT_NOTE.contains(needed), "missing `{needed}`");
        }
        assert!(VAULT_NOTE.len() < 1200, "the note should stay short");
    }

    #[test]
    fn the_note_never_promises_use_in_the_local_browser_or_terminal() {
        let lower = VAULT_NOTE.to_lowercase();
        assert!(!lower.contains("can be used in the local browser"));
        assert!(!lower.contains("can be used in terminal commands"));
    }

    #[test]
    fn the_tool_is_a_read_and_asks_for_no_approval() {
        assert_eq!(tool_risk(LIST_VAULT_HANDLES_TOOL), Some(RiskClass::Read));
        assert_eq!(tool_risk("browser_type"), None);
        for tainted in [false, true] {
            let decision = evaluate(
                &[],
                &PolicyInput {
                    org_id: OrgId::new(),
                    bot_id: Uuid::new_v4(),
                    tool_name: LIST_VAULT_HANDLES_TOOL.into(),
                    risk_class: tool_risk(LIST_VAULT_HANDLES_TOOL),
                    origin: None,
                    tainted,
                    initiator: InitiatorKind::Bot,
                    now: Utc::now(),
                },
            );
            assert_eq!(decision.effect, PolicyEffect::Allow, "tainted={tainted}");
        }
    }
}
