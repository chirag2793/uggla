use std::fmt;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uggla_core::{ActorId, OrgId, OrgResidency, SandboxId, SubjectId, Waiver, ZdrStatus};
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrganizationRecord {
    pub id: OrgId,
    pub residency: OrgResidency,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubjectKeyRecord {
    pub subject_id: SubjectId,
    pub org_id: OrgId,
    pub kms_key_ref: String,
    pub audit_salt_enc: Vec<u8>,
    pub rotated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderZdrPolicyRecord {
    pub org_id: OrgId,
    pub provider_id: String,
    pub region: String,
    pub zdr_status: ZdrStatus,
    pub waiver: Option<Waiver>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetentionPolicyRecord {
    pub org_id: OrgId,
    pub resource_kind: String,
    pub ttl_days: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewAudit {
    pub id: Option<Uuid>,
    pub actor_uuid: ActorId,
    pub action_class: String,
    pub payload_hmac: [u8; 32],
    pub created_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditRow {
    pub id: Uuid,
    pub org_id: OrgId,
    pub seq: u64,
    pub actor_uuid: ActorId,
    pub action_class: String,
    pub payload_hmac: [u8; 32],
    pub prev_hash: [u8; 32],
    pub row_hash: [u8; 32],
    pub chain_key_version: u32,
    pub created_at: DateTime<Utc>,
}

/// Chain-key rotation policy (`R3` / `FR-015`): default annual (365 days) or on compromise.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChainKeyRotationPolicy {
    pub max_age_days: i64,
}

impl Default for ChainKeyRotationPolicy {
    fn default() -> Self {
        Self { max_age_days: 365 }
    }
}

impl ChainKeyRotationPolicy {
    #[must_use]
    pub fn needs_rotation(&self, key_created_at: DateTime<Utc>, now: DateTime<Utc>) -> bool {
        now.signed_duration_since(key_created_at).num_days() >= self.max_age_days.max(1)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChainStatus {
    Valid,
    Broken { seq: u64, reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChainReport {
    pub checked_rows: u64,
    pub last_seq: Option<u64>,
    pub status: ChainStatus,
}

impl ChainReport {
    #[must_use]
    pub fn is_valid(&self) -> bool {
        matches!(self.status, ChainStatus::Valid)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotState {
    Active,
    Archived,
    Deleting,
}

impl BotState {
    #[must_use]
    pub const fn as_db_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Archived => "archived",
            Self::Deleting => "deleting",
        }
    }

    pub fn from_db_str(raw: &str) -> Option<Self> {
        match raw {
            "active" => Some(Self::Active),
            "archived" => Some(Self::Archived),
            "deleting" => Some(Self::Deleting),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotRecord {
    pub id: Uuid,
    pub org_id: OrgId,
    pub name: String,
    pub owner_subject: SubjectId,
    pub config: serde_json::Value,
    pub state: BotState,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxRecord {
    pub id: SandboxId,
    pub org_id: OrgId,
    pub bot_id: Uuid,
    pub driver: String,
    pub state: String,
    pub host_ref: Option<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionRecord {
    pub id: Uuid,
    pub org_id: OrgId,
    pub bot_id: Uuid,
    pub subject_id: SubjectId,
    pub title: Option<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageRole {
    User,
    Assistant,
    Tool,
    System,
}

impl MessageRole {
    #[must_use]
    pub const fn as_db_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Assistant => "assistant",
            Self::Tool => "tool",
            Self::System => "system",
        }
    }

    pub fn from_db_str(raw: &str) -> Option<Self> {
        match raw {
            "user" => Some(Self::User),
            "assistant" => Some(Self::Assistant),
            "tool" => Some(Self::Tool),
            "system" => Some(Self::System),
            _ => None,
        }
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageRecord {
    pub id: Uuid,
    pub org_id: OrgId,
    pub session_id: Uuid,
    pub subject_id: SubjectId,
    pub seq: u64,
    pub role: MessageRole,
    pub content_enc: Vec<u8>,
    pub content_key_ref: String,
    pub tainted: bool,
    pub created_at: DateTime<Utc>,
}

impl fmt::Debug for MessageRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MessageRecord")
            .field("id", &self.id)
            .field("org_id", &self.org_id)
            .field("session_id", &self.session_id)
            .field("seq", &self.seq)
            .field("role", &self.role)
            .field("content_enc_len", &self.content_enc.len())
            .field("content_key_ref", &self.content_key_ref)
            .field("tainted", &self.tainted)
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunState {
    Queued,
    Running,
    PausedLease,
    SuspendedApproval,
    NeedsAttention,
    Completed,
    Failed,
    Cancelled,
}

impl RunState {
    #[must_use]
    pub const fn as_db_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::PausedLease => "paused_lease",
            Self::SuspendedApproval => "suspended_approval",
            Self::NeedsAttention => "needs_attention",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn from_db_str(raw: &str) -> Option<Self> {
        match raw {
            "queued" => Some(Self::Queued),
            "running" => Some(Self::Running),
            "paused_lease" => Some(Self::PausedLease),
            "suspended_approval" => Some(Self::SuspendedApproval),
            "needs_attention" => Some(Self::NeedsAttention),
            "completed" => Some(Self::Completed),
            "failed" => Some(Self::Failed),
            "cancelled" => Some(Self::Cancelled),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunRecord {
    pub id: Uuid,
    pub org_id: OrgId,
    pub session_id: Uuid,
    pub bot_id: Uuid,
    pub state: RunState,
    pub claimed_by: Option<String>,
    pub claim_expires_at: Option<DateTime<Utc>>,
    pub tainted: bool,
    pub created_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunStepRecord {
    pub run_id: Uuid,
    pub org_id: OrgId,
    pub step_no: u32,
    pub kind: String,
    pub idempotency_key: String,
    pub idempotent: bool,
    pub intent_enc: Vec<u8>,
    pub result_enc: Option<Vec<u8>>,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
}

impl fmt::Debug for RunStepRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RunStepRecord")
            .field("run_id", &self.run_id)
            .field("step_no", &self.step_no)
            .field("kind", &self.kind)
            .field("idempotency_key", &self.idempotency_key)
            .field("idempotent", &self.idempotent)
            .field("has_result", &self.result_enc.is_some())
            .finish()
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderConnectionRecord {
    pub id: Uuid,
    pub org_id: OrgId,
    pub provider: String,
    pub base_url: Option<String>,
    pub key_enc: Option<Vec<u8>>,
    pub key_ref: String,
    pub label: Option<String>,
    pub created_at: DateTime<Utc>,
}

impl fmt::Debug for ProviderConnectionRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProviderConnectionRecord")
            .field("id", &self.id)
            .field("org_id", &self.org_id)
            .field("provider", &self.provider)
            .field("base_url", &self.base_url)
            .field("key_enc", &self.key_enc.as_ref().map(|_| "[REDACTED]"))
            .field("key_ref", &self.key_ref)
            .field("label", &self.label)
            .finish()
    }
}

/// Every usage record of an org, summed in the database. Unlike `UsageRepo::list_org`, which is
/// capped, this never leaves rows out, so a heavy org's total is the real one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageTotals {
    pub total_records: i64,
    pub total_cost_micro_eur: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageRecord {
    pub id: Uuid,
    pub org_id: OrgId,
    pub run_id: Option<Uuid>,
    pub provider: String,
    pub model: String,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    /// The part of `input_tokens` that came from the provider's cache.
    pub cached_tokens: Option<i64>,
    pub figure_kind: String,
    pub cost_micro_eur: Option<i64>,
    /// What a coding agent says it cost, in millionths of `reported_currency`. Kept apart from
    /// the euros: nothing here knows an exchange rate.
    pub reported_cost_micro: Option<i64>,
    pub reported_currency: Option<String>,
    pub price_table_version: Option<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControlLeaseRecord {
    pub id: Uuid,
    pub org_id: OrgId,
    pub sandbox_id: SandboxId,
    pub holder_subject: SubjectId,
    pub acquired_at: DateTime<Utc>,
    pub heartbeat_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub released_at: Option<DateTime<Utc>>,
    pub release_reason: Option<String>,
}

// --- 003-vault-policy-approvals records ---

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DekEnvelopeRecord {
    pub key_id: Uuid,
    pub org_id: OrgId,
    pub scope: String,
    pub subject_id: Option<SubjectId>,
    pub wrapped_dek: Vec<u8>,
    pub kek_ref: String,
    pub state: String,
    pub created_at: DateTime<Utc>,
    pub shredded_at: Option<DateTime<Utc>>,
}

impl fmt::Debug for DekEnvelopeRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DekEnvelopeRecord")
            .field("key_id", &self.key_id)
            .field("org_id", &self.org_id)
            .field("scope", &self.scope)
            .field("subject_id", &self.subject_id)
            .field("wrapped_dek", &"[REDACTED]")
            .field("kek_ref", &self.kek_ref)
            .field("state", &self.state)
            .finish()
    }
}

/// Write-only input for storing a sealed secret; never returned by read APIs.
#[derive(Clone, PartialEq, Eq)]
pub struct NewSecretRecord {
    pub id: Uuid,
    pub org_id: OrgId,
    pub handle: String,
    pub kind: String,
    pub value_enc: Vec<u8>,
    pub key_id: Uuid,
    pub origin_pattern: String,
    pub created_at: DateTime<Utc>,
}

impl fmt::Debug for NewSecretRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NewSecretRecord")
            .field("id", &self.id)
            .field("org_id", &self.org_id)
            .field("handle", &self.handle)
            .field("kind", &self.kind)
            .field("value_enc", &"[REDACTED]")
            .field("key_id", &self.key_id)
            .field("origin_pattern", &self.origin_pattern)
            .finish()
    }
}

/// Metadata-only projection of `secrets` (structurally omits `value_enc`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretMetadataRecord {
    pub id: Uuid,
    pub org_id: OrgId,
    pub handle: String,
    pub kind: String,
    pub key_id: Uuid,
    pub origin_pattern: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretGrantRecord {
    pub id: Uuid,
    pub org_id: OrgId,
    pub secret_id: Uuid,
    pub bot_id: Uuid,
    pub granted_by: SubjectId,
    pub revoked_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    /// The bot may type the secret into any field, not only a password field.
    #[serde(default)]
    pub any_field: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyRuleRecord {
    pub id: Uuid,
    pub org_id: OrgId,
    pub bot_id: Option<Uuid>,
    pub tool_glob: String,
    pub risk_class: String,
    pub origin_matcher: Option<String>,
    pub taint_condition: String,
    pub effect: String,
    pub taint_safe: bool,
    pub scope: String,
    pub expires_at: Option<DateTime<Utc>>,
    pub created_by: SubjectId,
    pub version: i32,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalRecord {
    pub id: Uuid,
    pub org_id: OrgId,
    pub run_id: Uuid,
    pub step_no: i32,
    pub request_hash: [u8; 32],
    /// The tool the person was asked about. `None` for approvals made before it was stored.
    pub tool_name: Option<String>,
    pub summary: String,
    pub risk_class: String,
    pub origin: Option<String>,
    pub tainted: bool,
    pub state: String,
    pub expires_at: DateTime<Utc>,
    pub decided_by: Option<SubjectId>,
    pub decided_at: Option<DateTime<Utc>>,
    pub decision_scope: Option<String>,
    pub decision_sig: Option<Vec<u8>>,
    pub created_at: DateTime<Utc>,
}

impl fmt::Debug for ApprovalRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ApprovalRecord")
            .field("id", &self.id)
            .field("org_id", &self.org_id)
            .field("run_id", &self.run_id)
            .field("step_no", &self.step_no)
            .field("risk_class", &self.risk_class)
            .field("tainted", &self.tainted)
            .field("state", &self.state)
            .field("decision_scope", &self.decision_scope)
            .finish()
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenMapRecord {
    pub run_id: Uuid,
    pub org_id: OrgId,
    pub map_enc: Vec<u8>,
    pub key_id: Uuid,
    pub expires_at: DateTime<Utc>,
}

impl fmt::Debug for TokenMapRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TokenMapRecord")
            .field("run_id", &self.run_id)
            .field("org_id", &self.org_id)
            .field("map_enc", &"[REDACTED]")
            .field("key_id", &self.key_id)
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BudgetRecord {
    pub id: Uuid,
    pub org_id: OrgId,
    pub scope: String,
    pub scope_id: Option<Uuid>,
    pub period: String,
    pub cap_micro_eur: i64,
    pub spent_micro_eur: i64,
    pub reserved_micro_eur: i64,
    pub on_cap: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BudgetReservationRecord {
    pub id: Uuid,
    pub budget_id: Uuid,
    pub run_id: Uuid,
    pub amount_micro_eur: i64,
    pub state: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErasureRequestRecord {
    pub id: Uuid,
    pub org_id: OrgId,
    pub subject_id: SubjectId,
    pub requested_by: SubjectId,
    pub state: String,
    pub tombstone_key: Option<String>,
    pub created_at: DateTime<Utc>,
    pub completed_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaArtifactRecord {
    pub id: Uuid,
    pub org_id: OrgId,
    pub subject_id: SubjectId,
    pub session_id: Option<Uuid>,
    pub s3_key: String,
    pub resource_kind: String,
    pub created_at: DateTime<Utc>,
    pub tombstoned: bool,
}

// --- 005-connector-framework records ---

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectorReviewStatus {
    Unreviewed,
    InReview,
    Verified,
    Rejected,
    Revoked,
}

impl ConnectorReviewStatus {
    #[must_use]
    pub const fn as_db_str(self) -> &'static str {
        match self {
            Self::Unreviewed => "unreviewed",
            Self::InReview => "in_review",
            Self::Verified => "verified",
            Self::Rejected => "rejected",
            Self::Revoked => "revoked",
        }
    }

    pub fn from_db_str(raw: &str) -> Option<Self> {
        match raw {
            "unreviewed" => Some(Self::Unreviewed),
            "in_review" => Some(Self::InReview),
            "verified" => Some(Self::Verified),
            "rejected" => Some(Self::Rejected),
            "revoked" => Some(Self::Revoked),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectorVisibility {
    FirstParty,
    Public,
    Org,
}

impl ConnectorVisibility {
    #[must_use]
    pub const fn as_db_str(self) -> &'static str {
        match self {
            Self::FirstParty => "first_party",
            Self::Public => "public",
            Self::Org => "org",
        }
    }

    pub fn from_db_str(raw: &str) -> Option<Self> {
        match raw {
            "first_party" => Some(Self::FirstParty),
            "public" => Some(Self::Public),
            "org" => Some(Self::Org),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectorTrust {
    Verified,
    Unverified,
}

impl ConnectorTrust {
    #[must_use]
    pub const fn as_db_str(self) -> &'static str {
        match self {
            Self::Verified => "verified",
            Self::Unverified => "unverified",
        }
    }

    pub fn from_db_str(raw: &str) -> Option<Self> {
        match raw {
            "verified" => Some(Self::Verified),
            "unverified" => Some(Self::Unverified),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectorInstallState {
    Installed,
    Connected,
    NeedsReauth,
    Disabled,
}

impl ConnectorInstallState {
    #[must_use]
    pub const fn as_db_str(self) -> &'static str {
        match self {
            Self::Installed => "installed",
            Self::Connected => "connected",
            Self::NeedsReauth => "needs_reauth",
            Self::Disabled => "disabled",
        }
    }

    pub fn from_db_str(raw: &str) -> Option<Self> {
        match raw {
            "installed" => Some(Self::Installed),
            "connected" => Some(Self::Connected),
            "needs_reauth" => Some(Self::NeedsReauth),
            "disabled" => Some(Self::Disabled),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectorBreakerState {
    Closed,
    Open,
    HalfOpen,
}

impl ConnectorBreakerState {
    #[must_use]
    pub const fn as_db_str(self) -> &'static str {
        match self {
            Self::Closed => "closed",
            Self::Open => "open",
            Self::HalfOpen => "half_open",
        }
    }

    pub fn from_db_str(raw: &str) -> Option<Self> {
        match raw {
            "closed" => Some(Self::Closed),
            "open" => Some(Self::Open),
            "half_open" => Some(Self::HalfOpen),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectorListingRecord {
    pub id: Uuid,
    pub connector_id: String,
    pub version: String,
    pub manifest_digest: [u8; 32],
    pub manifest: serde_json::Value,
    pub publisher: String,
    pub signature: Option<Vec<u8>>,
    pub countersignature: Option<Vec<u8>>,
    pub review_status: ConnectorReviewStatus,
    pub visibility: ConnectorVisibility,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectorInstallRecord {
    pub id: Uuid,
    pub org_id: OrgId,
    pub listing_id: Uuid,
    pub pinned_digest: [u8; 32],
    pub trust: ConnectorTrust,
    pub state: ConnectorInstallState,
    pub oauth_app_ref: Option<String>,
    pub token_secret_id: Option<Uuid>,
    pub installed_by: SubjectId,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectorGrantRecord {
    pub id: Uuid,
    pub org_id: OrgId,
    pub install_id: Uuid,
    pub bot_id: Uuid,
    pub tools_allowed: Vec<String>,
    pub granted_by: SubjectId,
    pub revoked_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectorToolRiskRecord {
    pub install_id: Uuid,
    pub org_id: OrgId,
    pub tool: String,
    pub risk_class: String,
    pub idempotent: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectorRateStateRecord {
    pub install_id: Uuid,
    pub org_id: OrgId,
    pub tool: String,
    pub window_start: DateTime<Utc>,
    pub calls: i32,
    pub breaker: ConnectorBreakerState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustRootRecord {
    pub id: Uuid,
    pub name: String,
    pub public_key: Vec<u8>,
    pub valid_from: DateTime<Utc>,
    pub revoked_at: Option<DateTime<Utc>>,
}

// --- 006-routines-memory-skills records ---

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoutineAutonomy {
    #[default]
    Supervised,
    Autonomous,
}

impl RoutineAutonomy {
    #[must_use]
    pub const fn as_db_str(self) -> &'static str {
        match self {
            Self::Supervised => "supervised",
            Self::Autonomous => "autonomous",
        }
    }

    pub fn from_db_str(raw: &str) -> Option<Self> {
        match raw {
            "supervised" => Some(Self::Supervised),
            "autonomous" => Some(Self::Autonomous),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoutineCatchup {
    Skip,
    #[default]
    RunOnce,
    RunAll,
}

impl RoutineCatchup {
    #[must_use]
    pub const fn as_db_str(self) -> &'static str {
        match self {
            Self::Skip => "skip",
            Self::RunOnce => "run_once",
            Self::RunAll => "run_all",
        }
    }

    pub fn from_db_str(raw: &str) -> Option<Self> {
        match raw {
            "skip" => Some(Self::Skip),
            "run_once" => Some(Self::RunOnce),
            "run_all" => Some(Self::RunAll),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoutineFireState {
    Pending,
    Started,
    Skipped,
    Failed,
}

impl RoutineFireState {
    #[must_use]
    pub const fn as_db_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Started => "started",
            Self::Skipped => "skipped",
            Self::Failed => "failed",
        }
    }

    pub fn from_db_str(raw: &str) -> Option<Self> {
        match raw {
            "pending" => Some(Self::Pending),
            "started" => Some(Self::Started),
            "skipped" => Some(Self::Skipped),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoutineRecord {
    pub id: Uuid,
    pub org_id: OrgId,
    pub bot_id: Uuid,
    pub name: String,
    pub trigger: serde_json::Value,
    pub tz: String,
    pub prompt: String,
    pub skill_ids: Vec<Uuid>,
    pub autonomy: RoutineAutonomy,
    pub catchup: RoutineCatchup,
    pub catchup_max: i32,
    pub max_concurrent: i32,
    pub retry: serde_json::Value,
    pub budget_id: Option<Uuid>,
    pub enabled: bool,
    pub version: i32,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoutineFireRecord {
    pub routine_id: Uuid,
    pub org_id: OrgId,
    pub due_at: DateTime<Utc>,
    pub run_id: Option<Uuid>,
    pub state: RoutineFireState,
    pub attempt: i32,
    pub claimed_by: Option<String>,
    pub claim_expires_at: Option<DateTime<Utc>>,
    pub next_attempt_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebhookDeliveryRecord {
    pub routine_id: Uuid,
    pub org_id: OrgId,
    pub idempotency_key: String,
    pub received_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryStatus {
    Active,
    Pending,
    Superseded,
    Deleted,
}

impl MemoryStatus {
    #[must_use]
    pub const fn as_db_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Pending => "pending",
            Self::Superseded => "superseded",
            Self::Deleted => "deleted",
        }
    }

    pub fn from_db_str(raw: &str) -> Option<Self> {
        match raw {
            "active" => Some(Self::Active),
            "pending" => Some(Self::Pending),
            "superseded" => Some(Self::Superseded),
            "deleted" => Some(Self::Deleted),
            _ => None,
        }
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryRecord {
    pub id: Uuid,
    pub org_id: OrgId,
    pub bot_id: Uuid,
    pub subject_id: Option<SubjectId>,
    pub content_enc: Vec<u8>,
    pub key_id: Uuid,
    pub embedding: Option<Vec<u8>>,
    pub status: MemoryStatus,
    pub source_run: Option<Uuid>,
    pub tainted_source: bool,
    pub version: i32,
    pub created_at: DateTime<Utc>,
    pub tombstoned: bool,
}

impl fmt::Debug for MemoryRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MemoryRecord")
            .field("id", &self.id)
            .field("org_id", &self.org_id)
            .field("bot_id", &self.bot_id)
            .field("subject_id", &self.subject_id)
            .field("content_enc", &"[REDACTED]")
            .field("key_id", &self.key_id)
            .field("embedding_bytes", &self.embedding.as_ref().map(Vec::len))
            .field("status", &self.status)
            .field("source_run", &self.source_run)
            .field("tainted_source", &self.tainted_source)
            .field("version", &self.version)
            .field("tombstoned", &self.tombstoned)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillRecord {
    pub id: Uuid,
    pub org_id: OrgId,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillVersionRecord {
    pub id: Uuid,
    pub skill_id: Uuid,
    pub org_id: OrgId,
    pub version: i32,
    pub digest: [u8; 32],
    pub content_ref: String,
    pub permissions_declared: serde_json::Value,
    pub created_by: SubjectId,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotSkillAllowRecord {
    pub bot_id: Uuid,
    pub org_id: OrgId,
    pub skill_id: Uuid,
    pub pinned_version_id: Uuid,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReceiptRecord {
    pub id: Uuid,
    pub org_id: OrgId,
    pub run_id: Uuid,
    pub entries_hash: [u8; 32],
    pub final_hash: [u8; 32],
    pub signature: Vec<u8>,
    pub key_id: String,
    pub algo: String,
    pub body: serde_json::Value,
    pub created_at: DateTime<Utc>,
}

impl fmt::Debug for ReceiptRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReceiptRecord")
            .field("id", &self.id)
            .field("org_id", &self.org_id)
            .field("run_id", &self.run_id)
            .field("key_id", &self.key_id)
            .field("algo", &self.algo)
            .field("created_at", &self.created_at)
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventDeliveryState {
    Started,
    Batched,
    Dropped,
}

impl EventDeliveryState {
    #[must_use]
    pub const fn as_db_str(self) -> &'static str {
        match self {
            Self::Started => "started",
            Self::Batched => "batched",
            Self::Dropped => "dropped",
        }
    }

    pub fn from_db_str(raw: &str) -> Option<Self> {
        match raw {
            "started" => Some(Self::Started),
            "batched" => Some(Self::Batched),
            "dropped" => Some(Self::Dropped),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventSubscriptionRecord {
    pub id: Uuid,
    pub org_id: OrgId,
    pub routine_id: Uuid,
    pub connector: String,
    pub event_kind: String,
    pub filter: serde_json::Value,
    pub cursor: Option<String>,
    pub max_per_hour: i32,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventDeliveryRecord {
    pub subscription_id: Uuid,
    pub org_id: OrgId,
    pub event_id: String,
    pub run_id: Option<Uuid>,
    pub state: EventDeliveryState,
    pub received_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProposalKind {
    WikiEdit,
    SkillUpdate,
    TeachSkill,
    TrustRule,
}

impl ProposalKind {
    #[must_use]
    pub const fn as_db_str(self) -> &'static str {
        match self {
            Self::WikiEdit => "wiki_edit",
            Self::SkillUpdate => "skill_update",
            Self::TeachSkill => "teach_skill",
            Self::TrustRule => "trust_rule",
        }
    }

    pub fn from_db_str(raw: &str) -> Option<Self> {
        match raw {
            "wiki_edit" => Some(Self::WikiEdit),
            "skill_update" => Some(Self::SkillUpdate),
            "teach_skill" => Some(Self::TeachSkill),
            "trust_rule" => Some(Self::TrustRule),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProposalState {
    Open,
    Approved,
    Rejected,
    Superseded,
}

impl ProposalState {
    #[must_use]
    pub const fn as_db_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Approved => "approved",
            Self::Rejected => "rejected",
            Self::Superseded => "superseded",
        }
    }

    pub fn from_db_str(raw: &str) -> Option<Self> {
        match raw {
            "open" => Some(Self::Open),
            "approved" => Some(Self::Approved),
            "rejected" => Some(Self::Rejected),
            "superseded" => Some(Self::Superseded),
            _ => None,
        }
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProposalRecord {
    pub id: Uuid,
    pub org_id: OrgId,
    pub kind: ProposalKind,
    pub target_id: Uuid,
    pub diff_enc: Vec<u8>,
    pub evidence: serde_json::Value,
    pub tainted: bool,
    pub state: ProposalState,
    pub decided_by: Option<SubjectId>,
    pub decided_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

impl fmt::Debug for ProposalRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProposalRecord")
            .field("id", &self.id)
            .field("org_id", &self.org_id)
            .field("kind", &self.kind)
            .field("target_id", &self.target_id)
            .field("diff_enc", &"[REDACTED]")
            .field("tainted", &self.tainted)
            .field("state", &self.state)
            .field("created_at", &self.created_at)
            .finish()
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeachRecordingRecord {
    pub id: Uuid,
    pub org_id: OrgId,
    pub bot_id: Uuid,
    pub recorded_by: SubjectId,
    pub events_enc: Vec<u8>,
    pub key_id: Uuid,
    pub proposal_id: Option<Uuid>,
    pub expires_at: DateTime<Utc>,
    pub created_at: DateTime<Utc>,
}

impl fmt::Debug for TeachRecordingRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TeachRecordingRecord")
            .field("id", &self.id)
            .field("org_id", &self.org_id)
            .field("bot_id", &self.bot_id)
            .field("recorded_by", &self.recorded_by)
            .field("events_enc", &"[REDACTED]")
            .field("key_id", &self.key_id)
            .field("proposal_id", &self.proposal_id)
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

// --- 007-desktop-installers-voice records ---

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GuestOs {
    Linux,
    Windows,
    Macos,
}

impl GuestOs {
    #[must_use]
    pub const fn as_db_str(self) -> &'static str {
        match self {
            Self::Linux => "linux",
            Self::Windows => "windows",
            Self::Macos => "macos",
        }
    }

    pub fn from_db_str(raw: &str) -> Option<Self> {
        match raw {
            "linux" => Some(Self::Linux),
            "windows" => Some(Self::Windows),
            "macos" => Some(Self::Macos),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GuestFormat {
    Oci,
    Wsl2Rootfs,
    KernelDisk,
}

impl GuestFormat {
    #[must_use]
    pub const fn as_db_str(self) -> &'static str {
        match self {
            Self::Oci => "oci",
            Self::Wsl2Rootfs => "wsl2_rootfs",
            Self::KernelDisk => "kernel_disk",
        }
    }

    pub fn from_db_str(raw: &str) -> Option<Self> {
        match raw {
            "oci" => Some(Self::Oci),
            "wsl2_rootfs" => Some(Self::Wsl2Rootfs),
            "kernel_disk" => Some(Self::KernelDisk),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuestImageRecord {
    pub id: Uuid,
    pub os: GuestOs,
    pub version: String,
    pub format: GuestFormat,
    pub digest: [u8; 32],
    pub signature: Vec<u8>,
    pub capabilities: serde_json::Value,
    pub local_path: Option<String>,
    pub verified_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppSettingRecord {
    pub org_id: OrgId,
    pub key: String,
    pub value: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyLockStateRecord {
    pub org_id: OrgId,
    pub lock: serde_json::Value,
    pub signature: Vec<u8>,
    pub fetched_at: DateTime<Utc>,
    pub valid_until: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SttModelRecord {
    pub id: String,
    pub size_bytes: i64,
    pub sha256: [u8; 32],
    pub local_path: Option<String>,
    pub verified_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportSource {
    OnePassword,
    Bitwarden,
}

impl ImportSource {
    #[must_use]
    pub const fn as_db_str(self) -> &'static str {
        match self {
            Self::OnePassword => "1password",
            Self::Bitwarden => "bitwarden",
        }
    }

    pub fn from_db_str(raw: &str) -> Option<Self> {
        match raw {
            "1password" => Some(Self::OnePassword),
            "bitwarden" => Some(Self::Bitwarden),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportMode {
    Reference,
    Copy,
}

impl ImportMode {
    #[must_use]
    pub const fn as_db_str(self) -> &'static str {
        match self {
            Self::Reference => "reference",
            Self::Copy => "copy",
        }
    }

    pub fn from_db_str(raw: &str) -> Option<Self> {
        match raw {
            "reference" => Some(Self::Reference),
            "copy" => Some(Self::Copy),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportSessionRecord {
    pub id: Uuid,
    pub org_id: OrgId,
    pub source: ImportSource,
    pub mode: ImportMode,
    pub item_count: i32,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateChannel {
    Stable,
    Beta,
}

impl UpdateChannel {
    #[must_use]
    pub const fn as_db_str(self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::Beta => "beta",
        }
    }

    pub fn from_db_str(raw: &str) -> Option<Self> {
        match raw {
            "stable" => Some(Self::Stable),
            "beta" => Some(Self::Beta),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateStateRecord {
    pub channel: UpdateChannel,
    pub last_manifest_version: String,
    pub last_manifest_pub_date: DateTime<Utc>,
    pub previous_bundle_path: Option<String>,
}

/// A piece of work a bot runs outside the conversation that asked for it (004 US11).
/// A page a bot keeps up to date. Title and content are sealed like message content.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageRecord {
    pub id: Uuid,
    pub org_id: OrgId,
    pub bot_id: Uuid,
    pub slug: String,
    pub title_enc: Vec<u8>,
    pub content_enc: Vec<u8>,
    /// Written by a run that had read untrusted content.
    pub tainted: bool,
    /// Starts at 1 and grows with every update.
    pub version: u32,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl fmt::Debug for PageRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PageRecord")
            .field("id", &self.id)
            .field("slug", &self.slug)
            .field("title_enc", &"[REDACTED]")
            .field("content_enc", &"[REDACTED]")
            .field("version", &self.version)
            .finish_non_exhaustive()
    }
}

/// The task has its own session; `title_enc` is sealed like message content.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackgroundTaskRecord {
    pub run_id: Uuid,
    pub org_id: OrgId,
    pub parent_session_id: Uuid,
    pub parent_run_id: Uuid,
    pub task_session_id: Uuid,
    pub title_enc: Vec<u8>,
    pub created_at: DateTime<Utc>,
    /// When the outcome was posted back into the parent conversation.
    pub reported_at: Option<DateTime<Utc>>,
}

impl fmt::Debug for BackgroundTaskRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BackgroundTaskRecord")
            .field("run_id", &self.run_id)
            .field("parent_session_id", &self.parent_session_id)
            .field("title_enc", &"[REDACTED]")
            .field("reported_at", &self.reported_at)
            .finish_non_exhaustive()
    }
}

// --- 013-bot-computer records ---

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserProfileRecord {
    pub bot_id: Uuid,
    pub org_id: OrgId,
    pub object_ref: String,
    pub key_id: Uuid,
    pub size_bytes: i64,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HelpRequestReason {
    SignIn,
    OneTimeCode,
    Captcha,
    Other,
}

impl HelpRequestReason {
    #[must_use]
    pub const fn as_db_str(self) -> &'static str {
        match self {
            Self::SignIn => "sign_in",
            Self::OneTimeCode => "one_time_code",
            Self::Captcha => "captcha",
            Self::Other => "other",
        }
    }

    pub fn from_db_str(raw: &str) -> Option<Self> {
        match raw {
            "sign_in" => Some(Self::SignIn),
            "one_time_code" => Some(Self::OneTimeCode),
            "captcha" => Some(Self::Captcha),
            "other" => Some(Self::Other),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HelpRequestState {
    Waiting,
    Done,
    Declined,
    Expired,
}

impl HelpRequestState {
    #[must_use]
    pub const fn as_db_str(self) -> &'static str {
        match self {
            Self::Waiting => "waiting",
            Self::Done => "done",
            Self::Declined => "declined",
            Self::Expired => "expired",
        }
    }

    pub fn from_db_str(raw: &str) -> Option<Self> {
        match raw {
            "waiting" => Some(Self::Waiting),
            "done" => Some(Self::Done),
            "declined" => Some(Self::Declined),
            "expired" => Some(Self::Expired),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelpRequestRecord {
    pub id: Uuid,
    pub org_id: OrgId,
    pub run_id: Uuid,
    pub reason: HelpRequestReason,
    pub state: HelpRequestState,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotFileDirection {
    FromUser,
    FromBot,
}

impl BotFileDirection {
    #[must_use]
    pub const fn as_db_str(self) -> &'static str {
        match self {
            Self::FromUser => "from_user",
            Self::FromBot => "from_bot",
        }
    }

    pub fn from_db_str(raw: &str) -> Option<Self> {
        match raw {
            "from_user" => Some(Self::FromUser),
            "from_bot" => Some(Self::FromBot),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotFileRecord {
    pub id: Uuid,
    pub org_id: OrgId,
    pub bot_id: Uuid,
    pub run_id: Option<Uuid>,
    pub name: String,
    pub size_bytes: i64,
    pub digest: [u8; 32],
    pub direction: BotFileDirection,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EgressRuleEffect {
    Allow,
    Block,
}

impl EgressRuleEffect {
    #[must_use]
    pub const fn as_db_str(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Block => "block",
        }
    }

    pub fn from_db_str(raw: &str) -> Option<Self> {
        match raw {
            "allow" => Some(Self::Allow),
            "block" => Some(Self::Block),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotEgressRuleRecord {
    pub bot_id: Uuid,
    pub org_id: OrgId,
    pub suffix: String,
    pub effect: EgressRuleEffect,
    /// For an allowed site: the bot may reach only its allowed sites. Without it the site is only
    /// listed, and every other public site stays open. It means nothing for a blocked site.
    pub limits_bot: bool,
}

/// What a long conversation carries forward (spec 017).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionNoteKind {
    /// A rolling "story so far" of the older part of the conversation.
    Summary,
    /// Decisions, facts and preferences for this conversation, kept up to date by the bot.
    Notes,
}

impl SessionNoteKind {
    #[must_use]
    pub const fn as_db_str(self) -> &'static str {
        match self {
            Self::Summary => "summary",
            Self::Notes => "notes",
        }
    }

    #[must_use]
    pub fn from_db_str(raw: &str) -> Option<Self> {
        match raw {
            "summary" => Some(Self::Summary),
            "notes" => Some(Self::Notes),
            _ => None,
        }
    }
}

/// One conversation's summary or notes. `body_enc` is sealed like message content.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionNoteRecord {
    pub org_id: OrgId,
    pub session_id: Uuid,
    pub kind: SessionNoteKind,
    pub body_enc: Vec<u8>,
    /// For a summary: the last message sequence number it covers. Zero for notes.
    pub covers_seq: u64,
    /// Written from a run that had read untrusted content.
    pub tainted: bool,
    pub updated_at: DateTime<Utc>,
}

impl fmt::Debug for SessionNoteRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionNoteRecord")
            .field("session_id", &self.session_id)
            .field("kind", &self.kind)
            .field("body_enc", &"[REDACTED]")
            .field("covers_seq", &self.covers_seq)
            .finish_non_exhaustive()
    }
}

// --- 011-extra-surfaces records ---

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GpuIsolationKind {
    ContainerNvidia,
    KataVfio,
}

impl GpuIsolationKind {
    #[must_use]
    pub const fn as_db_str(self) -> &'static str {
        match self {
            Self::ContainerNvidia => "container_nvidia",
            Self::KataVfio => "kata_vfio",
        }
    }

    #[must_use]
    pub fn from_db_str(raw: &str) -> Option<Self> {
        match raw {
            "container_nvidia" => Some(Self::ContainerNvidia),
            "kata_vfio" => Some(Self::KataVfio),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GpuDeviceState {
    Free,
    Assigned,
    Faulty,
}

impl GpuDeviceState {
    #[must_use]
    pub const fn as_db_str(self) -> &'static str {
        match self {
            Self::Free => "free",
            Self::Assigned => "assigned",
            Self::Faulty => "faulty",
        }
    }

    #[must_use]
    pub fn from_db_str(raw: &str) -> Option<Self> {
        match raw {
            "free" => Some(Self::Free),
            "assigned" => Some(Self::Assigned),
            "faulty" => Some(Self::Faulty),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxHostRecord {
    pub id: Uuid,
    pub az: String,
    pub isolation: String,
    pub pool: String,
    pub capacity_vms: i32,
    pub state: String,
    pub image_version: String,
    pub last_heartbeat: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GpuPoolRecord {
    pub id: Uuid,
    pub org_id: OrgId,
    pub name: String,
    pub isolation_kind: GpuIsolationKind,
    pub gpu_class: String,
    pub multi_tenant: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GpuDeviceRecord {
    pub id: Uuid,
    pub org_id: OrgId,
    pub pool_id: Uuid,
    pub host_id: Uuid,
    pub vendor: String,
    pub model: String,
    pub mem_mb: i32,
    pub state: GpuDeviceState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxDeviceRecord {
    pub sandbox_id: SandboxId,
    pub org_id: OrgId,
    pub device_id: Uuid,
    pub assigned_at: DateTime<Utc>,
    pub released_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuestImageExtraMetadata {
    pub id: Uuid,
    pub license_note: Option<String>,
    pub requires_hardware: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalPcGrantMode {
    Read,
    ReadWrite,
}

impl LocalPcGrantMode {
    #[must_use]
    pub const fn as_db_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::ReadWrite => "read_write",
        }
    }

    #[must_use]
    pub fn from_db_str(raw: &str) -> Option<Self> {
        match raw {
            "read" => Some(Self::Read),
            "read_write" => Some(Self::ReadWrite),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalPcGrantRecord {
    pub id: Uuid,
    pub org_id: OrgId,
    pub bot_id: Uuid,
    pub root_path: String,
    pub canonical_root: String,
    pub mode: LocalPcGrantMode,
    pub granted_by: SubjectId,
    pub revoked_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtensionPairingRecord {
    pub id: Uuid,
    pub org_id: OrgId,
    pub bot_id: Uuid,
    pub extension_id: String,
    pub browser: String,
    pub pairing_public_key: Vec<u8>,
    pub paired_by: SubjectId,
    pub paired_at: DateTime<Utc>,
    pub last_seen: Option<DateTime<Utc>>,
    pub revoked_at: Option<DateTime<Utc>>,
}

impl fmt::Debug for ExtensionPairingRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExtensionPairingRecord")
            .field("id", &self.id)
            .field("org_id", &self.org_id)
            .field("bot_id", &self.bot_id)
            .field("extension_id", &self.extension_id)
            .field("browser", &self.browser)
            .field("revoked_at", &self.revoked_at)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SurfaceEnablementRecord {
    pub org_id: OrgId,
    pub bot_id: Uuid,
    pub surface: String,
    pub enabled: bool,
    pub enabled_by: Option<SubjectId>,
    pub enabled_at: Option<DateTime<Utc>>,
    pub locked_by_policy: bool,
}

/// One loop's small state document (spec 018): a goal, a routine goal, a policy suggestion
/// dismissal, a rule's usage or an experiment. `body_enc` is sealed with the org interim key.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoopDocRecord {
    pub org_id: OrgId,
    pub kind: String,
    pub id: Uuid,
    pub body_enc: Vec<u8>,
    pub updated_at: DateTime<Utc>,
}

impl fmt::Debug for LoopDocRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LoopDocRecord")
            .field("kind", &self.kind)
            .field("id", &self.id)
            .field("body_enc", &"[REDACTED]")
            .field("updated_at", &self.updated_at)
            .finish_non_exhaustive()
    }
}
