use chrono::{Duration, Utc};
use tempfile::tempdir;
use uggla_approvals::decision::{
    ApprovalSigner, canonical_decision_bytes, compute_request_hash, verify_decision_signature,
};
use uggla_approvals::expiry::expire_overdue_approvals;
use uggla_approvals::policy::{
    InitiatorKind, PolicyEffect, PolicyInput, RiskClass, RuleScope, TaintCondition, evaluate,
    glob_match,
};
use uggla_approvals::queue::{ApprovalRequestInput, ApprovalService};
use uggla_core::{OrgId, OrgResidency, SubjectId};
use uggla_store::{
    ApprovalRecord, BotRecord, BotState, PolicyRuleRecord, RunRecord, RunState, SessionRecord,
    Store, audit,
};
use uggla_store_sqlite::{SqliteKeySource, SqliteStore, SqliteStoreConfig};
use uuid::Uuid;
use zeroize::Zeroizing;

#[test]
fn glob_match_covers_wildcards_backtracking_and_mismatches() {
    assert!(!glob_match("*", ""));
    assert!(!glob_match("", "a"));
    assert!(!glob_match("a\nb", "ab"));
    assert!(!glob_match(&"a".repeat(257), &"a".repeat(257)));
    assert!(glob_match(&"a".repeat(256), &"a".repeat(256)));
    assert!(!glob_match("*", &"a".repeat(513)));
    assert!(glob_match("*", &"a".repeat(512)));
    assert!(glob_match("*", "anything"));
    assert!(glob_match("f?o", "foo"));
    assert!(!glob_match("f?o", "fo"));
    assert!(glob_match("foo*bar", "foo123bar"));
    assert!(glob_match("foo*bar", "foobar"));
    assert!(glob_match("foo*bar*", "foobar"));
    assert!(!glob_match("foo*bar", "foo123baz"));
    assert!(glob_match("a*b*c", "axxxbyyyc"));
    assert!(!glob_match("a*b*c", "axxxbyyy"));
    assert!(!glob_match("exact", "exact2"));
    assert!(!glob_match("exact2", "exact"));
    assert!(glob_match("a*b", "ab"));
    assert!(glob_match("a*b", "aab"));
    assert!(!glob_match("a*b", "ac"));
}

#[test]
fn policy_enums_roundtrip_and_evaluation_filters_work() {
    for (rc, s) in [
        (RiskClass::Read, "read"),
        (RiskClass::ExternalWrite, "external_write"),
        (RiskClass::Send, "send"),
        (RiskClass::Spend, "spend"),
        (RiskClass::SecretUse, "secret_use"),
        (RiskClass::Irreversible, "irreversible"),
        (RiskClass::CredentialChange, "credential_change"),
        (RiskClass::Unknown, "unknown"),
    ] {
        assert_eq!(rc.as_db_str(), s);
        assert_eq!(RiskClass::from_db_str(s), Some(rc));
    }
    assert_eq!(RiskClass::from_db_str("*"), None);
    assert_eq!(RiskClass::from_db_str("invalid"), None);

    assert_eq!(
        PolicyEffect::from_db_str("allow"),
        Some(PolicyEffect::Allow)
    );
    assert_eq!(PolicyEffect::from_db_str("ask"), Some(PolicyEffect::Ask));
    assert_eq!(PolicyEffect::from_db_str("deny"), Some(PolicyEffect::Deny));
    assert_eq!(PolicyEffect::from_db_str("other"), None);

    assert_eq!(
        TaintCondition::from_db_str("any"),
        Some(TaintCondition::Any)
    );
    assert_eq!(
        TaintCondition::from_db_str("tainted"),
        Some(TaintCondition::Tainted)
    );
    assert_eq!(
        TaintCondition::from_db_str("untainted"),
        Some(TaintCondition::Untainted)
    );
    assert_eq!(TaintCondition::from_db_str("bad"), None);
    assert!(TaintCondition::Tainted.matches(true));
    assert!(!TaintCondition::Tainted.matches(false));
    assert!(TaintCondition::Untainted.matches(false));
    assert!(!TaintCondition::Untainted.matches(true));

    assert_eq!(RuleScope::from_db_str("always"), Some(RuleScope::Always));
    assert_eq!(RuleScope::from_db_str("run"), Some(RuleScope::Run));
    assert_eq!(RuleScope::from_db_str("bad"), None);

    let now = Utc::now();
    let org_id = OrgId::new();
    let bot_id = Uuid::new_v4();
    let other_org = OrgId::new();
    let other_bot = Uuid::new_v4();

    // Origin matcher rule must require matching origin and fail if origin is None or mismatched
    let origin_rule = PolicyRuleRecord {
        id: Uuid::new_v4(),
        org_id,
        bot_id: Some(bot_id),
        tool_glob: "browser.fill".into(),
        risk_class: "secret_use".into(),
        origin_matcher: Some("https://portal.*".into()),
        taint_condition: "any".into(),
        effect: "allow".into(),
        taint_safe: true,
        scope: "always".into(),
        expires_at: None,
        created_by: SubjectId::new(),
        version: 1,
    };
    let allow_dec = evaluate(
        std::slice::from_ref(&origin_rule),
        &PolicyInput {
            org_id,
            bot_id,
            tool_name: "browser.fill".into(),
            risk_class: Some(RiskClass::SecretUse),
            origin: Some("https://portal.example.com".into()),
            tainted: false,
            initiator: InitiatorKind::Human,
            now,
        },
    );
    assert_eq!(allow_dec.effect, PolicyEffect::Allow);

    let missing_origin = evaluate(
        std::slice::from_ref(&origin_rule),
        &PolicyInput {
            org_id,
            bot_id,
            tool_name: "browser.fill".into(),
            risk_class: Some(RiskClass::SecretUse),
            origin: None,
            tainted: false,
            initiator: InitiatorKind::Human,
            now,
        },
    );
    assert_eq!(missing_origin.effect, PolicyEffect::Ask);

    let wrong_org = evaluate(
        std::slice::from_ref(&origin_rule),
        &PolicyInput {
            org_id: other_org,
            bot_id,
            tool_name: "browser.fill".into(),
            risk_class: Some(RiskClass::SecretUse),
            origin: Some("https://portal.example.com".into()),
            tainted: false,
            initiator: InitiatorKind::Human,
            now,
        },
    );
    assert_eq!(wrong_org.effect, PolicyEffect::Ask);

    let wrong_bot = evaluate(
        std::slice::from_ref(&origin_rule),
        &PolicyInput {
            org_id,
            bot_id: other_bot,
            tool_name: "browser.fill".into(),
            risk_class: Some(RiskClass::SecretUse),
            origin: Some("https://portal.example.com".into()),
            tainted: false,
            initiator: InitiatorKind::Human,
            now,
        },
    );
    assert_eq!(wrong_bot.effect, PolicyEffect::Ask);

    let wrong_risk = evaluate(
        &[origin_rule],
        &PolicyInput {
            org_id,
            bot_id,
            tool_name: "browser.fill".into(),
            risk_class: Some(RiskClass::Send),
            origin: Some("https://portal.example.com".into()),
            tainted: false,
            initiator: InitiatorKind::Human,
            now,
        },
    );
    assert_eq!(wrong_risk.effect, PolicyEffect::Ask);
}

#[test]
fn decision_signing_canonical_bytes_pkcs8_and_debug_redaction() {
    let signer = ApprovalSigner::generate();
    let dbg = format!("{signer:?}");
    assert!(dbg.contains("[REDACTED]"));
    assert!(dbg.contains("ApprovalSigner"));

    let pkcs8 = signer.pkcs8_bytes().to_vec();
    assert!(!pkcs8.is_empty());
    let reloaded = ApprovalSigner::from_pkcs8_bytes(&pkcs8).unwrap();
    assert_eq!(signer.verifying_key(), reloaded.verifying_key());
    assert!(ApprovalSigner::from_pkcs8_bytes(&[1, 2, 3]).is_err());

    let now = audit::normalize_timestamp(Utc::now());
    let id = Uuid::new_v4();
    let run_id = Uuid::new_v4();
    let by = SubjectId::new();
    let hash = compute_request_hash(run_id, 1, "send_email", b"{}", Some("https://a.com"), false);
    let c1 = canonical_decision_bytes(id, &hash, "approved", by, now, "once");
    let c2 = canonical_decision_bytes(id, &hash, "denied", by, now, "once");
    assert_ne!(c1, c2);
    assert!(c1.starts_with(b"uggla-approval-dec-v1"));

    let sig = signer.sign_decision(id, &hash, "approved", by, now, "once");
    let mut rec = ApprovalRecord {
        id,
        org_id: OrgId::new(),
        run_id,
        step_no: 1,
        request_hash: hash,
        tool_name: Some("send_email".into()),
        summary: "s".into(),
        risk_class: "send".into(),
        origin: Some("https://a.com".into()),
        tainted: false,
        state: "approved".into(),
        expires_at: now + Duration::minutes(5),
        decided_by: Some(by),
        decided_at: Some(now),
        decision_scope: Some("once".into()),
        decision_sig: Some(sig),
        created_at: now,
    };
    verify_decision_signature(&signer.verifying_key(), &rec).unwrap();

    // Tampered state or wrong key must fail
    rec.state = "denied".into();
    assert!(verify_decision_signature(&signer.verifying_key(), &rec).is_err());
    rec.state = "approved".into();
    assert!(verify_decision_signature(&ApprovalSigner::generate().verifying_key(), &rec).is_err());
    rec.decision_sig = None;
    assert!(verify_decision_signature(&signer.verifying_key(), &rec).is_err());
}

#[tokio::test]
async fn expiry_zero_rows_creates_no_audit_and_always_rule_audit_is_recorded() {
    let dir = tempdir().unwrap();
    let store = SqliteStore::open(SqliteStoreConfig {
        db_path: dir.path().join("mut_kill.db"),
        key_source: SqliteKeySource::RawKey(Zeroizing::new([0x34u8; 32])),
        audit_kek: Some([0x77u8; 32]),
        max_connections: 2,
    })
    .await
    .unwrap();
    store.migrate().await.unwrap();
    let scope = store.local_scope().await.unwrap();
    let org_id = scope.org_id();
    store.ensure_org(org_id, OrgResidency::Eu).await.unwrap();

    let now = audit::normalize_timestamp(Utc::now());
    let sub = SubjectId::new();
    let bot_id = Uuid::new_v4();
    scope
        .bots()
        .upsert(BotRecord {
            id: bot_id,
            org_id,
            name: "mk-bot".into(),
            owner_subject: sub,
            config: serde_json::json!({}),
            state: BotState::Active,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    let sess_id = Uuid::new_v4();
    scope
        .sessions()
        .create(SessionRecord {
            id: sess_id,
            org_id,
            bot_id,
            subject_id: sub,
            title: None,
            created_at: now,
        })
        .await
        .unwrap();
    let run_id = Uuid::new_v4();
    scope
        .runs()
        .create(RunRecord {
            id: run_id,
            org_id,
            session_id: sess_id,
            bot_id,
            state: RunState::Running,
            claimed_by: None,
            claim_expires_at: None,
            tainted: false,
            created_at: now,
            finished_at: None,
        })
        .await
        .unwrap();

    // Zero overdue rows -> returns 0 and appends 0 audit entries
    assert_eq!(expire_overdue_approvals(&*scope, now).await.unwrap(), 0);
    assert!(scope.audit().list_from(1).await.unwrap().is_empty());

    let req_hash = compute_request_hash(run_id, 1, "send_email", b"{}", None, false);
    let appr = ApprovalService::request_approval(
        &*scope,
        ApprovalRequestInput {
            run_id,
            step_no: 1,
            request_hash: req_hash,
            tool_name: Some("send_email".into()),
            summary: "send".into(),
            risk_class: "send".into(),
            origin: None,
            tainted: false,
            ttl: Duration::seconds(60),
            actor: sub,
            now,
        },
    )
    .await
    .unwrap();

    let signer = ApprovalSigner::generate();
    assert!(
        ApprovalService::decide_approval(
            &*scope,
            appr.id,
            true,
            "bogus_scope",
            &signer,
            sub,
            req_hash,
            now,
        )
        .await
        .is_err()
    );

    let decided = ApprovalService::decide_approval(
        &*scope, appr.id, true, "always", &signer, sub, req_hash, now,
    )
    .await
    .unwrap();
    assert_eq!(decided.state, "approved");

    let audits = scope.audit().list_from(1).await.unwrap();
    assert!(
        audits
            .iter()
            .all(|a| a.payload_hmac != [0u8; 32] && a.payload_hmac != [1u8; 32])
    );
    let rules = scope.policy_rules().list().await.unwrap();
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].version, 1);
    assert_eq!(rules[0].tool_glob, "send_email");

    // Expiring an already decided row yields 0, requesting a fresh one and skewing time yields 1 + audit row
    assert_eq!(
        expire_overdue_approvals(&*scope, now + Duration::seconds(120))
            .await
            .unwrap(),
        0
    );
    let h2 = compute_request_hash(run_id, 2, "send_email", b"{}", None, false);
    let _p2 = ApprovalService::request_approval(
        &*scope,
        ApprovalRequestInput {
            run_id,
            step_no: 2,
            request_hash: h2,
            tool_name: Some("send_email".into()),
            summary: "send2".into(),
            risk_class: "send".into(),
            origin: None,
            tainted: false,
            ttl: Duration::seconds(10),
            actor: sub,
            now,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        expire_overdue_approvals(&*scope, now + Duration::seconds(30))
            .await
            .unwrap(),
        1
    );
    let audits2 = scope.audit().list_from(1).await.unwrap();
    assert!(audits2.iter().any(|a| a.action_class == "approval.expired"));
}
