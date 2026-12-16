use chrono::{Duration, Utc};
use proptest::prelude::*;
use uggla_approvals::policy::{
    InitiatorKind, PolicyEffect, PolicyInput, RiskClass, default_risk_class_for_tool,
    dry_run_evaluate, evaluate,
};
use uggla_core::{OrgId, SubjectId};
use uggla_store::PolicyRuleRecord;
use uuid::Uuid;

fn make_rule(
    org_id: OrgId,
    bot_id: Option<Uuid>,
    tool_glob: &str,
    risk_class: &str,
    taint_condition: &str,
    effect: &str,
    taint_safe: bool,
    scope: &str,
) -> PolicyRuleRecord {
    PolicyRuleRecord {
        id: Uuid::new_v4(),
        org_id,
        bot_id,
        tool_glob: tool_glob.into(),
        risk_class: risk_class.into(),
        origin_matcher: None,
        taint_condition: taint_condition.into(),
        effect: effect.into(),
        taint_safe,
        scope: scope.into(),
        expires_at: None,
        created_by: SubjectId::new(),
        version: 1,
    }
}

#[test]
fn default_risk_table_and_unknown_tool_fail_closed() {
    assert_eq!(default_risk_class_for_tool("web_read"), RiskClass::Read);
    // The vault listing tool is a read; a "secret" in its name would have made it SecretUse.
    assert_eq!(
        default_risk_class_for_tool("list_vault_handles"),
        RiskClass::Read
    );
    assert_eq!(
        default_risk_class_for_tool("web_write"),
        RiskClass::ExternalWrite
    );
    assert_eq!(default_risk_class_for_tool("send_email"), RiskClass::Send);
    assert_eq!(default_risk_class_for_tool("llm_spend"), RiskClass::Spend);
    assert_eq!(
        default_risk_class_for_tool("fill_secret"),
        RiskClass::SecretUse
    );
    assert_eq!(
        default_risk_class_for_tool("delete_account"),
        RiskClass::Irreversible
    );
    assert_eq!(
        default_risk_class_for_tool("change_password"),
        RiskClass::CredentialChange
    );
    assert_eq!(
        default_risk_class_for_tool("mystery_tool_xyz"),
        RiskClass::Unknown
    );

    let org_id = OrgId::new();
    let bot_id = Uuid::new_v4();
    let now = Utc::now();

    // Unknown tool -> Deny
    let dec = evaluate(
        &[],
        &PolicyInput {
            org_id,
            bot_id,
            tool_name: "mystery_tool_xyz".into(),
            risk_class: None,
            origin: None,
            tainted: false,
            initiator: InitiatorKind::Bot,
            now,
        },
    );
    assert_eq!(dec.effect, PolicyEffect::Deny);

    // CredentialChange -> Deny (human-only)
    let cred = evaluate(
        &[],
        &PolicyInput {
            org_id,
            bot_id,
            tool_name: "change_password".into(),
            risk_class: None,
            origin: Some("https://example.com".into()),
            tainted: false,
            initiator: InitiatorKind::Bot,
            now,
        },
    );
    assert_eq!(cred.effect, PolicyEffect::Deny);

    // Dry-run returns identical decision without side effects
    let dry = dry_run_evaluate(
        &[],
        &PolicyInput {
            org_id,
            bot_id,
            tool_name: "web_read".into(),
            risk_class: None,
            origin: None,
            tainted: false,
            initiator: InitiatorKind::Bot,
            now,
        },
    );
    assert_eq!(dry.effect, PolicyEffect::Allow);
}

#[test]
fn corrupted_rule_or_empty_tool_fails_closed_as_deny() {
    let org_id = OrgId::new();
    let bot_id = Uuid::new_v4();
    let now = Utc::now();
    let bad_rule = make_rule(
        org_id,
        Some(bot_id),
        "web_*",
        "read",
        "any",
        "bogus_effect",
        false,
        "always",
    );
    let dec = evaluate(
        &[bad_rule],
        &PolicyInput {
            org_id,
            bot_id,
            tool_name: "web_read".into(),
            risk_class: Some(RiskClass::Read),
            origin: None,
            tainted: false,
            initiator: InitiatorKind::Bot,
            now,
        },
    );
    assert_eq!(dec.effect, PolicyEffect::Deny);

    let empty_tool = evaluate(
        &[],
        &PolicyInput {
            org_id,
            bot_id,
            tool_name: "".into(),
            risk_class: Some(RiskClass::Read),
            origin: None,
            tainted: false,
            initiator: InitiatorKind::Bot,
            now,
        },
    );
    assert_eq!(empty_tool.effect, PolicyEffect::Deny);
}

#[test]
fn tainted_runs_require_approval_despite_always_allow_unless_taint_safe() {
    let org_id = OrgId::new();
    let bot_id = Uuid::new_v4();
    let now = Utc::now();

    let always_allow = make_rule(
        org_id,
        Some(bot_id),
        "web_write*",
        "external_write",
        "any",
        "allow",
        false, // NOT taint_safe
        "always",
    );

    // Untainted -> Allow
    let untainted_dec = evaluate(
        std::slice::from_ref(&always_allow),
        &PolicyInput {
            org_id,
            bot_id,
            tool_name: "web_write_post".into(),
            risk_class: Some(RiskClass::ExternalWrite),
            origin: Some("https://example.com".into()),
            tainted: false,
            initiator: InitiatorKind::Bot,
            now,
        },
    );
    assert_eq!(untainted_dec.effect, PolicyEffect::Allow);

    // Tainted -> Ask (SC-002: "always" rules never apply to tainted runs unless taint_safe)
    let tainted_dec = evaluate(
        std::slice::from_ref(&always_allow),
        &PolicyInput {
            org_id,
            bot_id,
            tool_name: "web_write_post".into(),
            risk_class: Some(RiskClass::ExternalWrite),
            origin: Some("https://example.com".into()),
            tainted: true,
            initiator: InitiatorKind::Bot,
            now,
        },
    );
    assert_eq!(tainted_dec.effect, PolicyEffect::Ask);

    // Explicitly taint_safe rule -> Allow
    let taint_safe_rule = make_rule(
        org_id,
        Some(bot_id),
        "web_write*",
        "external_write",
        "any",
        "allow",
        true,
        "always",
    );
    let safe_dec = evaluate(
        std::slice::from_ref(&taint_safe_rule),
        &PolicyInput {
            org_id,
            bot_id,
            tool_name: "web_write_post".into(),
            risk_class: Some(RiskClass::ExternalWrite),
            origin: Some("https://example.com".into()),
            tainted: true,
            initiator: InitiatorKind::Bot,
            now,
        },
    );
    assert_eq!(safe_dec.effect, PolicyEffect::Allow);
}

proptest! {
    #[test]
    fn deny_always_wins_over_allow_and_ask(
        n_allows in 1usize..6usize,
        tainted in any::<bool>(),
        expired_deny in any::<bool>(),
    ) {
        let org_id = OrgId::new();
        let bot_id = Uuid::new_v4();
        let now = Utc::now();

        let mut rules: Vec<PolicyRuleRecord> = (0..n_allows)
            .map(|_| make_rule(org_id, Some(bot_id), "send_*", "send", "any", "allow", true, "always"))
            .collect();
        let mut deny_rule = make_rule(org_id, None, "send_*", "send", "any", "deny", false, "always");
        if expired_deny {
            deny_rule.expires_at = Some(now - Duration::seconds(1));
        }
        rules.push(deny_rule);

        let dec = evaluate(
            &rules,
            &PolicyInput {
                org_id,
                bot_id,
                tool_name: "send_webhook".into(),
                risk_class: Some(RiskClass::Send),
                origin: None,
                tainted,
                initiator: InitiatorKind::Bot,
                now,
            },
        );
        if expired_deny {
            prop_assert_eq!(dec.effect, PolicyEffect::Allow);
        } else {
            prop_assert_eq!(dec.effect, PolicyEffect::Deny);
        }
    }
}
