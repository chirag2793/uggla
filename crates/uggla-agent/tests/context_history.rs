//! The transcript sent to the model must be valid for OpenAI-style providers (OpenAI, DeepSeek,
//! compatible servers), which reject a `tool` message that does not answer a tool call.

use uggla_agent::{SessionHistory, build_completion_request};
use uggla_core::{OrgResidency, SubjectId};
use uggla_llm::Role;
use uggla_store::{
    BotRecord, BotState, MessageRole, SessionNoteKind, SessionNoteRecord, SessionRecord, Store,
};
use uggla_store_sqlite::{SqliteKeySource, SqliteStore, SqliteStoreConfig};
use uuid::Uuid;
use zeroize::Zeroizing;

#[tokio::test]
async fn stored_tool_output_without_a_call_id_is_not_replayed_as_a_tool_message() {
    let dir = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(SqliteStoreConfig {
        db_path: dir.path().join("ctx.db"),
        key_source: SqliteKeySource::RawKey(Zeroizing::new([0x41u8; 32])),
        audit_kek: Some([0x42u8; 32]),
        max_connections: 2,
    })
    .await
    .unwrap();
    store.migrate().await.unwrap();
    let org = uggla_core::LOCAL_ORG_ID;
    store.ensure_org(org, OrgResidency::Other).await.unwrap();
    let scope = store.scope(org).await.unwrap();
    let now = chrono::Utc::now();
    let sub = SubjectId::new();
    let bot_id = Uuid::new_v4();
    scope
        .bots()
        .upsert(BotRecord {
            id: bot_id,
            org_id: org,
            name: "b".into(),
            owner_subject: sub,
            config: serde_json::json!({}),
            state: BotState::Active,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    let session = Uuid::new_v4();
    scope
        .sessions()
        .create(SessionRecord {
            id: session,
            org_id: org,
            bot_id,
            subject_id: sub,
            title: None,
            created_at: now,
        })
        .await
        .unwrap();

    for (role, text) in [
        (MessageRole::User, "list the files"),
        (MessageRole::Tool, "exit code 0 /workspace"),
        (MessageRole::Tool, "exit code 0 total 12"),
        (MessageRole::Assistant, "There are two files."),
        (MessageRole::User, "and now?"),
    ] {
        scope
            .messages()
            .append(
                session,
                sub,
                role,
                scope.seal_interim(text.as_bytes()).unwrap(),
                "org_interim_kek_v1",
                matches!(role, MessageRole::Tool),
            )
            .await
            .unwrap();
    }

    let req = build_completion_request(scope.as_ref(), session, "m".into(), None, vec![], &[])
        .await
        .unwrap();
    let roles: Vec<Role> = req.messages.iter().map(|m| m.role).collect();
    assert_eq!(roles, [Role::User, Role::Assistant, Role::User]);
    assert!(req.messages.iter().all(|m| m.role != Role::Tool));

    // A run reads on from where it was, and starts over when a summary replaces messages.
    let mut history = SessionHistory::default();
    let texts = |h: &SessionHistory| -> Vec<String> {
        let req = h.request("m".into(), None, vec![], &[]);
        req.messages.into_iter().map(|m| m.content).collect()
    };
    history
        .read_new(scope.as_ref(), session, None)
        .await
        .unwrap();
    assert_eq!(texts(&history).len(), 3);
    let last = scope
        .messages()
        .append(
            session,
            sub,
            MessageRole::User,
            scope.seal_interim(b"also this").unwrap(),
            "org_interim_kek_v1",
            false,
        )
        .await
        .unwrap();
    history
        .read_new(scope.as_ref(), session, None)
        .await
        .unwrap();
    assert_eq!(
        texts(&history),
        [
            "list the files",
            "There are two files.",
            "and now?",
            "also this"
        ]
    );
    scope
        .session_notes()
        .upsert(SessionNoteRecord {
            org_id: org,
            session_id: session,
            kind: SessionNoteKind::Summary,
            body_enc: scope.seal_interim(b"they looked at files").unwrap(),
            covers_seq: last.seq - 1,
            tainted: false,
            updated_at: now,
        })
        .await
        .unwrap();
    history
        .read_new(scope.as_ref(), session, None)
        .await
        .unwrap();
    let after = texts(&history);
    assert_eq!(after.len(), 2, "{after:?}");
    assert!(after[0].contains("they looked at files"));
    assert_eq!(after[1], "also this");
}
