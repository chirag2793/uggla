use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use aws_credential_types::Credentials;
use aws_sdk_s3::config::{BehaviorVersion, Region};
use aws_sdk_s3::primitives::ByteStream;
use aws_sdk_s3::types::ObjectLockMode;
use aws_smithy_types::DateTime as SmithyDateTime;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt;
use tokio::sync::Mutex;
use uggla_core::{OrgId, SubjectId};
use uggla_store::OrgScope;
use uuid::Uuid;

use crate::backend::build_smithy_reqwest_http_client;
use crate::error::VaultError;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TombstoneRecord {
    pub org_id: OrgId,
    pub subject_id: SubjectId,
    pub key_ids: Vec<Uuid>,
    pub erased_at: DateTime<Utc>,
}

#[async_trait]
pub trait TombstoneStore: Send + Sync {
    /// Writes idempotent Object Lock tombstone records for `subject_id` and its `key_ids` (R2 step 1).
    async fn put_tombstone(
        &self,
        subject_id: SubjectId,
        key_ids: &[Uuid],
        now: DateTime<Utc>,
    ) -> Result<String, VaultError>;

    /// Lists all tombstoned `(subject_id, key_ids)` pairs present in the tombstone store for DR replay.
    async fn list_tombstoned_key_ids(&self) -> Result<Vec<(SubjectId, Vec<Uuid>)>, VaultError>;
}

/// In-memory tombstone store for unit and local-edition tests.
#[derive(Debug, Clone)]
pub struct InMemoryTombstoneStore {
    org_id: OrgId,
    entries: Arc<Mutex<HashMap<String, TombstoneRecord>>>,
}

impl InMemoryTombstoneStore {
    #[must_use]
    pub fn new(org_id: OrgId) -> Self {
        Self {
            org_id,
            entries: Arc::new(Mutex::new(HashMap::new())),
        }
    }
}

#[async_trait]
impl TombstoneStore for InMemoryTombstoneStore {
    async fn put_tombstone(
        &self,
        subject_id: SubjectId,
        key_ids: &[Uuid],
        now: DateTime<Utc>,
    ) -> Result<String, VaultError> {
        let mut g = self.entries.lock().await;
        let rec = TombstoneRecord {
            org_id: self.org_id,
            subject_id,
            key_ids: key_ids.to_vec(),
            erased_at: now,
        };
        let manifest_key = format!("subject/{}/manifest.json", subject_id.as_uuid());
        g.insert(manifest_key.clone(), rec.clone());
        for kid in key_ids {
            g.insert(
                format!("subject/{}/{}.json", subject_id.as_uuid(), kid),
                rec.clone(),
            );
        }
        Ok(manifest_key)
    }

    async fn list_tombstoned_key_ids(&self) -> Result<Vec<(SubjectId, Vec<Uuid>)>, VaultError> {
        let g = self.entries.lock().await;
        Ok(g.values()
            .map(|r| (r.subject_id, r.key_ids.clone()))
            .collect())
    }
}

#[derive(Debug, Clone)]
pub struct S3TombstoneConfig {
    pub bucket: String,
    pub region: String,
    pub endpoint_url: Option<String>,
    pub force_path_style: bool,
    pub object_lock_compliance: bool,
    pub org_id: OrgId,
}

#[derive(Clone)]
pub struct S3TombstoneStore {
    client: aws_sdk_s3::Client,
    bucket: String,
    org_id: OrgId,
    object_lock_compliance: bool,
}

impl S3TombstoneStore {
    pub fn from_config(cfg: S3TombstoneConfig) -> Result<Self, VaultError> {
        let http_client = build_smithy_reqwest_http_client()?;
        let mut builder = aws_sdk_s3::Config::builder()
            .behavior_version(BehaviorVersion::latest())
            .region(Region::new(cfg.region))
            .force_path_style(cfg.force_path_style)
            .http_client(http_client);

        if let Some(ep) = cfg.endpoint_url {
            builder = builder.endpoint_url(ep);
            builder = builder.credentials_provider(Credentials::new(
                "test",
                "test",
                None,
                None,
                "uggla-tombstone-s3",
            ));
        }

        let client = aws_sdk_s3::Client::from_conf(builder.build());
        Ok(Self {
            client,
            bucket: cfg.bucket,
            org_id: cfg.org_id,
            object_lock_compliance: cfg.object_lock_compliance,
        })
    }

    async fn put_locked_json(
        &self,
        key: &str,
        payload: &[u8],
        now: DateTime<Utc>,
    ) -> Result<(), VaultError> {
        let mode = if self.object_lock_compliance {
            ObjectLockMode::Compliance
        } else {
            ObjectLockMode::Governance
        };
        let retain_until = now + ChronoDuration::days(3650);
        let smithy_dt = SmithyDateTime::from_secs(retain_until.timestamp());
        self.client
            .put_object()
            .bucket(&self.bucket)
            .key(key)
            .object_lock_mode(mode)
            .object_lock_retain_until_date(smithy_dt)
            .content_type("application/json")
            .body(ByteStream::from(payload.to_vec()))
            .send()
            .await
            .map_err(|e| {
                VaultError::BackendUnavailable(format!(
                    "s3 tombstone put failed: {}",
                    aws_sdk_s3::error::DisplayErrorContext(&e)
                ))
            })?;
        Ok(())
    }
}

#[async_trait]
impl TombstoneStore for S3TombstoneStore {
    async fn put_tombstone(
        &self,
        subject_id: SubjectId,
        key_ids: &[Uuid],
        now: DateTime<Utc>,
    ) -> Result<String, VaultError> {
        let rec = TombstoneRecord {
            org_id: self.org_id,
            subject_id,
            key_ids: key_ids.to_vec(),
            erased_at: now,
        };
        let payload = serde_json::to_vec(&rec)
            .map_err(|e| VaultError::Crypto(format!("serialize tombstone: {e}")))?;
        let manifest_key = format!("subject/{}/manifest.json", subject_id.as_uuid());
        self.put_locked_json(&manifest_key, &payload, now).await?;
        for kid in key_ids {
            let key = format!("subject/{}/{}.json", subject_id.as_uuid(), kid);
            self.put_locked_json(&key, &payload, now).await?;
        }
        Ok(manifest_key)
    }

    async fn list_tombstoned_key_ids(&self) -> Result<Vec<(SubjectId, Vec<Uuid>)>, VaultError> {
        let mut out = Vec::new();
        let mut token: Option<String> = None;
        loop {
            let mut req = self
                .client
                .list_objects_v2()
                .bucket(&self.bucket)
                .prefix("subject/");
            if let Some(t) = token.take() {
                req = req.continuation_token(t);
            }
            let resp = req.send().await.map_err(|e| {
                VaultError::BackendUnavailable(format!(
                    "s3 list tombstones: {}",
                    aws_sdk_s3::error::DisplayErrorContext(&e)
                ))
            })?;
            for obj in resp.contents() {
                if let Some(key) = obj.key() {
                    let obj_resp = self
                        .client
                        .get_object()
                        .bucket(&self.bucket)
                        .key(key)
                        .send()
                        .await
                        .map_err(|e| {
                            VaultError::BackendUnavailable(format!("s3 get tombstone {key}: {e}"))
                        })?;
                    let bytes = obj_resp.body.collect().await.map_err(|e| {
                        VaultError::BackendUnavailable(format!("s3 read tombstone {key}: {e}"))
                    })?;
                    if let Ok(rec) = serde_json::from_slice::<TombstoneRecord>(&bytes.into_bytes())
                    {
                        out.push((rec.subject_id, rec.key_ids));
                    }
                }
            }
            if resp.is_truncated() == Some(true) {
                token = resp.next_continuation_token().map(str::to_string);
            } else {
                break;
            }
        }
        Ok(out)
    }
}

/// Erasure records for the local edition: a file kept beside the database, not inside it,
/// so restoring an older database cannot bring erased keys back.
pub struct FileTombstoneStore {
    org_id: OrgId,
    path: PathBuf,
    write_lock: Mutex<()>,
}

impl FileTombstoneStore {
    #[must_use]
    pub fn new(org_id: OrgId, path: impl Into<PathBuf>) -> Self {
        Self {
            org_id,
            path: path.into(),
            write_lock: Mutex::new(()),
        }
    }

    /// A missing file means nothing was erased. An unreadable one is an error, because
    /// treating it as empty would silently forget erasures.
    async fn read(&self) -> Result<Vec<TombstoneRecord>, VaultError> {
        match tokio::fs::read(&self.path).await {
            Ok(raw) => serde_json::from_slice(&raw)
                .map_err(|e| VaultError::BackendUnavailable(format!("tombstone file: {e}"))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(VaultError::BackendUnavailable(format!(
                "tombstone file: {e}"
            ))),
        }
    }
}

#[async_trait]
impl TombstoneStore for FileTombstoneStore {
    async fn put_tombstone(
        &self,
        subject_id: SubjectId,
        key_ids: &[Uuid],
        now: DateTime<Utc>,
    ) -> Result<String, VaultError> {
        let unavailable =
            |e: std::io::Error| VaultError::BackendUnavailable(format!("tombstone file: {e}"));
        let _guard = self.write_lock.lock().await;
        let mut records = self.read().await?;
        records.push(TombstoneRecord {
            org_id: self.org_id,
            subject_id,
            key_ids: key_ids.to_vec(),
            erased_at: now,
        });
        let raw = serde_json::to_vec(&records)
            .map_err(|e| VaultError::BackendUnavailable(format!("tombstone file: {e}")))?;
        let staged = self.path.with_extension("tmp");
        let mut file = tokio::fs::File::create(&staged)
            .await
            .map_err(unavailable)?;
        file.write_all(&raw).await.map_err(unavailable)?;
        file.sync_all().await.map_err(unavailable)?;
        tokio::fs::rename(&staged, &self.path)
            .await
            .map_err(unavailable)?;
        Ok(format!("subject/{}/manifest.json", subject_id.as_uuid()))
    }

    async fn list_tombstoned_key_ids(&self) -> Result<Vec<(SubjectId, Vec<Uuid>)>, VaultError> {
        Ok(self
            .read()
            .await?
            .into_iter()
            .filter(|r| r.org_id == self.org_id)
            .map(|r| (r.subject_id, r.key_ids))
            .collect())
    }
}

#[derive(Debug, Clone)]
pub struct TombstoneReplayer;

impl TombstoneReplayer {
    /// Replays all tombstones after backup/PITR restore and deletes any resurrected DEKs before traffic opens (`R2`, `SC-003`).
    pub async fn replay(
        scope: &dyn OrgScope,
        tombstones: &dyn TombstoneStore,
        now: DateTime<Utc>,
    ) -> Result<u64, VaultError> {
        let items = tombstones.list_tombstoned_key_ids().await?;
        let mut deleted = 0u64;
        let mut seen = std::collections::HashSet::new();
        for (subject_id, key_ids) in items {
            let _ = scope.erasures().mark_subject_tombstoned(subject_id).await?;
            for kid in key_ids {
                if seen.insert(kid)
                    && scope
                        .dek_envelopes()
                        .delete_resurrected_dek(kid, now)
                        .await?
                {
                    deleted += 1;
                }
            }
        }
        Ok(deleted)
    }
}

#[cfg(test)]
mod file_store_tests {
    use super::*;

    #[tokio::test]
    async fn erasures_survive_reopening_and_a_corrupt_file_is_an_error() {
        // Test file with a random name.
        // nosemgrep: rust.lang.security.temp-dir.temp-dir
        let path = std::env::temp_dir().join(format!("tombstones-{}.json", Uuid::new_v4()));
        let org = OrgId::new();
        let (subject, key) = (SubjectId::new(), Uuid::new_v4());
        let first = FileTombstoneStore::new(org, &path);
        assert!(first.list_tombstoned_key_ids().await.unwrap().is_empty());
        first
            .put_tombstone(subject, &[key], Utc::now())
            .await
            .unwrap();

        let reopened = FileTombstoneStore::new(org, &path);
        assert_eq!(
            reopened.list_tombstoned_key_ids().await.unwrap(),
            vec![(subject, vec![key])]
        );
        tokio::fs::write(&path, b"not json").await.unwrap();
        assert!(reopened.list_tombstoned_key_ids().await.is_err());
        let _ = tokio::fs::remove_file(&path).await;
    }
}
