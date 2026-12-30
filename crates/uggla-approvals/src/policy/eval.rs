use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uggla_core::OrgId;
use uggla_store::PolicyRuleRecord;
use uuid::Uuid;

use crate::policy::rules::{
    PolicyEffect, RiskClass, RuleScope, TaintCondition, default_effect_for_risk_class, glob_match,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InitiatorKind {
    Human,
    Bot,
    System,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyInput {
    pub org_id: OrgId,
    pub bot_id: Uuid,
    pub tool_name: String,
    pub risk_class: Option<RiskClass>,
    pub origin: Option<String>,
    pub tainted: bool,
    pub initiator: InitiatorKind,
    pub now: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyDecision {
    pub effect: PolicyEffect,
    pub risk_class: RiskClass,
    pub matched_rule_ids: Vec<Uuid>,
    pub reason: String,
}

fn deny(risk_class: RiskClass, reason: impl Into<String>) -> PolicyDecision {
    PolicyDecision {
        effect: PolicyEffect::Deny,
        risk_class,
        matched_rule_ids: Vec::new(),
        reason: reason.into(),
    }
}

/// Evaluates `rules` against `input` strictly deny-first and fail-closed (`FR-004`, `R7`, `SC-002`).
#[must_use]
pub fn evaluate(rules: &[PolicyRuleRecord], input: &PolicyInput) -> PolicyDecision {
    let tool = input.tool_name.trim();
    if tool.is_empty() || tool.chars().any(char::is_control) {
        return deny(RiskClass::Unknown, "invalid or empty tool name");
    }

    // Whoever has the tool says how risky it is. A name says nothing.
    let risk = input.risk_class.unwrap_or(RiskClass::Unknown);

    if risk == RiskClass::Unknown {
        return deny(risk, "unknown tool denied fail-closed");
    }
    if risk == RiskClass::CredentialChange && input.initiator != InitiatorKind::Human {
        return deny(risk, "credential change requires direct human execution");
    }

    let mut matched_ask: Vec<Uuid> = Vec::new();
    let mut matched_allow: Vec<Uuid> = Vec::new();

    for rule in rules {
        // Parse every rule field fail-closed: any malformed rule for this org aborts to Deny.
        let Some(effect) = PolicyEffect::from_db_str(&rule.effect) else {
            return deny(risk, format!("malformed rule effect on rule {}", rule.id));
        };
        let Some(taint_cond) = TaintCondition::from_db_str(&rule.taint_condition) else {
            return deny(
                risk,
                format!("malformed taint_condition on rule {}", rule.id),
            );
        };
        let Some(scope) = RuleScope::from_db_str(&rule.scope) else {
            return deny(risk, format!("malformed scope on rule {}", rule.id));
        };

        if rule.org_id != input.org_id {
            continue;
        }
        if let Some(rule_bot) = rule.bot_id
            && rule_bot != input.bot_id
        {
            continue;
        }
        if let Some(exp) = rule.expires_at
            && exp <= input.now
        {
            continue;
        }
        if !glob_match(&rule.tool_glob, tool) {
            continue;
        }

        if rule.risk_class != "*" && rule.risk_class != "any" {
            let Some(rule_risk) = RiskClass::from_db_str(&rule.risk_class) else {
                return deny(risk, format!("malformed risk_class on rule {}", rule.id));
            };
            if rule_risk != risk {
                continue;
            }
        }

        if let Some(ref origin_pat) = rule.origin_matcher {
            match input.origin.as_deref() {
                Some(actual) if glob_match(origin_pat, actual) => {}
                _ => continue,
            }
        }

        if !taint_cond.matches(input.tainted) {
            continue;
        }

        // R9 / US2.1 / SC-002: "always" allow rules NEVER apply to tainted runs unless `taint_safe`.
        if effect == PolicyEffect::Allow
            && input.tainted
            && scope == RuleScope::Always
            && !rule.taint_safe
        {
            continue;
        }

        match effect {
            PolicyEffect::Deny => {
                return PolicyDecision {
                    effect: PolicyEffect::Deny,
                    risk_class: risk,
                    matched_rule_ids: vec![rule.id],
                    reason: format!("denied by policy rule {}", rule.id),
                };
            }
            PolicyEffect::Ask => matched_ask.push(rule.id),
            PolicyEffect::Allow => matched_allow.push(rule.id),
        }
    }

    if !matched_ask.is_empty() {
        return PolicyDecision {
            effect: PolicyEffect::Ask,
            risk_class: risk,
            matched_rule_ids: matched_ask,
            reason: "explicit ask policy rule matched".into(),
        };
    }

    // Tainted outward writes / secret fills cannot silently bypass approval via default rules.
    let is_outward_or_secret = matches!(
        risk,
        RiskClass::ExternalWrite
            | RiskClass::Send
            | RiskClass::Spend
            | RiskClass::SecretUse
            | RiskClass::Irreversible
    );
    if !matched_allow.is_empty() {
        return PolicyDecision {
            effect: PolicyEffect::Allow,
            risk_class: risk,
            matched_rule_ids: matched_allow,
            reason: "allow policy rule matched".into(),
        };
    }

    let default_eff = if input.tainted && is_outward_or_secret {
        PolicyEffect::Ask
    } else {
        default_effect_for_risk_class(risk)
    };
    PolicyDecision {
        effect: default_eff,
        risk_class: risk,
        matched_rule_ids: Vec::new(),
        reason: format!("default risk-class decision for {}", risk.as_db_str()),
    }
}
