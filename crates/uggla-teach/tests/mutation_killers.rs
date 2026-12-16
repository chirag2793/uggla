//! Tests written to kill mutants that the nightly mutation run (cargo-mutants on `uggla-teach`)
//! reported as missed: what counts as a secret field, which steps are rejected, how long a
//! recording is kept, what rejecting a proposal reports, and what makes a replay step match.

use std::sync::Arc;

use chrono::Duration;
use tempfile::tempdir;
use uggla_core::{OrgId, OrgResidency, SubjectId};
use uggla_store::{BotRecord, BotState, OrgScope, ProposalState, Store, audit};
use uggla_store_sqlite::{SqliteKeySource, SqliteStore, SqliteStoreConfig};
use uggla_teach::error::TeachError;
use uggla_teach::proposal::ProposalService;
use uggla_teach::recorder::{
    AccessibilityRef, RawTakeControlEvent, RecordedActionKind, SanitizedTeachStep, TeachRecorder,
};
use uggla_teach::replay::{PageSnapshot, ReplayEngine, ReplayOutcome, SnapshotNode};
use uggla_vault::{LocalKeySource, LocalKeychainBackend, VaultService};
use uuid::Uuid;
use zeroize::Zeroizing;

struct World {
    _dir: tempfile::TempDir,
    scope: Box<dyn OrgScope>,
    vault: VaultService,
    bot_id: Uuid,
    owner: SubjectId,
}

async fn world() -> World {
    let dir = tempdir().unwrap();
    let store = SqliteStore::open(SqliteStoreConfig {
        db_path: dir.path().join("teach.db"),
        key_source: SqliteKeySource::RawKey(Zeroizing::new([0x51u8; 32])),
        audit_kek: Some([0x52u8; 32]),
        max_connections: 4,
    })
    .await
    .unwrap();
    store.migrate().await.unwrap();
    let org_id = OrgId::new();
    store.ensure_org(org_id, OrgResidency::Eu).await.unwrap();
    let scope = store.scope(org_id).await.unwrap();
    let owner = SubjectId::new();
    let bot_id = Uuid::new_v4();
    let now = audit::normalize_timestamp(chrono::Utc::now());
    scope
        .bots()
        .upsert(BotRecord {
            id: bot_id,
            org_id,
            name: "teach-mutants".into(),
            owner_subject: owner,
            config: serde_json::json!({}),
            state: BotState::Active,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    let backend = Arc::new(
        LocalKeychainBackend::new(LocalKeySource::RawKek(Zeroizing::new([0x53u8; 32]))).unwrap(),
    );
    World {
        _dir: dir,
        scope,
        vault: VaultService::new(backend, "local-kek"),
        bot_id,
        owner,
    }
}

fn ax(role: &str, name: &str, path: &str) -> AccessibilityRef {
    AccessibilityRef {
        role: role.into(),
        name: name.into(),
        ax_path: path.into(),
    }
}

fn typing(target: AccessibilityRef, text: &str, is_secret_field: bool) -> RawTakeControlEvent {
    RawTakeControlEvent {
        kind: RecordedActionKind::TypeText,
        accessibility_ref: Some(target),
        fallback_coords: None,
        typed_text: Some(text.into()),
        is_secret_field,
        snapshot_diff_summary: "typed".into(),
    }
}

async fn record(
    w: &World,
    events: &[RawTakeControlEvent],
) -> Result<uggla_teach::recorder::TaughtProposalDraft, TeachError> {
    TeachRecorder::record_and_propose(
        w.scope.as_ref(),
        &w.vault,
        w.bot_id,
        w.owner,
        "taught-skill",
        events,
        false,
        audit::normalize_timestamp(chrono::Utc::now()),
    )
    .await
}

// ---- which fields count as secret --------------------------------------------------------

#[tokio::test]
async fn a_field_that_looks_like_a_secret_never_keeps_its_typed_text() {
    let w = world().await;
    // Each of these gives away a secret field by one clue alone.
    let secret_looking = [
        ax("textbox", "Password", "/form/field1"),
        ax("textbox", "CONFIRM PASSWORD again", "/form/field2"),
        ax("textbox", "Client Secret", "/form/field3"),
        ax("textbox", "Auth Token", "/form/field4"),
        ax("textbox", "Your API Key", "/form/field5"),
        ax("textbox", "Value", "/form/Password-input"),
    ];
    for target in secret_looking {
        let label = format!("{} {}", target.name, target.ax_path);
        let draft = record(&w, &[typing(target, "hunter2", false)])
            .await
            .unwrap();
        let step = &draft.compiled_steps[0];
        assert!(step.value_redacted, "{label} must be redacted");
        assert_eq!(step.typed_text, None, "{label} must not keep its text");
    }

    // Ordinary fields keep what was typed, and an explicit secret flag still redacts.
    let plain = record(
        &w,
        &[typing(
            ax("textbox", "Email", "/form/email"),
            "a@b.example",
            false,
        )],
    )
    .await
    .unwrap();
    assert!(!plain.compiled_steps[0].value_redacted);
    assert_eq!(
        plain.compiled_steps[0].typed_text.as_deref(),
        Some("a@b.example")
    );

    let flagged = record(
        &w,
        &[typing(
            ax("textbox", "Email", "/form/email"),
            "a@b.example",
            true,
        )],
    )
    .await
    .unwrap();
    assert!(flagged.compiled_steps[0].value_redacted);
    assert_eq!(flagged.compiled_steps[0].typed_text, None);

    // A word that only resembles a clue in the path (not "password") does not redact.
    let path_token = record(
        &w,
        &[typing(ax("textbox", "Value", "/form/token"), "x", false)],
    )
    .await
    .unwrap();
    assert!(!path_token.compiled_steps[0].value_redacted);
}

#[tokio::test]
async fn a_step_needs_a_role_a_name_and_a_path() {
    let w = world().await;
    let good = typing(ax("textbox", "Email", "/form/email"), "x", false);
    assert!(record(&w, std::slice::from_ref(&good)).await.is_ok());

    for bad in [
        ax("", "Email", "/form/email"),
        ax("   ", "Email", "/form/email"),
        ax("textbox", "", "/form/email"),
        ax("textbox", " \t", "/form/email"),
        ax("textbox", "Email", ""),
        ax("textbox", "Email", "  "),
        ax("", "", ""),
    ] {
        let label = format!("{bad:?}");
        let err = record(&w, &[good.clone(), typing(bad, "x", false)])
            .await
            .unwrap_err();
        assert!(
            matches!(err, TeachError::MissingAccessibilityRef),
            "{label}: {err:?}"
        );
    }
    assert!(matches!(
        record(&w, &[]).await.unwrap_err(),
        TeachError::MissingAccessibilityRef
    ));
}

// ---- retention ---------------------------------------------------------------------------

#[tokio::test]
async fn a_recording_is_kept_for_thirty_days() {
    let w = world().await;
    let draft = record(
        &w,
        &[typing(ax("textbox", "Email", "/form/email"), "x", false)],
    )
    .await
    .unwrap();
    let rec = w
        .scope
        .proposals()
        .get_teach_recording(draft.recording_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(rec.expires_at - rec.created_at, Duration::days(30));
    assert_eq!(rec.proposal_id, Some(draft.proposal_id));
}

// ---- rejecting a proposal ----------------------------------------------------------------

#[tokio::test]
async fn rejecting_reports_whether_an_open_proposal_was_rejected() {
    let w = world().await;
    let now = audit::normalize_timestamp(chrono::Utc::now());
    let draft = record(
        &w,
        &[typing(ax("textbox", "Email", "/form/email"), "x", false)],
    )
    .await
    .unwrap();

    // No such proposal.
    assert!(
        !ProposalService::reject_proposal(w.scope.as_ref(), Uuid::new_v4(), w.owner, now)
            .await
            .unwrap()
    );
    // The open one.
    assert!(
        ProposalService::reject_proposal(w.scope.as_ref(), draft.proposal_id, w.owner, now)
            .await
            .unwrap()
    );
    let prop = w
        .scope
        .proposals()
        .get_proposal(draft.proposal_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(prop.state, ProposalState::Rejected);
    // Already decided: nothing changes.
    assert!(
        !ProposalService::reject_proposal(w.scope.as_ref(), draft.proposal_id, w.owner, now)
            .await
            .unwrap()
    );
}

// ---- replay ------------------------------------------------------------------------------

fn step(role: &str, name: &str, path: &str) -> SanitizedTeachStep {
    SanitizedTeachStep {
        kind: RecordedActionKind::Click,
        accessibility_ref: ax(role, name, path),
        value_redacted: false,
        typed_text: None,
        snapshot_diff_summary: String::new(),
    }
}

fn node(role: &str, name: &str, path: &str) -> SnapshotNode {
    SnapshotNode {
        role: role.into(),
        name: name.into(),
        ax_path: path.into(),
    }
}

#[test]
fn a_replay_step_matches_only_when_role_name_and_path_all_match() {
    let steps = vec![step("button", "Save", "/form/save")];
    let snapshot = |nodes| PageSnapshot {
        url: "https://example.test/".into(),
        nodes,
    };

    assert_eq!(
        ReplayEngine::replay(
            &steps,
            &snapshot(vec![node("button", "Save", "/form/save")])
        ),
        ReplayOutcome::Completed { executed_steps: 1 }
    );
    // Any one of the three differing is a changed UI, even when the other two match.
    for changed in [
        node("link", "Save", "/form/save"),
        node("button", "Submit", "/form/save"),
        node("button", "Save", "/form/other"),
    ] {
        let outcome = ReplayEngine::replay(&steps, &snapshot(vec![changed.clone()]));
        match outcome {
            ReplayOutcome::NeedsConfirmation { step_index, reason } => {
                assert_eq!(step_index, 0, "{changed:?}");
                assert!(
                    reason.contains("role=button name=\"Save\" path=/form/save"),
                    "{reason}"
                );
            }
            other => panic!("{changed:?} must need confirmation, got {other:?}"),
        }
    }
    // The matching node can be anywhere in the snapshot; the first unmatched step is reported.
    let two = vec![
        step("button", "Save", "/form/save"),
        step("link", "Help", "/nav/help"),
    ];
    let snap = snapshot(vec![
        node("link", "Help", "/nav/other"),
        node("button", "Save", "/form/save"),
    ]);
    assert!(matches!(
        ReplayEngine::replay(&two, &snap),
        ReplayOutcome::NeedsConfirmation { step_index: 1, .. }
    ));
    assert_eq!(
        ReplayEngine::replay(&[], &snapshot(vec![])),
        ReplayOutcome::Completed { executed_steps: 0 }
    );
}
