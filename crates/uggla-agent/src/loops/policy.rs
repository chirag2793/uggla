//! The company AI policy loop (spec 018).
//!
//! Policy is already checked on every step. This closes the loop around it:
//! - **Suggestions**: an action a person approved one at a time again and again becomes a
//!   suggested standing rule. Accepting one is a person's decision; nothing is added otherwise.
//! - **Unused rules**: rules that have matched nothing for a while are flagged for review.
//! - **Drift**: what changed in the rules since a person last marked them reviewed.
//!
//! Suggestions are conservative: never for tainted runs (a rule could not apply to them anyway),
//! never for irreversible actions or for replacing the person's files, and a suggested rule
//! allows only untainted runs, is never taint-safe and expires.

use std::collections::{BTreeMap, HashMap};

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use uggla_approvals::policy::{InitiatorKind, PolicyEffect, PolicyInput, RiskClass, evaluate};
use uggla_core::SubjectId;
use uggla_store::{ApprovalRecord, OrgScope, PolicyRuleRecord};
use uuid::Uuid;

use crate::checkpoint::StepIntent;
use crate::error::AgentError;

const RULE_HIT: &str = "policy_rule_hit";
const RULE_SEEN: &str = "policy_rule_seen";
const DISMISSED: &str = "policy_suggestion_dismissed";
const BASELINE: &str = "policy_baseline";

/// How far back approvals are read.
pub const LOOKBACK_DAYS: i64 = 30;
/// Approvals of the same action before it is suggested as a rule.
pub const MIN_REPEATS: usize = 3;
/// Distinct runs those approvals must come from.
pub const MIN_RUNS: usize = 2;
/// Days without a match before a rule is flagged as unused.
pub const UNUSED_DAYS: i64 = 30;
/// How long a rule accepted from a suggestion lasts.
pub const SUGGESTED_RULE_DAYS: i64 = 90;
const MAX_APPROVALS: u32 = 2_000;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct RuleHit {
    hits: u64,
    first_hit_at: Option<DateTime<Utc>>,
    last_hit_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RuleSeen {
    seen_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Dismissal {
    dismissed_at: DateTime<Utc>,
    dismissed_by: SubjectId,
}

/// A rule as it stood when the policy was last reviewed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleSnapshot {
    pub id: Uuid,
    pub bot_id: Option<Uuid>,
    pub tool_glob: String,
    pub risk_class: String,
    pub origin_matcher: Option<String>,
    pub effect: String,
    pub scope: String,
    pub taint_safe: bool,
    pub version: i32,
}

impl From<&PolicyRuleRecord> for RuleSnapshot {
    fn from(r: &PolicyRuleRecord) -> Self {
        Self {
            id: r.id,
            bot_id: r.bot_id,
            tool_glob: r.tool_glob.clone(),
            risk_class: r.risk_class.clone(),
            origin_matcher: r.origin_matcher.clone(),
            effect: r.effect.clone(),
            scope: r.scope.clone(),
            taint_safe: r.taint_safe,
            version: r.version,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Baseline {
    taken_at: DateTime<Utc>,
    taken_by: SubjectId,
    rules: Vec<RuleSnapshot>,
}

/// A suggested standing rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Suggestion {
    /// Stable for the same bot, tool, risk and origin.
    pub id: Uuid,
    pub bot_id: Uuid,
    pub tool: String,
    pub risk_class: String,
    pub origin: Option<String>,
    pub approvals: usize,
    pub runs: usize,
    pub last_approved_at: DateTime<Utc>,
    /// What accepting it would add, in words.
    pub proposal: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnusedRule {
    pub rule: RuleSnapshot,
    pub last_hit_at: Option<DateTime<Utc>>,
    pub tracked_since: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Drift {
    /// When the rules were last marked reviewed; `None` if never.
    pub reviewed_at: Option<DateTime<Utc>>,
    pub added: Vec<RuleSnapshot>,
    pub removed: Vec<RuleSnapshot>,
    pub changed: Vec<RuleSnapshot>,
    /// Allow rules that apply to every tool or every bot without an origin.
    pub broad_allow_rules: Vec<RuleSnapshot>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyReport {
    pub suggestions: Vec<Suggestion>,
    pub unused_rules: Vec<UnusedRule>,
    pub drift: Drift,
}

/// Counts a match for each rule (called after policy is evaluated for a step). Best effort: a
/// failed write only makes the usage report less complete.
pub async fn record_rule_hits(scope: &dyn OrgScope, rule_ids: &[Uuid]) {
    let now = Utc::now();
    for id in rule_ids {
        let mut hit: RuleHit = super::get_doc(scope, RULE_HIT, *id)
            .await
            .ok()
            .flatten()
            .unwrap_or_default();
        hit.hits += 1;
        hit.first_hit_at.get_or_insert(now);
        hit.last_hit_at = Some(now);
        let _ = super::put_doc(scope, RULE_HIT, *id, &hit).await;
    }
}

fn suggestion_id(bot_id: Uuid, tool: &str, risk: &str, origin: Option<&str>) -> Uuid {
    super::derived_id(
        b"uggla-policy-suggestion-v1",
        &[
            bot_id.as_bytes(),
            tool.as_bytes(),
            risk.as_bytes(),
            origin.unwrap_or("").as_bytes(),
        ],
    )
}

/// Whether an approved action may be suggested as a standing rule.
fn suggestible(a: &ApprovalRecord) -> bool {
    a.state == "approved"
        && !a.tainted
        && matches!(a.decision_scope.as_deref(), Some("once" | "run"))
        && a.risk_class != RiskClass::Irreversible.as_db_str()
        && a.risk_class != RiskClass::CredentialChange.as_db_str()
        && a.risk_class != RiskClass::Unknown.as_db_str()
        && !crate::local_files::one_at_a_time(&a.summary, &a.risk_class)
}

/// The tool an approval was for, read from the step it paused.
async fn approval_tool(
    scope: &dyn OrgScope,
    cache: &mut HashMap<Uuid, BTreeMap<u32, String>>,
    a: &ApprovalRecord,
) -> Result<Option<String>, AgentError> {
    if let std::collections::hash_map::Entry::Vacant(slot) = cache.entry(a.run_id) {
        let mut tools = BTreeMap::new();
        for step in scope.steps().list_steps(a.run_id).await? {
            if let Ok(bytes) = scope.unseal_interim(&step.intent_enc)
                && let Ok(intent) = serde_json::from_slice::<StepIntent>(&bytes)
                && let Some(tc) = intent.tool_call
            {
                tools.insert(step.step_no, tc.name);
            }
        }
        slot.insert(tools);
    }
    Ok(u32::try_from(a.step_no)
        .ok()
        .and_then(|n| cache.get(&a.run_id).and_then(|t| t.get(&n)).cloned()))
}

/// Builds the full report.
pub async fn report(scope: &dyn OrgScope, now: DateTime<Utc>) -> Result<PolicyReport, AgentError> {
    let rules = scope.policy_rules().list().await?;
    Ok(PolicyReport {
        suggestions: suggestions(scope, &rules, now).await?,
        unused_rules: unused_rules(scope, &rules, now).await?,
        drift: drift(scope, &rules).await?,
    })
}

async fn suggestions(
    scope: &dyn OrgScope,
    rules: &[PolicyRuleRecord],
    now: DateTime<Utc>,
) -> Result<Vec<Suggestion>, AgentError> {
    let since = now - Duration::days(LOOKBACK_DAYS);
    let approvals = scope
        .approvals()
        .list_decided_since(since, MAX_APPROVALS)
        .await?;
    let mut steps = HashMap::new();
    let mut bots: HashMap<Uuid, Option<Uuid>> = HashMap::new();
    // (bot, tool, risk, origin) -> (approvals, runs, last approved)
    type Key = (Uuid, String, String, Option<String>);
    let mut groups: BTreeMap<Key, (usize, Vec<Uuid>, DateTime<Utc>)> = BTreeMap::new();
    for a in approvals.iter().filter(|a| suggestible(a)) {
        let Some(tool) = approval_tool(scope, &mut steps, a).await? else {
            continue;
        };
        if let std::collections::hash_map::Entry::Vacant(slot) = bots.entry(a.run_id) {
            slot.insert(scope.runs().get(a.run_id).await?.map(|r| r.bot_id));
        }
        let Some(Some(bot_id)) = bots.get(&a.run_id).copied() else {
            continue;
        };
        let at = a.decided_at.unwrap_or(a.created_at);
        let entry = groups
            .entry((bot_id, tool, a.risk_class.clone(), a.origin.clone()))
            .or_insert((0, Vec::new(), at));
        entry.0 += 1;
        if !entry.1.contains(&a.run_id) {
            entry.1.push(a.run_id);
        }
        entry.2 = entry.2.max(at);
    }

    let mut out = Vec::new();
    for ((bot_id, tool, risk, origin), (count, runs, last)) in groups {
        if count < MIN_REPEATS || runs.len() < MIN_RUNS {
            continue;
        }
        let Some(risk_class) = RiskClass::from_db_str(&risk) else {
            continue;
        };
        // Already allowed by a standing rule: nothing to suggest.
        let dec = evaluate(
            rules,
            &PolicyInput {
                org_id: scope.org_id(),
                bot_id,
                tool_name: tool.clone(),
                risk_class: Some(risk_class),
                origin: origin.clone(),
                tainted: false,
                initiator: InitiatorKind::Bot,
                now,
            },
        );
        if dec.effect == PolicyEffect::Allow && !dec.matched_rule_ids.is_empty() {
            continue;
        }
        let id = suggestion_id(bot_id, &tool, &risk, origin.as_deref());
        if super::get_doc::<Dismissal>(scope, DISMISSED, id)
            .await?
            .is_some()
        {
            continue;
        }
        let where_ = origin
            .as_deref()
            .map_or_else(String::new, |o| format!(" on {o}"));
        out.push(Suggestion {
            id,
            bot_id,
            proposal: format!(
                "Allow this bot to run `{tool}`{where_} without asking, while the run has read \
                 nothing untrusted. Expires after {SUGGESTED_RULE_DAYS} days."
            ),
            tool,
            risk_class: risk,
            origin,
            approvals: count,
            runs: runs.len(),
            last_approved_at: last,
        });
    }
    out.sort_by(|a, b| b.approvals.cmp(&a.approvals).then(a.tool.cmp(&b.tool)));
    Ok(out)
}

async fn unused_rules(
    scope: &dyn OrgScope,
    rules: &[PolicyRuleRecord],
    now: DateTime<Utc>,
) -> Result<Vec<UnusedRule>, AgentError> {
    let cutoff = now - Duration::days(UNUSED_DAYS);
    let mut out = Vec::new();
    for rule in rules {
        if rule.expires_at.is_some_and(|e| e <= now) {
            continue;
        }
        // A rule is tracked from the first report that sees it, so a new rule is never unused.
        let seen = match super::get_doc::<RuleSeen>(scope, RULE_SEEN, rule.id).await? {
            Some(s) => s.seen_at,
            None => {
                super::put_doc(scope, RULE_SEEN, rule.id, &RuleSeen { seen_at: now }).await?;
                now
            }
        };
        let hit: RuleHit = super::get_doc(scope, RULE_HIT, rule.id)
            .await?
            .unwrap_or_default();
        let last = hit.last_hit_at;
        if seen <= cutoff && last.is_none_or(|l| l <= cutoff) {
            out.push(UnusedRule {
                rule: RuleSnapshot::from(rule),
                last_hit_at: last,
                tracked_since: seen,
            });
        }
    }
    Ok(out)
}

fn is_broad(r: &RuleSnapshot) -> bool {
    r.effect == "allow"
        && (r.tool_glob == "*" || (r.bot_id.is_none() && r.origin_matcher.is_none()))
}

async fn drift(scope: &dyn OrgScope, rules: &[PolicyRuleRecord]) -> Result<Drift, AgentError> {
    let now: Vec<RuleSnapshot> = rules.iter().map(RuleSnapshot::from).collect();
    let baseline: Option<Baseline> = super::get_doc(scope, BASELINE, Uuid::nil()).await?;
    let before = baseline.as_ref().map_or(&[][..], |b| b.rules.as_slice());
    let added = now
        .iter()
        .filter(|r| !before.iter().any(|b| b.id == r.id))
        .cloned()
        .collect();
    let removed = before
        .iter()
        .filter(|b| !now.iter().any(|r| r.id == b.id))
        .cloned()
        .collect();
    let changed = now
        .iter()
        .filter(|r| before.iter().any(|b| b.id == r.id && b != *r))
        .cloned()
        .collect();
    let broad_allow_rules = now.iter().filter(|r| is_broad(r)).cloned().collect();
    Ok(Drift {
        reviewed_at: baseline.map(|b| b.taken_at),
        added,
        removed,
        changed,
        broad_allow_rules,
    })
}

/// Marks the current rules as reviewed: later changes show up as drift.
pub async fn mark_reviewed(scope: &dyn OrgScope, by: SubjectId) -> Result<(), AgentError> {
    let rules = scope.policy_rules().list().await?;
    super::put_doc(
        scope,
        BASELINE,
        Uuid::nil(),
        &Baseline {
            taken_at: Utc::now(),
            taken_by: by,
            rules: rules.iter().map(RuleSnapshot::from).collect(),
        },
    )
    .await
}

/// Hides a suggestion; it does not come back for the same bot, tool, risk and origin.
pub async fn dismiss(scope: &dyn OrgScope, id: Uuid, by: SubjectId) -> Result<(), AgentError> {
    super::put_doc(
        scope,
        DISMISSED,
        id,
        &Dismissal {
            dismissed_at: Utc::now(),
            dismissed_by: by,
        },
    )
    .await
}

/// Adds the rule a suggestion proposes. Only a person calls this, through the API; the
/// suggestion is recomputed now so an outdated one cannot be accepted.
pub async fn accept(
    scope: &dyn OrgScope,
    id: Uuid,
    by: SubjectId,
) -> Result<Option<PolicyRuleRecord>, AgentError> {
    let now = Utc::now();
    let rules = scope.policy_rules().list().await?;
    let Some(s) = suggestions(scope, &rules, now)
        .await?
        .into_iter()
        .find(|s| s.id == id)
    else {
        return Ok(None);
    };
    let rule = PolicyRuleRecord {
        id: Uuid::new_v4(),
        org_id: scope.org_id(),
        bot_id: Some(s.bot_id),
        tool_glob: s.tool,
        risk_class: s.risk_class,
        origin_matcher: s.origin,
        taint_condition: "untainted".into(),
        effect: "allow".into(),
        taint_safe: false,
        scope: "always".into(),
        expires_at: Some(now + Duration::days(SUGGESTED_RULE_DAYS)),
        created_by: by,
        version: 1,
    };
    scope.policy_rules().upsert(rule.clone()).await?;
    Ok(Some(rule))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approval(scope: &str, risk: &str, tainted: bool) -> ApprovalRecord {
        ApprovalRecord {
            id: Uuid::new_v4(),
            org_id: uggla_core::OrgId::new(),
            run_id: Uuid::new_v4(),
            step_no: 2,
            request_hash: [0; 32],
            tool_name: Some("send_mail".into()),
            summary: "Run `send_mail`".into(),
            risk_class: risk.into(),
            origin: None,
            tainted,
            state: "approved".into(),
            expires_at: Utc::now(),
            decided_by: None,
            decided_at: Some(Utc::now()),
            decision_scope: Some(scope.into()),
            decision_sig: None,
            created_at: Utc::now(),
        }
    }

    #[test]
    fn only_clean_one_off_approvals_are_suggestible() {
        assert!(suggestible(&approval("once", "send", false)));
        assert!(suggestible(&approval("run", "external_write", false)));
        assert!(!suggestible(&approval("always", "send", false)));
        assert!(!suggestible(&approval("once", "send", true)));
        assert!(!suggestible(&approval("once", "irreversible", false)));
        assert!(!suggestible(&approval("once", "credential_change", false)));
        let mut denied = approval("once", "send", false);
        denied.state = "denied".into();
        assert!(!suggestible(&denied));
    }

    #[test]
    fn suggestion_ids_are_stable() {
        let bot = Uuid::new_v4();
        assert_eq!(
            suggestion_id(bot, "t", "send", Some("https://a")),
            suggestion_id(bot, "t", "send", Some("https://a"))
        );
        assert_ne!(
            suggestion_id(bot, "t", "send", None),
            suggestion_id(bot, "t", "send", Some("https://a"))
        );
    }

    #[test]
    fn broad_rules_are_flagged() {
        let mut r = RuleSnapshot {
            id: Uuid::new_v4(),
            bot_id: Some(Uuid::new_v4()),
            tool_glob: "*".into(),
            risk_class: "send".into(),
            origin_matcher: None,
            effect: "allow".into(),
            scope: "always".into(),
            taint_safe: false,
            version: 1,
        };
        assert!(is_broad(&r));
        r.tool_glob = "send_mail".into();
        assert!(!is_broad(&r));
        r.bot_id = None;
        assert!(is_broad(&r));
        r.effect = "deny".into();
        assert!(!is_broad(&r));
    }
}
