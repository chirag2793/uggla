use std::cmp::Ordering;
use std::fs;
use std::path::Path;

use chrono::{DateTime, Utc};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;
use uggla_store::{DesktopRepo, StoreError, UpdateChannel, UpdateStateRecord};

#[derive(Debug, Error)]
pub enum UpdaterError {
    #[error("update manifest signature invalid")]
    InvalidSignature,
    #[error("update manifest channel does not match configured channel")]
    ChannelMismatch,
    #[error("update refused due to downgrade or replay: {0}")]
    DowngradeOrReplay(String),
    #[error("update payload SHA-256 digest mismatch")]
    DigestMismatch,
    #[error("invalid semantic version string: {0}")]
    InvalidVersion(String),
    #[error("bundle filesystem error: {0}")]
    Io(String),
    #[error("store error: {0}")]
    Store(#[from] StoreError),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BootOutcome {
    Healthy,
    RolledBack,
    NoPendingRollback,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateManifest {
    pub version: String,
    pub channel: UpdateChannel,
    pub pub_date: DateTime<Utc>,
    pub url: String,
    pub sha256: [u8; 32],
    pub signature: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SemVer {
    major: u64,
    minor: u64,
    patch: u64,
    pre: Option<String>,
}

impl SemVer {
    fn parse(raw: &str) -> Result<Self, UpdaterError> {
        let trimmed = raw.strip_prefix('v').unwrap_or(raw);
        let (core, pre) = match trimmed.split_once('-') {
            Some((c, p)) => (c, Some(p.to_string())),
            None => (trimmed, None),
        };
        let mut parts = core.split('.');
        let major = parts
            .next()
            .and_then(|s| s.parse::<u64>().ok())
            .ok_or_else(|| UpdaterError::InvalidVersion(raw.to_string()))?;
        let minor = parts
            .next()
            .and_then(|s| s.parse::<u64>().ok())
            .ok_or_else(|| UpdaterError::InvalidVersion(raw.to_string()))?;
        let patch = parts
            .next()
            .and_then(|s| s.parse::<u64>().ok())
            .ok_or_else(|| UpdaterError::InvalidVersion(raw.to_string()))?;
        if parts.next().is_some() {
            return Err(UpdaterError::InvalidVersion(raw.to_string()));
        }
        Ok(Self {
            major,
            minor,
            patch,
            pre,
        })
    }
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (&self.pre, &other.pre) {
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => cmp_pre_release(a, b),
                (None, None) => Ordering::Equal,
            })
    }
}

/// Pre-release order as semver defines it: dot-separated parts, numbers by value (so `beta.10`
/// is newer than `beta.3`), numbers before words, a shorter list before a longer one.
fn cmp_pre_release(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a.split('.'), b.split('.'));
    loop {
        match (a.next(), b.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) => {
                let order = match (x.parse::<u64>(), y.parse::<u64>()) {
                    (Ok(x), Ok(y)) => x.cmp(&y),
                    (Ok(_), Err(_)) => Ordering::Less,
                    (Err(_), Ok(_)) => Ordering::Greater,
                    (Err(_), Err(_)) => x.cmp(y),
                };
                if order != Ordering::Equal {
                    return order;
                }
            }
        }
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn canonical_manifest_bytes(m: &UpdateManifest) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({
        "v": 1,
        "version": m.version,
        "channel": m.channel.as_db_str(),
        "pub_date": uggla_store::audit::format_timestamp_rfc3339(m.pub_date),
        "url": m.url,
        "sha256": hex::encode(m.sha256),
    }))
    .expect("canonical JSON serialization is infallible")
}

pub fn sign_update_manifest(
    mut manifest: UpdateManifest,
    signing_key: &SigningKey,
) -> UpdateManifest {
    let msg = canonical_manifest_bytes(&manifest);
    let sig = signing_key.sign(&msg);
    manifest.signature = sig.to_bytes().to_vec();
    manifest
}

pub struct UpdaterEngine {
    verifying_key: VerifyingKey,
    current_version: String,
    channel: UpdateChannel,
}

impl UpdaterEngine {
    #[must_use]
    pub fn new(
        verifying_key: VerifyingKey,
        current_version: impl Into<String>,
        channel: UpdateChannel,
    ) -> Self {
        Self {
            verifying_key,
            current_version: current_version.into(),
            channel,
        }
    }

    /// Everything that can be checked without the store: channel, signature and that the version
    /// is newer than the running one. The running version is compiled in, so a replayed older
    /// manifest cannot win.
    pub fn verify_offline(&self, manifest: &UpdateManifest) -> Result<(), UpdaterError> {
        if manifest.channel != self.channel {
            return Err(UpdaterError::ChannelMismatch);
        }
        let sig_bytes: [u8; 64] = manifest
            .signature
            .clone()
            .try_into()
            .map_err(|_| UpdaterError::InvalidSignature)?;
        self.verifying_key
            .verify(
                &canonical_manifest_bytes(manifest),
                &Signature::from_bytes(&sig_bytes),
            )
            .map_err(|_| UpdaterError::InvalidSignature)?;
        let current = SemVer::parse(&self.current_version)?;
        let candidate = SemVer::parse(&manifest.version)?;
        if candidate <= current {
            return Err(UpdaterError::DowngradeOrReplay(format!(
                "{} <= current {}",
                manifest.version, self.current_version
            )));
        }
        Ok(())
    }

    pub async fn verify_manifest(
        &self,
        repo: &dyn DesktopRepo,
        manifest: &UpdateManifest,
    ) -> Result<(), UpdaterError> {
        if manifest.channel != self.channel {
            return Err(UpdaterError::ChannelMismatch);
        }

        let sig_bytes: [u8; 64] = manifest
            .signature
            .clone()
            .try_into()
            .map_err(|_| UpdaterError::InvalidSignature)?;
        let sig = Signature::from_bytes(&sig_bytes);
        let msg = canonical_manifest_bytes(manifest);
        self.verifying_key
            .verify(&msg, &sig)
            .map_err(|_| UpdaterError::InvalidSignature)?;

        let current_sv = SemVer::parse(&self.current_version)?;
        let candidate_sv = SemVer::parse(&manifest.version)?;
        if candidate_sv <= current_sv {
            return Err(UpdaterError::DowngradeOrReplay(format!(
                "{} <= current {}",
                manifest.version, self.current_version
            )));
        }

        if let Some(prev) = repo.get_update_state().await? {
            let last_sv = SemVer::parse(&prev.last_manifest_version)?;
            if candidate_sv < last_sv {
                return Err(UpdaterError::DowngradeOrReplay(format!(
                    "{} < last seen {}",
                    manifest.version, prev.last_manifest_version
                )));
            }
            if manifest.pub_date <= prev.last_manifest_pub_date {
                return Err(UpdaterError::DowngradeOrReplay(
                    "manifest pub_date did not advance monotonically".into(),
                ));
            }
        }
        Ok(())
    }

    pub fn verify_payload_digest(
        &self,
        manifest: &UpdateManifest,
        bytes: &[u8],
    ) -> Result<(), UpdaterError> {
        let actual: [u8; 32] = Sha256::digest(bytes).into();
        if actual != manifest.sha256 {
            return Err(UpdaterError::DigestMismatch);
        }
        Ok(())
    }

    pub async fn stage_and_record(
        &self,
        repo: &dyn DesktopRepo,
        manifest: &UpdateManifest,
        previous_bundle_path: &Path,
        next_bundle_path: &Path,
        active_marker_path: &Path,
    ) -> Result<(), UpdaterError> {
        self.verify_manifest(repo, manifest).await?;
        repo.upsert_update_state(UpdateStateRecord {
            channel: self.channel,
            last_manifest_version: manifest.version.clone(),
            last_manifest_pub_date: manifest.pub_date,
            previous_bundle_path: Some(previous_bundle_path.to_string_lossy().to_string()),
        })
        .await?;
        fs::write(
            active_marker_path,
            next_bundle_path.to_string_lossy().as_bytes(),
        )
        .map_err(|e| UpdaterError::Io(e.to_string()))?;
        Ok(())
    }

    pub async fn verify_boot_health_or_rollback(
        &self,
        repo: &dyn DesktopRepo,
        active_marker_path: &Path,
        healthy: bool,
    ) -> Result<BootOutcome, UpdaterError> {
        let Some(state) = repo.get_update_state().await? else {
            return Ok(BootOutcome::NoPendingRollback);
        };
        if healthy {
            return Ok(BootOutcome::Healthy);
        }
        if let Some(prev) = state.previous_bundle_path {
            fs::write(active_marker_path, prev.as_bytes())
                .map_err(|e| UpdaterError::Io(e.to_string()))?;
            return Ok(BootOutcome::RolledBack);
        }
        Ok(BootOutcome::NoPendingRollback)
    }
}
