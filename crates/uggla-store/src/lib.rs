//! Store repository traits, migration validation, audit hash chain, and shared contract suite.

pub mod audit;
pub mod error;
pub mod migrations;
pub mod models;

#[cfg(feature = "contract")]
pub mod contract;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use secrecy::SecretString;
use uggla_core::{OrgId, OrgResidency, SandboxId, SubjectId};
use uuid::Uuid;
use zeroize::Zeroizing;

pub use error::StoreError;
pub use models::{
    AppSettingRecord, ApprovalRecord, AuditRow, BackgroundTaskRecord, BotEgressRuleRecord,
    BotFileDirection, BotFileRecord, BotRecord, BotSkillAllowRecord, BotState,
    BrowserProfileRecord, BudgetRecord, BudgetReservationRecord, ChainKeyRotationPolicy,
    ChainReport, ChainStatus, ConnectorBreakerState, ConnectorGrantRecord, ConnectorInstallRecord,
    ConnectorInstallState, ConnectorListingRecord, ConnectorRateStateRecord, ConnectorReviewStatus,
    ConnectorToolRiskRecord, ConnectorTrust, ConnectorVisibility, ControlLeaseRecord,
    DekEnvelopeRecord, EgressRuleEffect, ErasureRequestRecord, EventDeliveryRecord,
    EventDeliveryState, EventSubscriptionRecord, ExtensionPairingRecord, GpuDeviceRecord,
    GpuDeviceState, GpuIsolationKind, GpuPoolRecord, GuestFormat, GuestImageExtraMetadata,
    GuestImageRecord, GuestOs, HelpRequestReason, HelpRequestRecord, HelpRequestState, ImportMode,
    ImportSessionRecord, ImportSource, LocalPcGrantMode, LocalPcGrantRecord, LoopDocRecord,
    MediaArtifactRecord, MemoryRecord, MemoryStatus, MessageRecord, MessageRole, NewAudit,
    NewSecretRecord, OrganizationRecord, PageRecord, PolicyLockStateRecord, PolicyRuleRecord,
    ProposalKind, ProposalRecord, ProposalState, ProviderConnectionRecord, ProviderZdrPolicyRecord,
    ReceiptRecord, RetentionPolicyRecord, RoutineAutonomy, RoutineCatchup, RoutineFireRecord,
    RoutineFireState, RoutineRecord, RunRecord, RunState, RunStepRecord, SandboxDeviceRecord,
    SandboxHostRecord, SandboxRecord, SecretGrantRecord, SecretMetadataRecord, SessionNoteKind,
    SessionNoteRecord, SessionRecord, SkillRecord, SkillVersionRecord, SttModelRecord,
    SubjectKeyRecord, SurfaceEnablementRecord, TeachRecordingRecord, TokenMapRecord,
    TrustRootRecord, UpdateChannel, UpdateStateRecord, UsageRecord, UsageTotals,
    WebhookDeliveryRecord,
};

pub const CORE_CRATE: &str = uggla_core::CRATE_NAME;

#[async_trait]
pub trait Store: Send + Sync {
    async fn scope(&self, org: OrgId) -> Result<Box<dyn OrgScope>, StoreError>;
    async fn migrate(&self) -> Result<(), StoreError>;
    async fn health(&self) -> Result<(), StoreError>;
    async fn ensure_org(
        &self,
        org: OrgId,
        residency: OrgResidency,
    ) -> Result<OrganizationRecord, StoreError>;
    async fn list_org_ids(&self) -> Result<Vec<OrgId>, StoreError>;
}

pub trait OrgScope: Send + Sync {
    fn org_id(&self) -> OrgId;
    fn seal_interim(&self, plaintext: &[u8]) -> Result<Vec<u8>, StoreError>;
    fn unseal_interim(&self, ciphertext: &[u8]) -> Result<Zeroizing<Vec<u8>>, StoreError>;
    fn subject_keys(&self) -> &dyn SubjectKeyRepo;
    fn provider_policies(&self) -> &dyn ProviderPolicyRepo;
    fn retention(&self) -> &dyn RetentionRepo;
    fn audit(&self) -> &dyn AuditRepo;
    fn bots(&self) -> &dyn BotRepo;
    fn sandboxes(&self) -> &dyn SandboxRepo;
    fn sessions(&self) -> &dyn SessionRepo;
    fn messages(&self) -> &dyn MessageRepo;
    fn runs(&self) -> &dyn RunRepo;
    fn steps(&self) -> &dyn StepRepo;
    fn provider_connections(&self) -> &dyn ProviderConnectionRepo;
    fn usage(&self) -> &dyn UsageRepo;
    fn leases(&self) -> &dyn LeaseRepo;
    fn dek_envelopes(&self) -> &dyn DekEnvelopeRepo;
    fn secrets(&self) -> &dyn SecretRepo;
    fn secret_grants(&self) -> &dyn SecretGrantRepo;
    fn policy_rules(&self) -> &dyn PolicyRuleRepo;
    fn approvals(&self) -> &dyn ApprovalRepo;
    fn token_maps(&self) -> &dyn TokenMapRepo;
    fn budgets(&self) -> &dyn BudgetRepo;
    fn erasures(&self) -> &dyn ErasureRepo;
    fn media_artifacts(&self) -> &dyn MediaArtifactRepo;
    fn connectors_catalog(&self) -> &dyn ConnectorCatalogRepo;
    fn connector_installs(&self) -> &dyn ConnectorInstallRepo;
    fn connector_grants(&self) -> &dyn ConnectorGrantRepo;
    fn routines(&self) -> &dyn RoutineRepo;
    fn memories(&self) -> &dyn MemoryRepo;
    fn skills(&self) -> &dyn SkillRepo;
    fn receipts(&self) -> &dyn ReceiptRepo;
    fn events(&self) -> &dyn EventRepo;
    fn proposals(&self) -> &dyn ProposalRepo;
    fn desktop(&self) -> &dyn DesktopRepo;
    fn background_tasks(&self) -> &dyn BackgroundTaskRepo;
    fn pages(&self) -> &dyn PageRepo;
    fn computer(&self) -> &dyn ComputerRepo;
    fn session_notes(&self) -> &dyn SessionNoteRepo;
    fn run_pauses(&self) -> &dyn RunPauseRepo;
    fn loop_docs(&self) -> &dyn LoopDocRepo;
    fn extra_surfaces(&self) -> &dyn ExtraSurfacesRepo;
}

#[async_trait]
pub trait SubjectKeyRepo: Send + Sync {
    async fn upsert(&self, record: SubjectKeyRecord) -> Result<(), StoreError>;
    async fn get(&self, subject_id: SubjectId) -> Result<Option<SubjectKeyRecord>, StoreError>;
    async fn list(&self) -> Result<Vec<SubjectKeyRecord>, StoreError>;
    async fn delete(&self, subject_id: SubjectId) -> Result<bool, StoreError>;
}

#[async_trait]
pub trait ProviderPolicyRepo: Send + Sync {
    async fn upsert(&self, record: ProviderZdrPolicyRecord) -> Result<(), StoreError>;
    async fn get(&self, provider_id: &str) -> Result<Option<ProviderZdrPolicyRecord>, StoreError>;
    async fn list(&self) -> Result<Vec<ProviderZdrPolicyRecord>, StoreError>;
    async fn delete(&self, provider_id: &str) -> Result<bool, StoreError>;
}

#[async_trait]
pub trait RetentionRepo: Send + Sync {
    async fn upsert(&self, record: RetentionPolicyRecord) -> Result<(), StoreError>;
    async fn get(&self, resource_kind: &str) -> Result<Option<RetentionPolicyRecord>, StoreError>;
    async fn list(&self) -> Result<Vec<RetentionPolicyRecord>, StoreError>;
    async fn delete(&self, resource_kind: &str) -> Result<bool, StoreError>;
}

#[async_trait]
pub trait AuditRepo: Send + Sync {
    async fn append(&self, entry: NewAudit) -> Result<AuditRow, StoreError>;
    async fn get_by_seq(&self, seq: u64) -> Result<Option<AuditRow>, StoreError>;
    async fn list_from(&self, from_seq: u64) -> Result<Vec<AuditRow>, StoreError>;
    async fn verify(&self, from_seq: u64) -> Result<ChainReport, StoreError>;
    async fn rotate_chain_key(&self) -> Result<u32, StoreError>;
    async fn chain_key_versions(&self) -> Result<Vec<u32>, StoreError>;
    /// Returns this org's secret `payload_hmac` salt (see [`audit::derive_payload_salt`]).
    async fn payload_salt(&self) -> Result<Zeroizing<[u8; 32]>, StoreError>;
}

#[async_trait]
pub trait BotRepo: Send + Sync {
    async fn upsert(&self, record: BotRecord) -> Result<(), StoreError>;
    async fn get(&self, bot_id: Uuid) -> Result<Option<BotRecord>, StoreError>;
    async fn list(&self, include_archived: bool) -> Result<Vec<BotRecord>, StoreError>;
    async fn set_state(&self, bot_id: Uuid, state: BotState) -> Result<bool, StoreError>;
}

#[async_trait]
pub trait SandboxRepo: Send + Sync {
    async fn upsert(&self, record: SandboxRecord) -> Result<(), StoreError>;
    async fn get(&self, sandbox_id: SandboxId) -> Result<Option<SandboxRecord>, StoreError>;
    async fn list_by_bot(&self, bot_id: Uuid) -> Result<Vec<SandboxRecord>, StoreError>;
}

#[async_trait]
pub trait SessionRepo: Send + Sync {
    async fn create(&self, record: SessionRecord) -> Result<(), StoreError>;
    async fn get(&self, session_id: Uuid) -> Result<Option<SessionRecord>, StoreError>;
    async fn list_by_bot(
        &self,
        bot_id: Uuid,
        limit: u32,
        offset: u32,
    ) -> Result<Vec<SessionRecord>, StoreError>;
    /// Deletes a conversation: it and its messages are tombstoned, the same mark the erasure
    /// pipeline compacts, so `get` and `list_by_bot` stop returning it. Runs, receipts and the
    /// audit log are kept. Returns `false` when there is no such conversation, or it is already
    /// deleted.
    async fn delete(&self, session_id: Uuid) -> Result<bool, StoreError>;
}

#[async_trait]
pub trait MessageRepo: Send + Sync {
    async fn append(
        &self,
        session_id: Uuid,
        subject_id: SubjectId,
        role: MessageRole,
        content_enc: Vec<u8>,
        content_key_ref: &str,
        tainted: bool,
    ) -> Result<MessageRecord, StoreError>;
    async fn list_paginated(
        &self,
        session_id: Uuid,
        after_seq: u64,
        limit: u32,
    ) -> Result<Vec<MessageRecord>, StoreError>;
}

/// The closing reply of a run, sealed, for [`RunRepo::complete`].
#[derive(Debug, Clone)]
pub struct NewReply {
    pub session_id: Uuid,
    pub subject_id: SubjectId,
    pub content_enc: Vec<u8>,
    pub content_key_ref: String,
}

#[async_trait]
pub trait RunRepo: Send + Sync {
    async fn create(&self, record: RunRecord) -> Result<(), StoreError>;
    async fn get(&self, run_id: Uuid) -> Result<Option<RunRecord>, StoreError>;
    async fn claim_next(
        &self,
        worker_id: &str,
        now: DateTime<Utc>,
        lease_ttl_secs: i64,
    ) -> Result<Option<RunRecord>, StoreError>;
    /// How often [`Self::claim_next`] took this run over from an executor that died, without the
    /// run finishing another step in between.
    async fn recoveries(&self, run_id: Uuid) -> Result<u32, StoreError>;
    /// Takes or renews the execution lease on an unfinished run. Returns `false` when
    /// another executor holds a lease that has not expired.
    async fn claim(
        &self,
        run_id: Uuid,
        worker_id: &str,
        now: DateTime<Utc>,
        lease_ttl_secs: i64,
    ) -> Result<bool, StoreError>;
    async fn update_state(
        &self,
        run_id: Uuid,
        state: RunState,
        tainted: bool,
        finished_at: Option<DateTime<Utc>>,
    ) -> Result<bool, StoreError>;
    /// Ends a run as completed and adds `reply` to its conversation, both or neither. `false`,
    /// with nothing stored, when a person stopped the run first.
    async fn complete(
        &self,
        run_id: Uuid,
        reply: Option<NewReply>,
        tainted: bool,
        finished_at: DateTime<Utc>,
    ) -> Result<bool, StoreError>;
    /// Marks a run cancelled. `false`, with nothing changed, when it had already ended.
    async fn cancel(&self, run_id: Uuid, finished_at: DateTime<Utc>) -> Result<bool, StoreError>;
    async fn list_by_session(&self, session_id: Uuid) -> Result<Vec<RunRecord>, StoreError>;
}

#[async_trait]
pub trait StepRepo: Send + Sync {
    async fn record_intent(&self, step: RunStepRecord) -> Result<(), StoreError>;
    async fn record_result(
        &self,
        run_id: Uuid,
        step_no: u32,
        result_enc: Vec<u8>,
        finished_at: DateTime<Utc>,
    ) -> Result<(), StoreError>;
    /// Notes that a step with no result yet was started again. A finished step is left alone.
    async fn restart_step(
        &self,
        run_id: Uuid,
        step_no: u32,
        started_at: DateTime<Utc>,
    ) -> Result<(), StoreError>;
    /// Forgets a step that has no result, so it can be taken again from the start. `false` when
    /// there is none, or it is finished.
    async fn discard_open_step(&self, run_id: Uuid, step_no: u32) -> Result<bool, StoreError>;
    async fn list_steps(&self, run_id: Uuid) -> Result<Vec<RunStepRecord>, StoreError>;
}

#[async_trait]
pub trait ProviderConnectionRepo: Send + Sync {
    async fn upsert_encrypted(
        &self,
        id: Uuid,
        provider: &str,
        base_url: Option<&str>,
        api_key: Option<&SecretString>,
        key_ref: &str,
        label: Option<&str>,
    ) -> Result<ProviderConnectionRecord, StoreError>;
    async fn get_decrypted(
        &self,
        id: Uuid,
    ) -> Result<Option<(ProviderConnectionRecord, Option<Zeroizing<String>>)>, StoreError>;
    async fn list(&self) -> Result<Vec<ProviderConnectionRecord>, StoreError>;
    async fn delete(&self, id: Uuid) -> Result<bool, StoreError>;
}

#[async_trait]
pub trait UsageRepo: Send + Sync {
    async fn record(&self, record: UsageRecord) -> Result<(), StoreError>;
    async fn list_by_run(&self, run_id: Uuid) -> Result<Vec<UsageRecord>, StoreError>;
    /// The org's newest `limit` records, oldest first.
    async fn list_org(&self, limit: u32) -> Result<Vec<UsageRecord>, StoreError>;
    /// Count and cost of all the org's records, summed by the database rather than from a capped
    /// `list_org`.
    async fn totals(&self) -> Result<UsageTotals, StoreError>;
}

#[async_trait]
pub trait LeaseRepo: Send + Sync {
    async fn try_acquire(
        &self,
        sandbox_id: SandboxId,
        holder_subject: SubjectId,
        now: DateTime<Utc>,
        ttl_secs: i64,
    ) -> Result<ControlLeaseRecord, StoreError>;
    async fn heartbeat(
        &self,
        lease_id: Uuid,
        holder_subject: SubjectId,
        now: DateTime<Utc>,
        ttl_secs: i64,
    ) -> Result<ControlLeaseRecord, StoreError>;
    async fn release(
        &self,
        lease_id: Uuid,
        holder_subject: SubjectId,
        reason: &str,
        now: DateTime<Utc>,
    ) -> Result<bool, StoreError>;
    async fn active_for_sandbox(
        &self,
        sandbox_id: SandboxId,
        now: DateTime<Utc>,
    ) -> Result<Option<ControlLeaseRecord>, StoreError>;
}

#[async_trait]
pub trait DekEnvelopeRepo: Send + Sync {
    async fn upsert(&self, record: DekEnvelopeRecord) -> Result<(), StoreError>;
    async fn get(&self, key_id: Uuid) -> Result<Option<DekEnvelopeRecord>, StoreError>;
    async fn get_active_for_scope(
        &self,
        scope: &str,
        subject_id: Option<SubjectId>,
    ) -> Result<Option<DekEnvelopeRecord>, StoreError>;
    async fn list_by_subject(
        &self,
        subject_id: SubjectId,
    ) -> Result<Vec<DekEnvelopeRecord>, StoreError>;
    async fn shred_subject_keys(
        &self,
        subject_id: SubjectId,
        now: DateTime<Utc>,
    ) -> Result<Vec<Uuid>, StoreError>;
    async fn delete_resurrected_dek(
        &self,
        key_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<bool, StoreError>;
}

#[async_trait]
pub trait SecretRepo: Send + Sync {
    async fn put_sealed(&self, record: NewSecretRecord)
    -> Result<SecretMetadataRecord, StoreError>;
    async fn get_by_handle(&self, handle: &str)
    -> Result<Option<SecretMetadataRecord>, StoreError>;
    async fn get(&self, id: Uuid) -> Result<Option<SecretMetadataRecord>, StoreError>;
    async fn list(&self) -> Result<Vec<SecretMetadataRecord>, StoreError>;
    /// Metadata of the secrets `bot_id` holds an active (not revoked) grant for, by handle.
    /// Never returns ciphertext: the record type has no value field.
    async fn list_granted_to_bot(
        &self,
        bot_id: Uuid,
    ) -> Result<Vec<SecretMetadataRecord>, StoreError>;
    async fn delete(&self, id: Uuid) -> Result<bool, StoreError>;
    async fn release_for_fill_ciphertext(
        &self,
        handle: &str,
        bot_id: Uuid,
    ) -> Result<Option<(SecretMetadataRecord, Vec<u8>)>, StoreError>;
    async fn get_sealed_by_id(
        &self,
        id: Uuid,
    ) -> Result<Option<(SecretMetadataRecord, Vec<u8>)>, StoreError>;
}

#[async_trait]
pub trait SecretGrantRepo: Send + Sync {
    async fn grant(&self, record: SecretGrantRecord) -> Result<(), StoreError>;
    async fn get_active(
        &self,
        secret_id: Uuid,
        bot_id: Uuid,
    ) -> Result<Option<SecretGrantRecord>, StoreError>;
    async fn list_for_secret(&self, secret_id: Uuid) -> Result<Vec<SecretGrantRecord>, StoreError>;
    async fn revoke(&self, grant_id: Uuid, now: DateTime<Utc>) -> Result<bool, StoreError>;
}

#[async_trait]
pub trait PolicyRuleRepo: Send + Sync {
    async fn upsert(&self, record: PolicyRuleRecord) -> Result<(), StoreError>;
    async fn list_applicable(
        &self,
        bot_id: Option<Uuid>,
        now: DateTime<Utc>,
    ) -> Result<Vec<PolicyRuleRecord>, StoreError>;
    async fn list(&self) -> Result<Vec<PolicyRuleRecord>, StoreError>;
    async fn delete(&self, id: Uuid) -> Result<bool, StoreError>;
}

#[async_trait]
pub trait ApprovalRepo: Send + Sync {
    async fn create(&self, record: ApprovalRecord) -> Result<(), StoreError>;
    async fn get(&self, id: Uuid) -> Result<Option<ApprovalRecord>, StoreError>;
    async fn list_pending(&self) -> Result<Vec<ApprovalRecord>, StoreError>;
    async fn list_by_run(&self, run_id: Uuid) -> Result<Vec<ApprovalRecord>, StoreError>;
    /// Approvals decided at or after `since`, newest first, at most `limit` (policy suggestions).
    async fn list_decided_since(
        &self,
        since: DateTime<Utc>,
        limit: u32,
    ) -> Result<Vec<ApprovalRecord>, StoreError>;
    #[allow(clippy::too_many_arguments)]
    async fn decide(
        &self,
        id: Uuid,
        state: &str,
        decided_by: SubjectId,
        decided_at: DateTime<Utc>,
        decision_scope: &str,
        decision_sig: &[u8],
        expected_request_hash: &[u8; 32],
    ) -> Result<ApprovalRecord, StoreError>;
    async fn expire_overdue(&self, now: DateTime<Utc>) -> Result<u64, StoreError>;
}

#[async_trait]
pub trait TokenMapRepo: Send + Sync {
    async fn upsert(&self, record: TokenMapRecord) -> Result<(), StoreError>;
    async fn get(&self, run_id: Uuid) -> Result<Option<TokenMapRecord>, StoreError>;
    async fn purge_expired(&self, now: DateTime<Utc>) -> Result<u64, StoreError>;
}

#[async_trait]
pub trait BudgetRepo: Send + Sync {
    async fn upsert(&self, record: BudgetRecord) -> Result<(), StoreError>;
    async fn get(&self, id: Uuid) -> Result<Option<BudgetRecord>, StoreError>;
    async fn list(&self) -> Result<Vec<BudgetRecord>, StoreError>;
    async fn reserve(
        &self,
        budget_id: Uuid,
        run_id: Uuid,
        reservation_id: Uuid,
        amount_micro_eur: i64,
        now: DateTime<Utc>,
    ) -> Result<BudgetReservationRecord, StoreError>;
    /// Like [`Self::reserve`], but goes through even when it passes the cap.
    async fn reserve_over_cap(
        &self,
        budget_id: Uuid,
        run_id: Uuid,
        reservation_id: Uuid,
        amount_micro_eur: i64,
        now: DateTime<Utc>,
    ) -> Result<BudgetReservationRecord, StoreError>;
    async fn settle(
        &self,
        reservation_id: Uuid,
        actual_micro_eur: i64,
    ) -> Result<BudgetReservationRecord, StoreError>;
    async fn release(&self, reservation_id: Uuid) -> Result<BudgetReservationRecord, StoreError>;
    async fn list_reservations(
        &self,
        budget_id: Uuid,
    ) -> Result<Vec<BudgetReservationRecord>, StoreError>;
}

#[async_trait]
pub trait ErasureRepo: Send + Sync {
    async fn create(&self, record: ErasureRequestRecord) -> Result<(), StoreError>;
    async fn get(&self, id: Uuid) -> Result<Option<ErasureRequestRecord>, StoreError>;
    async fn update_state(
        &self,
        id: Uuid,
        state: &str,
        tombstone_key: Option<&str>,
        completed_at: Option<DateTime<Utc>>,
    ) -> Result<bool, StoreError>;
    async fn list_incomplete(&self) -> Result<Vec<ErasureRequestRecord>, StoreError>;
    async fn mark_subject_tombstoned(
        &self,
        subject_id: SubjectId,
    ) -> Result<(u64, u64, u64), StoreError>;
    async fn compact_tombstoned(
        &self,
        subject_id: SubjectId,
        batch_limit: u32,
    ) -> Result<u64, StoreError>;
}

#[async_trait]
pub trait MediaArtifactRepo: Send + Sync {
    async fn insert(&self, record: MediaArtifactRecord) -> Result<(), StoreError>;
    async fn list_expired(
        &self,
        resource_kind: &str,
        cutoff: DateTime<Utc>,
        limit: u32,
    ) -> Result<Vec<MediaArtifactRecord>, StoreError>;
    async fn delete_by_ids(&self, ids: &[Uuid]) -> Result<u64, StoreError>;
}

#[async_trait]
pub trait ConnectorCatalogRepo: Send + Sync {
    async fn upsert_listing(&self, record: ConnectorListingRecord) -> Result<(), StoreError>;
    async fn get_listing(&self, id: Uuid) -> Result<Option<ConnectorListingRecord>, StoreError>;
    async fn get_listing_by_version(
        &self,
        connector_id: &str,
        version: &str,
    ) -> Result<Option<ConnectorListingRecord>, StoreError>;
    async fn list_listings(
        &self,
        connector_id: Option<&str>,
    ) -> Result<Vec<ConnectorListingRecord>, StoreError>;
    async fn upsert_trust_root(&self, record: TrustRootRecord) -> Result<(), StoreError>;
    async fn list_trust_roots(
        &self,
        include_revoked: bool,
    ) -> Result<Vec<TrustRootRecord>, StoreError>;
    async fn revoke_trust_root(&self, id: Uuid, now: DateTime<Utc>) -> Result<bool, StoreError>;
}

#[async_trait]
pub trait ConnectorInstallRepo: Send + Sync {
    async fn install(&self, record: ConnectorInstallRecord) -> Result<(), StoreError>;
    async fn get_install(&self, id: Uuid) -> Result<Option<ConnectorInstallRecord>, StoreError>;
    async fn get_install_by_listing(
        &self,
        listing_id: Uuid,
    ) -> Result<Option<ConnectorInstallRecord>, StoreError>;
    async fn list_installs(&self) -> Result<Vec<ConnectorInstallRecord>, StoreError>;
    async fn update_install_state(
        &self,
        id: Uuid,
        state: ConnectorInstallState,
        token_secret_id: Option<Uuid>,
    ) -> Result<bool, StoreError>;
    async fn update_pinned_listing(
        &self,
        id: Uuid,
        listing_id: Uuid,
        pinned_digest: [u8; 32],
        trust: ConnectorTrust,
    ) -> Result<bool, StoreError>;
    async fn upsert_tool_risks(
        &self,
        records: Vec<ConnectorToolRiskRecord>,
    ) -> Result<(), StoreError>;
    async fn list_tool_risks(
        &self,
        install_id: Uuid,
    ) -> Result<Vec<ConnectorToolRiskRecord>, StoreError>;
    async fn upsert_rate_state(&self, record: ConnectorRateStateRecord) -> Result<(), StoreError>;
    async fn get_rate_state(
        &self,
        install_id: Uuid,
        tool: &str,
    ) -> Result<Option<ConnectorRateStateRecord>, StoreError>;
}

#[async_trait]
pub trait ConnectorGrantRepo: Send + Sync {
    async fn grant(&self, record: ConnectorGrantRecord) -> Result<(), StoreError>;
    async fn revoke(&self, grant_id: Uuid, now: DateTime<Utc>) -> Result<bool, StoreError>;
    async fn list_grants_for_bot(
        &self,
        bot_id: Uuid,
    ) -> Result<Vec<ConnectorGrantRecord>, StoreError>;
    async fn list_grants_for_install(
        &self,
        install_id: Uuid,
    ) -> Result<Vec<ConnectorGrantRecord>, StoreError>;
    async fn is_tool_granted(
        &self,
        install_id: Uuid,
        bot_id: Uuid,
        tool: &str,
    ) -> Result<bool, StoreError>;
}

/// What [`RoutineRepo::delete`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoutineDeletion {
    Deleted,
    NotFound,
    /// A run is being started or has not finished. It reads the routine for its limits and its
    /// receipt, so the routine stays until the run ends.
    Busy,
}

#[async_trait]
pub trait RoutineRepo: Send + Sync {
    async fn upsert(&self, record: RoutineRecord) -> Result<(), StoreError>;
    async fn get(&self, id: Uuid) -> Result<Option<RoutineRecord>, StoreError>;
    async fn list(&self, enabled_only: bool) -> Result<Vec<RoutineRecord>, StoreError>;
    async fn set_enabled(&self, id: Uuid, enabled: bool) -> Result<bool, StoreError>;
    /// Deletes the routine with its fires, webhook deliveries and event subscriptions, unless a
    /// run of it is under way. Runs, receipts and audit entries stay.
    async fn delete(&self, id: Uuid, now: DateTime<Utc>) -> Result<RoutineDeletion, StoreError>;
    /// Inserts `(routine_id, due_at)` exactly once. Returns `Ok(true)` if inserted,
    /// `Ok(false)` on duplicate primary key.
    async fn record_fire(&self, fire: RoutineFireRecord) -> Result<bool, StoreError>;
    /// Claims the next due pending or retry-ready fire with lease TTL (`SKIP LOCKED` in PG;
    /// transactional claim in SQLite).
    async fn claim_next_fire(
        &self,
        worker_id: &str,
        now: DateTime<Utc>,
        lease_ttl_secs: i64,
    ) -> Result<Option<RoutineFireRecord>, StoreError>;
    async fn mark_fire_started(
        &self,
        routine_id: Uuid,
        due_at: DateTime<Utc>,
        worker_id: &str,
        run_id: Uuid,
    ) -> Result<bool, StoreError>;
    async fn schedule_fire_retry(
        &self,
        routine_id: Uuid,
        due_at: DateTime<Utc>,
        worker_id: &str,
        next_attempt: i32,
        next_attempt_at: DateTime<Utc>,
    ) -> Result<bool, StoreError>;
    async fn mark_fire_skipped(
        &self,
        routine_id: Uuid,
        due_at: DateTime<Utc>,
    ) -> Result<bool, StoreError>;
    async fn mark_fire_failed(
        &self,
        routine_id: Uuid,
        due_at: DateTime<Utc>,
        attempt: i32,
    ) -> Result<bool, StoreError>;
    async fn list_fires(&self, routine_id: Uuid) -> Result<Vec<RoutineFireRecord>, StoreError>;
    async fn count_active_runs_for_routine(&self, routine_id: Uuid) -> Result<u64, StoreError>;
    /// The fire that started `run_id`, if the run belongs to a routine.
    async fn get_fire_by_run(&self, run_id: Uuid) -> Result<Option<RoutineFireRecord>, StoreError>;
    /// Started fires whose run is now in `state`, oldest first.
    async fn list_fires_by_run_state(
        &self,
        state: RunState,
    ) -> Result<Vec<RoutineFireRecord>, StoreError>;
    /// The latest due time recorded for a routine, where the cron schedule resumes from.
    async fn latest_fire_due(&self, routine_id: Uuid) -> Result<Option<DateTime<Utc>>, StoreError>;
    /// Records `(routine_id, idempotency_key)`. Returns `Ok(true)` if first delivery,
    /// `Ok(false)` if already seen.
    async fn record_webhook_delivery(
        &self,
        routine_id: Uuid,
        idempotency_key: &str,
        received_at: DateTime<Utc>,
    ) -> Result<bool, StoreError>;
}

#[async_trait]
pub trait MemoryRepo: Send + Sync {
    async fn insert(&self, record: MemoryRecord) -> Result<(), StoreError>;
    async fn get(&self, id: Uuid) -> Result<Option<MemoryRecord>, StoreError>;
    async fn list_by_bot(
        &self,
        bot_id: Uuid,
        status: Option<MemoryStatus>,
    ) -> Result<Vec<MemoryRecord>, StoreError>;
    async fn promote_pending(&self, id: Uuid) -> Result<bool, StoreError>;
    async fn update_content(
        &self,
        id: Uuid,
        content_enc: Vec<u8>,
        embedding: Option<Vec<u8>>,
        expected_version: i32,
    ) -> Result<bool, StoreError>;
    async fn supersede(&self, id: Uuid) -> Result<bool, StoreError>;
    async fn mark_deleted(&self, id: Uuid) -> Result<bool, StoreError>;
    async fn tombstone_by_subject(&self, subject_id: SubjectId) -> Result<u64, StoreError>;
}

#[async_trait]
pub trait SkillRepo: Send + Sync {
    async fn create_or_get_skill(&self, id: Uuid, name: &str) -> Result<SkillRecord, StoreError>;
    async fn get_skill_by_name(&self, name: &str) -> Result<Option<SkillRecord>, StoreError>;
    async fn list_skills(&self) -> Result<Vec<SkillRecord>, StoreError>;
    async fn publish_version(&self, version: SkillVersionRecord) -> Result<(), StoreError>;
    async fn get_version(&self, id: Uuid) -> Result<Option<SkillVersionRecord>, StoreError>;
    async fn list_versions(&self, skill_id: Uuid) -> Result<Vec<SkillVersionRecord>, StoreError>;
    async fn allow_bot_skill(&self, allow: BotSkillAllowRecord) -> Result<(), StoreError>;
    async fn revoke_bot_skill(&self, bot_id: Uuid, skill_id: Uuid) -> Result<bool, StoreError>;
    async fn list_bot_allowed_skills(
        &self,
        bot_id: Uuid,
    ) -> Result<Vec<BotSkillAllowRecord>, StoreError>;
}

#[async_trait]
pub trait ReceiptRepo: Send + Sync {
    async fn insert(&self, record: ReceiptRecord) -> Result<(), StoreError>;
    async fn get_by_run(&self, run_id: Uuid) -> Result<Option<ReceiptRecord>, StoreError>;
    async fn list(&self) -> Result<Vec<ReceiptRecord>, StoreError>;
}

#[async_trait]
pub trait EventRepo: Send + Sync {
    async fn upsert_subscription(&self, sub: EventSubscriptionRecord) -> Result<(), StoreError>;
    async fn get_subscription(
        &self,
        id: Uuid,
    ) -> Result<Option<EventSubscriptionRecord>, StoreError>;
    async fn list_subscriptions(
        &self,
        enabled_only: bool,
    ) -> Result<Vec<EventSubscriptionRecord>, StoreError>;
    async fn update_cursor(
        &self,
        subscription_id: Uuid,
        cursor: Option<&str>,
    ) -> Result<bool, StoreError>;
    async fn record_delivery(&self, delivery: EventDeliveryRecord) -> Result<bool, StoreError>;
    async fn has_delivery(&self, subscription_id: Uuid, event_id: &str)
    -> Result<bool, StoreError>;
    async fn count_started_since(
        &self,
        subscription_id: Uuid,
        since: DateTime<Utc>,
    ) -> Result<u64, StoreError>;
    async fn list_deliveries(
        &self,
        subscription_id: Uuid,
        since: Option<DateTime<Utc>>,
    ) -> Result<Vec<EventDeliveryRecord>, StoreError>;
}

#[async_trait]
pub trait ProposalRepo: Send + Sync {
    async fn create_proposal(&self, proposal: ProposalRecord) -> Result<(), StoreError>;
    async fn get_proposal(&self, id: Uuid) -> Result<Option<ProposalRecord>, StoreError>;
    async fn list_proposals(
        &self,
        kind: Option<ProposalKind>,
        state: Option<ProposalState>,
    ) -> Result<Vec<ProposalRecord>, StoreError>;
    async fn decide_proposal(
        &self,
        id: Uuid,
        state: ProposalState,
        decided_by: SubjectId,
        decided_at: DateTime<Utc>,
    ) -> Result<bool, StoreError>;
    async fn create_teach_recording(&self, rec: TeachRecordingRecord) -> Result<(), StoreError>;
    async fn get_teach_recording(
        &self,
        id: Uuid,
    ) -> Result<Option<TeachRecordingRecord>, StoreError>;
    async fn purge_expired_teach_recordings(&self, now: DateTime<Utc>) -> Result<u64, StoreError>;
}

#[async_trait]
pub trait BackgroundTaskRepo: Send + Sync {
    async fn insert(&self, rec: BackgroundTaskRecord) -> Result<(), StoreError>;
    async fn get(&self, run_id: Uuid) -> Result<Option<BackgroundTaskRecord>, StoreError>;
    /// Tasks started from one conversation, oldest first.
    async fn list_by_parent(
        &self,
        parent_session_id: Uuid,
    ) -> Result<Vec<BackgroundTaskRecord>, StoreError>;
    /// Sessions that belong to tasks and so are not conversations of their own.
    async fn task_session_ids(&self) -> Result<Vec<Uuid>, StoreError>;
    /// Returns `true` for the one caller that gets to report the outcome.
    async fn mark_reported(&self, run_id: Uuid, at: DateTime<Utc>) -> Result<bool, StoreError>;
}

/// A long conversation's rolling summary and its notes (spec 017).
#[async_trait]
pub trait SessionNoteRepo: Send + Sync {
    /// Writes the summary or the notes of a conversation, replacing what was there.
    async fn upsert(&self, rec: SessionNoteRecord) -> Result<(), StoreError>;
    async fn get(
        &self,
        session_id: Uuid,
        kind: SessionNoteKind,
    ) -> Result<Option<SessionNoteRecord>, StoreError>;
}

/// Small per-loop state documents (spec 018), keyed by (`kind`, `id`) within the org.
#[async_trait]
pub trait LoopDocRepo: Send + Sync {
    /// Writes the document, replacing one with the same kind and id.
    async fn put(&self, rec: LoopDocRecord) -> Result<(), StoreError>;
    async fn get(&self, kind: &str, id: Uuid) -> Result<Option<LoopDocRecord>, StoreError>;
    /// Documents of one kind, most recently updated first, at most `limit`.
    async fn list(&self, kind: &str, limit: u32) -> Result<Vec<LoopDocRecord>, StoreError>;
    /// Returns `true` when a document was removed.
    async fn delete(&self, kind: &str, id: Uuid) -> Result<bool, StoreError>;
}

/// Runs the user paused (spec 017). A paused run stops at its next step and recovery leaves
/// it alone until it is resumed.
#[async_trait]
pub trait RunPauseRepo: Send + Sync {
    /// Returns `true` when the run was not already paused.
    async fn pause(&self, run_id: Uuid, at: DateTime<Utc>) -> Result<bool, StoreError>;
    /// Returns `true` when the run was paused.
    async fn resume(&self, run_id: Uuid) -> Result<bool, StoreError>;
    async fn is_paused(&self, run_id: Uuid) -> Result<bool, StoreError>;
}

#[async_trait]
pub trait PageRepo: Send + Sync {
    /// Writes the page at (`bot_id`, `slug`): a new one at version 1, or new content for the one
    /// there, one version higher. Returns what is stored.
    async fn upsert(&self, rec: PageRecord) -> Result<PageRecord, StoreError>;
    async fn get(&self, id: Uuid) -> Result<Option<PageRecord>, StoreError>;
    async fn get_by_slug(&self, bot_id: Uuid, slug: &str)
    -> Result<Option<PageRecord>, StoreError>;
    /// Newest first. `bot_id` limits the list to one bot's pages.
    async fn list(&self, bot_id: Option<Uuid>) -> Result<Vec<PageRecord>, StoreError>;
    async fn delete(&self, id: Uuid) -> Result<bool, StoreError>;
}

#[async_trait]
pub trait DesktopRepo: Send + Sync {
    async fn upsert_guest_image(&self, rec: GuestImageRecord) -> Result<(), StoreError>;
    async fn get_guest_image(
        &self,
        os: GuestOs,
        version: &str,
        format: GuestFormat,
    ) -> Result<Option<GuestImageRecord>, StoreError>;
    async fn list_guest_images(&self) -> Result<Vec<GuestImageRecord>, StoreError>;
    async fn set_app_setting(&self, key: &str, value: serde_json::Value) -> Result<(), StoreError>;
    async fn get_app_setting(&self, key: &str) -> Result<Option<AppSettingRecord>, StoreError>;
    async fn list_app_settings(&self) -> Result<Vec<AppSettingRecord>, StoreError>;
    async fn upsert_policy_lock(&self, rec: PolicyLockStateRecord) -> Result<(), StoreError>;
    async fn get_policy_lock(&self) -> Result<Option<PolicyLockStateRecord>, StoreError>;
    async fn upsert_stt_model(&self, rec: SttModelRecord) -> Result<(), StoreError>;
    async fn get_stt_model(&self, id: &str) -> Result<Option<SttModelRecord>, StoreError>;
    async fn list_stt_models(&self) -> Result<Vec<SttModelRecord>, StoreError>;
    async fn record_import_session(&self, rec: ImportSessionRecord) -> Result<(), StoreError>;
    async fn list_import_sessions(&self) -> Result<Vec<ImportSessionRecord>, StoreError>;
    async fn upsert_update_state(&self, rec: UpdateStateRecord) -> Result<(), StoreError>;
    async fn get_update_state(&self) -> Result<Option<UpdateStateRecord>, StoreError>;
}

#[async_trait]
pub trait ComputerRepo: Send + Sync {
    async fn upsert_browser_profile(&self, rec: BrowserProfileRecord) -> Result<(), StoreError>;
    async fn get_browser_profile(
        &self,
        bot_id: Uuid,
    ) -> Result<Option<BrowserProfileRecord>, StoreError>;
    async fn delete_browser_profile(&self, bot_id: Uuid) -> Result<bool, StoreError>;

    async fn create_help_request(&self, rec: HelpRequestRecord) -> Result<(), StoreError>;
    async fn get_help_request(&self, id: Uuid) -> Result<Option<HelpRequestRecord>, StoreError>;
    async fn list_help_requests_for_run(
        &self,
        run_id: Uuid,
    ) -> Result<Vec<HelpRequestRecord>, StoreError>;
    async fn transition_help_request(
        &self,
        id: Uuid,
        from: HelpRequestState,
        to: HelpRequestState,
    ) -> Result<bool, StoreError>;

    async fn record_bot_file(&self, rec: BotFileRecord) -> Result<(), StoreError>;
    async fn get_bot_file(&self, id: Uuid) -> Result<Option<BotFileRecord>, StoreError>;
    async fn list_bot_files(&self, bot_id: Uuid) -> Result<Vec<BotFileRecord>, StoreError>;
    async fn delete_bot_files_for_bot(&self, bot_id: Uuid) -> Result<u64, StoreError>;

    async fn upsert_egress_rule(&self, rec: BotEgressRuleRecord) -> Result<(), StoreError>;
    async fn list_egress_rules(&self, bot_id: Uuid)
    -> Result<Vec<BotEgressRuleRecord>, StoreError>;
    async fn delete_egress_rule(&self, bot_id: Uuid, suffix: &str) -> Result<bool, StoreError>;
}

/// Extra surfaces (spec 011): GPU pools/devices, native guest metadata, Local-PC grants,
/// Chrome extension pairings, and policy-locked surface enablement.
#[async_trait]
pub trait ExtraSurfacesRepo: Send + Sync {
    async fn upsert_sandbox_host(&self, rec: SandboxHostRecord) -> Result<(), StoreError>;
    async fn get_sandbox_host(&self, id: Uuid) -> Result<Option<SandboxHostRecord>, StoreError>;

    async fn upsert_gpu_pool(&self, rec: GpuPoolRecord) -> Result<(), StoreError>;
    async fn list_gpu_pools(&self) -> Result<Vec<GpuPoolRecord>, StoreError>;

    async fn upsert_gpu_device(&self, rec: GpuDeviceRecord) -> Result<(), StoreError>;
    async fn list_gpu_devices(&self) -> Result<Vec<GpuDeviceRecord>, StoreError>;
    async fn set_gpu_device_state(
        &self,
        device_id: Uuid,
        state: GpuDeviceState,
    ) -> Result<bool, StoreError>;

    async fn assign_sandbox_device(&self, rec: SandboxDeviceRecord) -> Result<(), StoreError>;
    async fn release_sandbox_device(
        &self,
        sandbox_id: SandboxId,
        device_id: Uuid,
        released_at: DateTime<Utc>,
    ) -> Result<bool, StoreError>;
    async fn list_sandbox_devices(
        &self,
        sandbox_id: SandboxId,
    ) -> Result<Vec<SandboxDeviceRecord>, StoreError>;

    async fn set_guest_image_metadata(
        &self,
        meta: GuestImageExtraMetadata,
    ) -> Result<bool, StoreError>;
    async fn get_guest_image_metadata(
        &self,
        image_id: Uuid,
    ) -> Result<Option<GuestImageExtraMetadata>, StoreError>;

    async fn insert_local_pc_grant(&self, rec: LocalPcGrantRecord) -> Result<(), StoreError>;
    async fn list_local_pc_grants(
        &self,
        bot_id: Uuid,
    ) -> Result<Vec<LocalPcGrantRecord>, StoreError>;
    async fn revoke_local_pc_grant(
        &self,
        grant_id: Uuid,
        revoked_at: DateTime<Utc>,
    ) -> Result<bool, StoreError>;

    async fn insert_extension_pairing(&self, rec: ExtensionPairingRecord)
    -> Result<(), StoreError>;
    async fn get_extension_pairing(
        &self,
        id: Uuid,
    ) -> Result<Option<ExtensionPairingRecord>, StoreError>;
    async fn list_extension_pairings(
        &self,
        bot_id: Uuid,
    ) -> Result<Vec<ExtensionPairingRecord>, StoreError>;
    async fn revoke_extension_pairing(
        &self,
        id: Uuid,
        revoked_at: DateTime<Utc>,
    ) -> Result<bool, StoreError>;

    async fn upsert_surface_enablement(
        &self,
        rec: SurfaceEnablementRecord,
    ) -> Result<(), StoreError>;
    async fn get_surface_enablement(
        &self,
        bot_id: Uuid,
        surface: &str,
    ) -> Result<Option<SurfaceEnablementRecord>, StoreError>;
    async fn list_surface_enablements(
        &self,
        bot_id: Option<Uuid>,
    ) -> Result<Vec<SurfaceEnablementRecord>, StoreError>;
}
