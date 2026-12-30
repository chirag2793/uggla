//! Local SQLite/SQLCipher store implementation with keychain and Argon2id key derivation.

pub mod keying;
mod repo_002;
mod repo_003;
mod repo_005;
mod repo_006;
mod repo_007;
mod repo_011;
mod repo_013;
mod repo_017;
mod repo_018;
mod repo_pages;
mod repo_tasks;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use sha2::{Digest, Sha256};
use sqlx::sqlite::{SqliteConnectOptions, SqliteConnection, SqlitePoolOptions};
use sqlx::{Connection, Executor, Row, SqlitePool};
use tokio::sync::Mutex;
use uggla_core::{ActorId, LOCAL_ORG_ID, OrgId, OrgResidency, SubjectId, Waiver, ZdrStatus};
use uggla_store::audit::{self, AuditKeyWrapper, GENESIS_PREV_HASH};
use uggla_store::migrations::{self, migration_checksum};
use uggla_store::{
    ApprovalRepo, AuditRepo, AuditRow, BackgroundTaskRepo, BotRepo, BudgetRepo, ChainReport,
    ChainStatus, ComputerRepo, ConnectorCatalogRepo, ConnectorGrantRepo, ConnectorInstallRepo,
    DekEnvelopeRepo, DesktopRepo, ErasureRepo, EventRepo, LeaseRepo, MediaArtifactRepo, MemoryRepo,
    MessageRepo, NewAudit, OrgScope, OrganizationRecord, PageRepo, PolicyRuleRepo, ProposalRepo,
    ProviderConnectionRepo, ProviderPolicyRepo, ProviderZdrPolicyRecord, ReceiptRepo,
    RetentionPolicyRecord, RetentionRepo, RoutineRepo, RunRepo, SandboxRepo, SecretGrantRepo,
    SecretRepo, SessionRepo, SkillRepo, StepRepo, Store, StoreError, SubjectKeyRecord,
    SubjectKeyRepo, TokenMapRepo, UsageRepo,
};
use uuid::Uuid;
use zeroize::Zeroizing;

pub use keying::SqliteKeySource;

pub const STORE_BACKEND: &str = "sqlite";

/// How long a write waits for another one to finish before it fails with "database is locked".
/// Every commit waits for the disk, and a slow or busy disk can hold one up for seconds.
const BUSY_TIMEOUT: Duration = Duration::from_secs(30);

pub fn edition_marker() -> &'static str {
    uggla_core::CRATE_NAME
}

#[derive(Clone)]
pub struct SqliteStoreConfig {
    pub db_path: PathBuf,
    pub key_source: SqliteKeySource,
    /// Optional explicit 32-byte KEK for `org_audit_keys`. When `None`, derived from the DB key.
    pub audit_kek: Option<[u8; 32]>,
    pub max_connections: u32,
}

impl std::fmt::Debug for SqliteStoreConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SqliteStoreConfig")
            .field("db_path", &self.db_path)
            .field("key_source", &self.key_source)
            .field("audit_kek", &self.audit_kek.map(|_| "[REDACTED]"))
            .field("max_connections", &self.max_connections)
            .finish()
    }
}

pub struct SqliteStore {
    pool: SqlitePool,
    key_wrapper: Arc<AuditKeyWrapper>,
    append_lock: Arc<Mutex<()>>,
}

impl SqliteStore {
    pub async fn open(cfg: SqliteStoreConfig) -> Result<Self, StoreError> {
        let db_exists = cfg.db_path.exists()
            && std::fs::metadata(&cfg.db_path)
                .map(|m| m.len() > 0)
                .unwrap_or(false);

        let raw_key = keying::resolve_db_key(&cfg.key_source, db_exists)?;
        let kek = cfg.audit_kek.unwrap_or_else(|| derive_local_kek(&raw_key));
        let key_hex = Zeroizing::new(hex::encode(*raw_key));

        if let Some(parent) = cfg.db_path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)
                .map_err(|e| StoreError::Backend(format!("create db dir: {e}")))?;
        }

        let opts = SqliteConnectOptions::new()
            .filename(&cfg.db_path)
            .create_if_missing(true)
            .busy_timeout(BUSY_TIMEOUT);

        // Probe one direct connection first so wrong keys fail immediately as StoreError::WrongKey
        // instead of triggering sqlx pool's acquire_timeout retry loop.
        {
            let mut probe = SqliteConnection::connect_with(&opts)
                .await
                .map_err(map_connect_error)?;
            let pragma_key = Zeroizing::new(format!("PRAGMA key = \"x'{}'\";", *key_hex));
            probe
                .execute(pragma_key.as_str())
                .await
                .map_err(map_connect_error)?;
            probe
                .execute("PRAGMA cipher_page_size = 4096;")
                .await
                .map_err(map_connect_error)?;
            sqlx::query("SELECT count(*) FROM sqlite_master;")
                .fetch_one(&mut probe)
                .await
                .map_err(|_| StoreError::WrongKey)?;
            let _ = probe.close().await;
        }

        let pool = SqlitePoolOptions::new()
            .max_connections(cfg.max_connections.max(1))
            .after_connect(move |conn, _meta| {
                let key_hex = key_hex.clone();
                Box::pin(async move {
                    // Ensure SQLCipher library is linked and active.
                    let _ = libsqlite3_sys::SQLITE_OK;
                    let pragma_key = Zeroizing::new(format!("PRAGMA key = \"x'{}'\";", *key_hex));
                    conn.execute(pragma_key.as_str()).await?;
                    conn.execute("PRAGMA cipher_page_size = 4096;").await?;
                    conn.execute("PRAGMA journal_mode = WAL;").await?;
                    conn.execute("PRAGMA foreign_keys = ON;").await?;
                    conn.execute("PRAGMA secure_delete = ON;").await?;

                    // Verify decryption succeeds before letting callers touch the connection.
                    sqlx::query("SELECT count(*) FROM sqlite_master;")
                        .fetch_one(&mut *conn)
                        .await
                        .map_err(|_| sqlx::Error::Protocol("wrong_key".into()))?;
                    Ok(())
                })
            })
            .connect_with(opts)
            .await
            .map_err(map_connect_error)?;

        Ok(Self {
            pool,
            key_wrapper: Arc::new(AuditKeyWrapper::new(kek)),
            append_lock: Arc::new(Mutex::new(())),
        })
    }

    /// Convenience scope using the local edition's single constant organization identity (FR-023).
    pub async fn local_scope(&self) -> Result<Box<dyn OrgScope>, StoreError> {
        self.ensure_org(LOCAL_ORG_ID, OrgResidency::Eu).await?;
        self.scope(LOCAL_ORG_ID).await
    }

    #[must_use]
    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    pub async fn close(self) {
        self.pool.close().await;
    }

    async fn migrate_impl(&self) -> Result<(), StoreError> {
        let exists: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM sqlite_master WHERE type='table' AND name='schema_migrations'",
        )
        .fetch_one(&self.pool)
        .await
        .map_err(map_sqlx_error)?;

        let applied: Vec<(u32, Vec<u8>)> = if exists > 0 {
            let rows =
                sqlx::query("SELECT version, checksum FROM schema_migrations ORDER BY version")
                    .fetch_all(&self.pool)
                    .await
                    .map_err(map_sqlx_error)?;
            rows.into_iter()
                .map(|r| {
                    let v: i64 = r.get("version");
                    let c: Vec<u8> = r.get("checksum");
                    (v as u32, c)
                })
                .collect()
        } else {
            Vec::new()
        };

        let pending = migrations::pending_migrations(&applied, false)?;
        if pending.is_empty() {
            return Ok(());
        }

        let mut conn = self.pool.acquire().await.map_err(map_sqlx_error)?;
        (&mut *conn)
            .execute("PRAGMA foreign_keys = OFF;")
            .await
            .map_err(map_sqlx_error)?;

        let run_res: Result<(), StoreError> = async {
            for m in pending {
                let mut tx = conn.begin().await.map_err(map_sqlx_error)?;
                (&mut *tx)
                    .execute(m.sqlite_sql)
                    .await
                    .map_err(map_sqlx_error)?;
                let checksum = migration_checksum(m.sqlite_sql);
                sqlx::query(
                    "INSERT INTO schema_migrations (version, checksum, applied_at) VALUES (?1, ?2, ?3)",
                )
                .bind(m.version as i64)
                .bind(checksum.as_slice())
                .bind(audit::format_timestamp_rfc3339(Utc::now()))
                .execute(&mut *tx)
                .await
                .map_err(map_sqlx_error)?;
                tx.commit().await.map_err(map_sqlx_error)?;
            }
            Ok(())
        }
        .await;

        let _ = (&mut *conn).execute("PRAGMA foreign_keys = ON;").await;
        run_res?;
        let fk_violations = sqlx::query("PRAGMA foreign_key_check;")
            .fetch_all(&mut *conn)
            .await
            .map_err(map_sqlx_error)?;
        if !fk_violations.is_empty() {
            return Err(StoreError::Constraint(
                "foreign key check failed after migration".into(),
            ));
        }
        Ok(())
    }
}

fn derive_local_kek(db_key: &[u8; 32]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"uggla-local-audit-kek-v1");
    hasher.update(db_key);
    hasher.finalize().into()
}

fn map_connect_error(err: sqlx::Error) -> StoreError {
    let msg = err.to_string();
    if msg.contains("wrong_key")
        || msg.contains("file is not a database")
        || msg.contains("not a database")
    {
        return StoreError::WrongKey;
    }
    StoreError::Backend(msg)
}

fn map_sqlx_error(err: sqlx::Error) -> StoreError {
    if let sqlx::Error::Database(ref db_err) = err {
        let code = db_err.code().unwrap_or_default();
        let msg = db_err.message().to_string();
        if msg.contains("audit is append-only") {
            return StoreError::AuditImmutable(msg);
        }
        if msg.contains("locked by enterprise policy") {
            return StoreError::Constraint(msg);
        }
        return match code.as_ref() {
            "2067" | "1555" => StoreError::Conflict(msg),
            "275" | "787" | "1299" => StoreError::Constraint(msg),
            "1811" => StoreError::AuditImmutable(msg),
            _ if msg.contains("UNIQUE constraint failed") => StoreError::Conflict(msg),
            _ if msg.contains("CHECK constraint failed")
                || msg.contains("FOREIGN KEY constraint failed")
                || msg.contains("NOT NULL constraint failed") =>
            {
                StoreError::Constraint(msg)
            }
            _ => StoreError::Backend(msg),
        };
    }
    map_connect_error(err)
}

fn parse_rfc3339_utc(raw: &str) -> Result<DateTime<Utc>, StoreError> {
    DateTime::<Utc>::from_str(raw)
        .map(audit::normalize_timestamp)
        .map_err(|e| StoreError::Backend(format!("invalid timestamp {raw}: {e}")))
}

fn parse_uuid_blob(bytes: &[u8]) -> Result<Uuid, StoreError> {
    let arr: [u8; 16] = bytes
        .try_into()
        .map_err(|_| StoreError::Backend("invalid UUID blob length".into()))?;
    Ok(Uuid::from_bytes(arr))
}

#[async_trait]
impl Store for SqliteStore {
    async fn scope(&self, org: OrgId) -> Result<Box<dyn OrgScope>, StoreError> {
        Ok(Box::new(SqliteOrgScope {
            org_id: org,
            pool: self.pool.clone(),
            key_wrapper: Arc::clone(&self.key_wrapper),
            append_lock: Arc::clone(&self.append_lock),
        }))
    }

    async fn migrate(&self) -> Result<(), StoreError> {
        self.migrate_impl().await
    }

    async fn health(&self) -> Result<(), StoreError> {
        let one: i64 = sqlx::query_scalar("SELECT 1")
            .fetch_one(&self.pool)
            .await
            .map_err(map_sqlx_error)?;
        if one != 1 {
            return Err(StoreError::Backend("unexpected health check result".into()));
        }
        Ok(())
    }

    async fn ensure_org(
        &self,
        org: OrgId,
        residency: OrgResidency,
    ) -> Result<OrganizationRecord, StoreError> {
        const FIND: &str = "SELECT id, residency, created_at FROM organizations WHERE id = ?1";
        let id = org.as_uuid();
        // This runs each time a scope is opened, reads included. An INSERT takes the one write
        // lock even when the row is there, so a read would wait for (and fail with) a slow write.
        let found = sqlx::query(FIND)
            .bind(id.as_bytes().as_slice())
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx_error)?;
        let row = if let Some(row) = found {
            row
        } else {
            let now = audit::normalize_timestamp(Utc::now());
            sqlx::query(
                "INSERT INTO organizations (id, residency, created_at) VALUES (?1, ?2, ?3)
                 ON CONFLICT (id) DO NOTHING",
            )
            .bind(id.as_bytes().as_slice())
            .bind(residency.as_db_str())
            .bind(audit::format_timestamp_rfc3339(now))
            .execute(&self.pool)
            .await
            .map_err(map_sqlx_error)?;
            sqlx::query(FIND)
                .bind(id.as_bytes().as_slice())
                .fetch_one(&self.pool)
                .await
                .map_err(map_sqlx_error)?
        };

        let id_bytes: Vec<u8> = row.get("id");
        let res_str: String = row.get("residency");
        let created_str: String = row.get("created_at");
        Ok(OrganizationRecord {
            id: OrgId::from_uuid(parse_uuid_blob(&id_bytes)?),
            residency: OrgResidency::from_db_str(&res_str)
                .ok_or_else(|| StoreError::Backend(format!("invalid residency {res_str}")))?,
            created_at: parse_rfc3339_utc(&created_str)?,
        })
    }

    async fn list_org_ids(&self) -> Result<Vec<OrgId>, StoreError> {
        let rows = sqlx::query("SELECT id FROM organizations ORDER BY created_at ASC")
            .fetch_all(&self.pool)
            .await
            .map_err(map_sqlx_error)?;
        let mut out = Vec::with_capacity(rows.len());
        for r in rows {
            let b: Vec<u8> = r.get("id");
            out.push(OrgId::from_uuid(parse_uuid_blob(&b)?));
        }
        Ok(out)
    }
}

struct SqliteOrgScope {
    org_id: OrgId,
    pool: SqlitePool,
    key_wrapper: Arc<AuditKeyWrapper>,
    append_lock: Arc<Mutex<()>>,
}

impl OrgScope for SqliteOrgScope {
    fn org_id(&self) -> OrgId {
        self.org_id
    }

    fn subject_keys(&self) -> &dyn SubjectKeyRepo {
        self
    }

    fn provider_policies(&self) -> &dyn ProviderPolicyRepo {
        self
    }

    fn retention(&self) -> &dyn RetentionRepo {
        self
    }

    fn audit(&self) -> &dyn AuditRepo {
        self
    }

    fn seal_interim(&self, plaintext: &[u8]) -> Result<Vec<u8>, StoreError> {
        self.key_wrapper.encrypt_blob(plaintext)
    }

    fn unseal_interim(&self, ciphertext: &[u8]) -> Result<Zeroizing<Vec<u8>>, StoreError> {
        self.key_wrapper.decrypt_blob(ciphertext)
    }

    fn bots(&self) -> &dyn BotRepo {
        self
    }

    fn sandboxes(&self) -> &dyn SandboxRepo {
        self
    }

    fn sessions(&self) -> &dyn SessionRepo {
        self
    }

    fn messages(&self) -> &dyn MessageRepo {
        self
    }

    fn runs(&self) -> &dyn RunRepo {
        self
    }

    fn steps(&self) -> &dyn StepRepo {
        self
    }

    fn provider_connections(&self) -> &dyn ProviderConnectionRepo {
        self
    }

    fn usage(&self) -> &dyn UsageRepo {
        self
    }

    fn leases(&self) -> &dyn LeaseRepo {
        self
    }

    fn dek_envelopes(&self) -> &dyn DekEnvelopeRepo {
        self
    }

    fn secrets(&self) -> &dyn SecretRepo {
        self
    }

    fn secret_grants(&self) -> &dyn SecretGrantRepo {
        self
    }

    fn policy_rules(&self) -> &dyn PolicyRuleRepo {
        self
    }

    fn approvals(&self) -> &dyn ApprovalRepo {
        self
    }

    fn token_maps(&self) -> &dyn TokenMapRepo {
        self
    }

    fn budgets(&self) -> &dyn BudgetRepo {
        self
    }

    fn erasures(&self) -> &dyn ErasureRepo {
        self
    }

    fn media_artifacts(&self) -> &dyn MediaArtifactRepo {
        self
    }

    fn connectors_catalog(&self) -> &dyn ConnectorCatalogRepo {
        self
    }

    fn connector_installs(&self) -> &dyn ConnectorInstallRepo {
        self
    }

    fn connector_grants(&self) -> &dyn ConnectorGrantRepo {
        self
    }

    fn routines(&self) -> &dyn RoutineRepo {
        self
    }

    fn memories(&self) -> &dyn MemoryRepo {
        self
    }

    fn skills(&self) -> &dyn SkillRepo {
        self
    }

    fn receipts(&self) -> &dyn ReceiptRepo {
        self
    }

    fn events(&self) -> &dyn EventRepo {
        self
    }

    fn proposals(&self) -> &dyn ProposalRepo {
        self
    }

    fn desktop(&self) -> &dyn DesktopRepo {
        self
    }

    fn background_tasks(&self) -> &dyn BackgroundTaskRepo {
        self
    }

    fn pages(&self) -> &dyn PageRepo {
        self
    }

    fn computer(&self) -> &dyn ComputerRepo {
        self
    }

    fn session_notes(&self) -> &dyn uggla_store::SessionNoteRepo {
        self
    }

    fn run_pauses(&self) -> &dyn uggla_store::RunPauseRepo {
        self
    }

    fn loop_docs(&self) -> &dyn uggla_store::LoopDocRepo {
        self
    }

    fn extra_surfaces(&self) -> &dyn uggla_store::ExtraSurfacesRepo {
        self
    }
}

#[async_trait]
impl SubjectKeyRepo for SqliteOrgScope {
    async fn upsert(&self, record: SubjectKeyRecord) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO subject_keys (subject_id, org_id, kms_key_ref, audit_salt_enc, rotated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (subject_id) DO UPDATE
               SET kms_key_ref = excluded.kms_key_ref,
                   audit_salt_enc = excluded.audit_salt_enc,
                   rotated_at = excluded.rotated_at
             WHERE subject_keys.org_id = ?2",
        )
        .bind(record.subject_id.as_uuid().as_bytes().as_slice())
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(&record.kms_key_ref)
        .bind(&record.audit_salt_enc)
        .bind(audit::format_timestamp_rfc3339(record.rotated_at))
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn get(&self, subject_id: SubjectId) -> Result<Option<SubjectKeyRecord>, StoreError> {
        let row = sqlx::query(
            "SELECT subject_id, org_id, kms_key_ref, audit_salt_enc, rotated_at
             FROM subject_keys WHERE org_id = ?1 AND subject_id = ?2",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(subject_id.as_uuid().as_bytes().as_slice())
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        row.map(row_to_subject_key).transpose()
    }

    async fn list(&self) -> Result<Vec<SubjectKeyRecord>, StoreError> {
        let rows = sqlx::query(
            "SELECT subject_id, org_id, kms_key_ref, audit_salt_enc, rotated_at
             FROM subject_keys WHERE org_id = ?1 ORDER BY subject_id",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        rows.into_iter().map(row_to_subject_key).collect()
    }

    async fn delete(&self, subject_id: SubjectId) -> Result<bool, StoreError> {
        let res = sqlx::query("DELETE FROM subject_keys WHERE org_id = ?1 AND subject_id = ?2")
            .bind(self.org_id.as_uuid().as_bytes().as_slice())
            .bind(subject_id.as_uuid().as_bytes().as_slice())
            .execute(&self.pool)
            .await
            .map_err(map_sqlx_error)?;
        Ok(res.rows_affected() > 0)
    }
}

fn row_to_subject_key(r: sqlx::sqlite::SqliteRow) -> Result<SubjectKeyRecord, StoreError> {
    let sub_bytes: Vec<u8> = r.get("subject_id");
    let org_bytes: Vec<u8> = r.get("org_id");
    let rotated_str: String = r.get("rotated_at");
    Ok(SubjectKeyRecord {
        subject_id: SubjectId::from_uuid(parse_uuid_blob(&sub_bytes)?),
        org_id: OrgId::from_uuid(parse_uuid_blob(&org_bytes)?),
        kms_key_ref: r.get("kms_key_ref"),
        audit_salt_enc: r.get("audit_salt_enc"),
        rotated_at: parse_rfc3339_utc(&rotated_str)?,
    })
}

#[async_trait]
impl ProviderPolicyRepo for SqliteOrgScope {
    async fn upsert(&self, record: ProviderZdrPolicyRecord) -> Result<(), StoreError> {
        let (waiver_by, waiver_at) = match &record.waiver {
            Some(w) => (
                Some(w.signed_by.as_bytes().to_vec()),
                Some(audit::format_timestamp_rfc3339(w.signed_at)),
            ),
            None => (None, None),
        };
        sqlx::query(
            "INSERT INTO provider_zdr_policies
               (org_id, provider_id, region, zdr_status, waiver_signed_by, waiver_signed_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT (org_id, provider_id) DO UPDATE
               SET region = excluded.region,
                   zdr_status = excluded.zdr_status,
                   waiver_signed_by = excluded.waiver_signed_by,
                   waiver_signed_at = excluded.waiver_signed_at",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(&record.provider_id)
        .bind(&record.region)
        .bind(record.zdr_status.as_db_str())
        .bind(waiver_by)
        .bind(waiver_at)
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn get(&self, provider_id: &str) -> Result<Option<ProviderZdrPolicyRecord>, StoreError> {
        let row = sqlx::query(
            "SELECT org_id, provider_id, region, zdr_status, waiver_signed_by, waiver_signed_at
             FROM provider_zdr_policies WHERE org_id = ?1 AND provider_id = ?2",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(provider_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        row.map(row_to_provider_policy).transpose()
    }

    async fn list(&self) -> Result<Vec<ProviderZdrPolicyRecord>, StoreError> {
        let rows = sqlx::query(
            "SELECT org_id, provider_id, region, zdr_status, waiver_signed_by, waiver_signed_at
             FROM provider_zdr_policies WHERE org_id = ?1 ORDER BY provider_id",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        rows.into_iter().map(row_to_provider_policy).collect()
    }

    async fn delete(&self, provider_id: &str) -> Result<bool, StoreError> {
        let res =
            sqlx::query("DELETE FROM provider_zdr_policies WHERE org_id = ?1 AND provider_id = ?2")
                .bind(self.org_id.as_uuid().as_bytes().as_slice())
                .bind(provider_id)
                .execute(&self.pool)
                .await
                .map_err(map_sqlx_error)?;
        Ok(res.rows_affected() > 0)
    }
}

fn row_to_provider_policy(
    r: sqlx::sqlite::SqliteRow,
) -> Result<ProviderZdrPolicyRecord, StoreError> {
    let org_bytes: Vec<u8> = r.get("org_id");
    let status_str: String = r.get("zdr_status");
    let zdr_status = ZdrStatus::from_db_str(&status_str)
        .ok_or_else(|| StoreError::Backend(format!("invalid zdr_status {status_str}")))?;
    let waiver_by: Option<Vec<u8>> = r.get("waiver_signed_by");
    let waiver_at: Option<String> = r.get("waiver_signed_at");
    let waiver = match (waiver_by, waiver_at) {
        (Some(by), Some(at)) => Some(Waiver {
            signed_by: parse_uuid_blob(&by)?,
            signed_at: parse_rfc3339_utc(&at)?,
        }),
        _ => None,
    };
    Ok(ProviderZdrPolicyRecord {
        org_id: OrgId::from_uuid(parse_uuid_blob(&org_bytes)?),
        provider_id: r.get("provider_id"),
        region: r.get("region"),
        zdr_status,
        waiver,
    })
}

#[async_trait]
impl RetentionRepo for SqliteOrgScope {
    async fn upsert(&self, record: RetentionPolicyRecord) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO retention_policies (org_id, resource_kind, ttl_days)
             VALUES (?1, ?2, ?3)
             ON CONFLICT (org_id, resource_kind) DO UPDATE
               SET ttl_days = excluded.ttl_days",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(&record.resource_kind)
        .bind(record.ttl_days)
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn get(&self, resource_kind: &str) -> Result<Option<RetentionPolicyRecord>, StoreError> {
        let row = sqlx::query(
            "SELECT org_id, resource_kind, ttl_days
             FROM retention_policies WHERE org_id = ?1 AND resource_kind = ?2",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(resource_kind)
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        row.map(row_to_retention).transpose()
    }

    async fn list(&self) -> Result<Vec<RetentionPolicyRecord>, StoreError> {
        let rows = sqlx::query(
            "SELECT org_id, resource_kind, ttl_days
             FROM retention_policies WHERE org_id = ?1 ORDER BY resource_kind",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        rows.into_iter().map(row_to_retention).collect()
    }

    async fn delete(&self, resource_kind: &str) -> Result<bool, StoreError> {
        let res =
            sqlx::query("DELETE FROM retention_policies WHERE org_id = ?1 AND resource_kind = ?2")
                .bind(self.org_id.as_uuid().as_bytes().as_slice())
                .bind(resource_kind)
                .execute(&self.pool)
                .await
                .map_err(map_sqlx_error)?;
        Ok(res.rows_affected() > 0)
    }
}

fn row_to_retention(r: sqlx::sqlite::SqliteRow) -> Result<RetentionPolicyRecord, StoreError> {
    let org_bytes: Vec<u8> = r.get("org_id");
    Ok(RetentionPolicyRecord {
        org_id: OrgId::from_uuid(parse_uuid_blob(&org_bytes)?),
        resource_kind: r.get("resource_kind"),
        ttl_days: r.get("ttl_days"),
    })
}

impl SqliteOrgScope {
    async fn get_or_create_active_chain_key(
        &self,
    ) -> Result<(u32, Zeroizing<[u8; 32]>), StoreError> {
        let existing = sqlx::query(
            "SELECT version, chain_key_enc FROM org_audit_keys
             WHERE org_id = ?1 ORDER BY version DESC LIMIT 1",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx_error)?;

        if let Some(row) = existing {
            let ver: i64 = row.get("version");
            let wrapped: Vec<u8> = row.get("chain_key_enc");
            return Ok((ver as u32, self.key_wrapper.unwrap(&wrapped)?));
        }

        let (_plain, wrapped) = self.key_wrapper.generate_wrapped_key()?;
        sqlx::query(
            "INSERT INTO org_audit_keys (org_id, version, chain_key_enc, created_at) VALUES (?1, 1, ?2, ?3)
             ON CONFLICT (org_id, version) DO NOTHING",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(&wrapped)
        .bind(audit::format_timestamp_rfc3339(Utc::now()))
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;

        let row = sqlx::query(
            "SELECT version, chain_key_enc FROM org_audit_keys
             WHERE org_id = ?1 ORDER BY version DESC LIMIT 1",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .fetch_one(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        let ver: i64 = row.get("version");
        let stored: Vec<u8> = row.get("chain_key_enc");
        Ok((ver as u32, self.key_wrapper.unwrap(&stored)?))
    }
}

#[async_trait]
impl AuditRepo for SqliteOrgScope {
    async fn append(&self, entry: NewAudit) -> Result<AuditRow, StoreError> {
        let _guard = self.append_lock.lock().await;
        let id = entry.id.unwrap_or_else(Uuid::new_v4);
        let created_at = audit::normalize_timestamp(entry.created_at.unwrap_or_else(Utc::now));
        let (chain_key_version, chain_key) = self.get_or_create_active_chain_key().await?;

        let mut tx = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(map_sqlx_error)?;
        let tail = sqlx::query(
            "SELECT seq, row_hash FROM audit WHERE org_id = ?1 ORDER BY seq DESC LIMIT 1",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;

        let (seq, prev_hash) = match tail {
            Some(r) => {
                let s: i64 = r.get("seq");
                let h: Vec<u8> = r.get("row_hash");
                let prev: [u8; 32] = h
                    .try_into()
                    .map_err(|_| StoreError::Backend("invalid prev_hash length".into()))?;
                ((s as u64) + 1, prev)
            }
            None => (1u64, GENESIS_PREV_HASH),
        };

        let row_hash = audit::compute_row_hash(
            &chain_key,
            seq,
            id,
            entry.actor_uuid,
            &entry.action_class,
            &entry.payload_hmac,
            &prev_hash,
            created_at,
        );

        sqlx::query(
            "INSERT INTO audit
               (id, org_id, seq, actor_uuid, action_class, payload_hmac, prev_hash, row_hash, chain_key_version, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        )
        .bind(id.as_bytes().as_slice())
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(seq as i64)
        .bind(entry.actor_uuid.as_uuid().as_bytes().as_slice())
        .bind(&entry.action_class)
        .bind(entry.payload_hmac.as_slice())
        .bind(prev_hash.as_slice())
        .bind(row_hash.as_slice())
        .bind(chain_key_version as i64)
        .bind(audit::format_timestamp_rfc3339(created_at))
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;

        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(AuditRow {
            id,
            org_id: self.org_id,
            seq,
            actor_uuid: entry.actor_uuid,
            action_class: entry.action_class,
            payload_hmac: entry.payload_hmac,
            prev_hash,
            row_hash,
            chain_key_version,
            created_at,
        })
    }

    async fn get_by_seq(&self, seq: u64) -> Result<Option<AuditRow>, StoreError> {
        let row = sqlx::query(
            "SELECT id, org_id, seq, actor_uuid, action_class, payload_hmac, prev_hash, row_hash, chain_key_version, created_at
             FROM audit WHERE org_id = ?1 AND seq = ?2",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(seq as i64)
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        row.map(row_to_audit).transpose()
    }

    async fn list_from(&self, from_seq: u64) -> Result<Vec<AuditRow>, StoreError> {
        let start = from_seq.max(1) as i64;
        let rows = sqlx::query(
            "SELECT id, org_id, seq, actor_uuid, action_class, payload_hmac, prev_hash, row_hash, chain_key_version, created_at
             FROM audit WHERE org_id = ?1 AND seq >= ?2 ORDER BY seq ASC",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(start)
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        rows.into_iter().map(row_to_audit).collect()
    }

    async fn verify(&self, from_seq: u64) -> Result<ChainReport, StoreError> {
        let start = from_seq.max(1);
        let key_rows = sqlx::query(
            "SELECT version, chain_key_enc FROM org_audit_keys WHERE org_id = ?1 ORDER BY version ASC",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_error)?;

        if key_rows.is_empty() {
            return Ok(ChainReport {
                checked_rows: 0,
                last_seq: None,
                status: ChainStatus::Valid,
            });
        }
        let mut keys = BTreeMap::new();
        for kr in key_rows {
            let ver: i64 = kr.get("version");
            let wrapped: Vec<u8> = kr.get("chain_key_enc");
            keys.insert(ver as u32, self.key_wrapper.unwrap(&wrapped)?);
        }

        let prior = if start > 1 {
            self.get_by_seq(start - 1).await?
        } else {
            None
        };
        let rows = self.list_from(start).await?;
        Ok(audit::verify_chain_multi_epoch(
            &keys,
            self.org_id,
            start,
            &rows,
            prior.as_ref(),
        ))
    }

    async fn rotate_chain_key(&self) -> Result<u32, StoreError> {
        let _guard = self.append_lock.lock().await;
        let max_ver: Option<i64> =
            sqlx::query_scalar("SELECT MAX(version) FROM org_audit_keys WHERE org_id = ?1")
                .bind(self.org_id.as_uuid().as_bytes().as_slice())
                .fetch_one(&self.pool)
                .await
                .map_err(map_sqlx_error)?;
        let next_ver = max_ver.unwrap_or(0) + 1;
        let (_plain, wrapped) = self.key_wrapper.generate_wrapped_key()?;
        sqlx::query(
            "INSERT INTO org_audit_keys (org_id, version, chain_key_enc, created_at) VALUES (?1, ?2, ?3, ?4)",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .bind(next_ver)
        .bind(&wrapped)
        .bind(audit::format_timestamp_rfc3339(Utc::now()))
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(next_ver as u32)
    }

    async fn payload_salt(&self) -> Result<Zeroizing<[u8; 32]>, StoreError> {
        // Ensures version 1 exists, then derives from it so the salt survives key rotation.
        self.get_or_create_active_chain_key().await?;
        let wrapped: Vec<u8> = sqlx::query_scalar(
            "SELECT chain_key_enc FROM org_audit_keys WHERE org_id = ?1 ORDER BY version ASC LIMIT 1",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .fetch_one(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        let chain_key = self.key_wrapper.unwrap(&wrapped)?;
        Ok(audit::derive_payload_salt(&chain_key))
    }

    async fn chain_key_versions(&self) -> Result<Vec<u32>, StoreError> {
        let rows: Vec<i64> = sqlx::query_scalar(
            "SELECT version FROM org_audit_keys WHERE org_id = ?1 ORDER BY version ASC",
        )
        .bind(self.org_id.as_uuid().as_bytes().as_slice())
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        Ok(rows.into_iter().map(|v| v as u32).collect())
    }
}

fn row_to_audit(r: sqlx::sqlite::SqliteRow) -> Result<AuditRow, StoreError> {
    let id_bytes: Vec<u8> = r.get("id");
    let org_bytes: Vec<u8> = r.get("org_id");
    let actor_bytes: Vec<u8> = r.get("actor_uuid");
    let payload_vec: Vec<u8> = r.get("payload_hmac");
    let prev_vec: Vec<u8> = r.get("prev_hash");
    let row_vec: Vec<u8> = r.get("row_hash");
    let seq_i64: i64 = r.get("seq");
    let ver_i64: i64 = r.get("chain_key_version");
    let created_str: String = r.get("created_at");

    Ok(AuditRow {
        id: parse_uuid_blob(&id_bytes)?,
        org_id: OrgId::from_uuid(parse_uuid_blob(&org_bytes)?),
        seq: seq_i64 as u64,
        actor_uuid: ActorId::from_uuid(parse_uuid_blob(&actor_bytes)?),
        action_class: r.get("action_class"),
        payload_hmac: payload_vec
            .try_into()
            .map_err(|_| StoreError::Backend("invalid payload_hmac len".into()))?,
        prev_hash: prev_vec
            .try_into()
            .map_err(|_| StoreError::Backend("invalid prev_hash len".into()))?,
        row_hash: row_vec
            .try_into()
            .map_err(|_| StoreError::Backend("invalid row_hash len".into()))?,
        chain_key_version: ver_i64 as u32,
        created_at: parse_rfc3339_utc(&created_str)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_write_waits_for_a_slow_one_instead_of_failing() {
        let dir = tempfile::tempdir().unwrap();
        let store = SqliteStore::open(SqliteStoreConfig {
            db_path: dir.path().join("busy.db"),
            key_source: SqliteKeySource::RawKey(Zeroizing::new([0x61u8; 32])),
            audit_kek: None,
            max_connections: 2,
        })
        .await
        .unwrap();
        store.migrate().await.unwrap();

        // Longer than the 5 seconds a write used to wait.
        let slow = store.pool.begin_with("BEGIN IMMEDIATE").await.unwrap();
        let release = async {
            tokio::time::sleep(Duration::from_secs(6)).await;
            slow.commit().await.unwrap();
        };
        let (scope, ()) = tokio::join!(store.local_scope(), release);
        scope.unwrap();
    }
}
