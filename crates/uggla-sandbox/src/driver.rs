use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::PathBuf;

use async_trait::async_trait;
use thiserror::Error;
use uggla_core::SandboxId;
use uuid::Uuid;

use crate::egress::EgressPolicyConfig;
use crate::gpu::DriverCapabilities;
use crate::protocol::{ExecResult, HealthResult, ProtocolErrorCode};

#[derive(Debug, Clone, PartialEq)]
pub struct SandboxQuota {
    pub cpu_cores: f64,
    pub memory_bytes: u64,
    pub pids_limit: i64,
    pub disk_bytes: u64,
}

impl Default for SandboxQuota {
    fn default() -> Self {
        Self {
            cpu_cores: 1.0,
            memory_bytes: 512 * 1024 * 1024,
            pids_limit: 128,
            disk_bytes: 2 * 1024 * 1024 * 1024,
        }
    }
}

/// Tenant trust tier checked before admitting a sandbox onto `ContainerDriver`.
///
/// Constitution Principle III / security checklist CHK004: hosted untrusted public
/// tenants MUST NOT run on container isolation; only staff dogfood (or self-host local)
/// is admitted onto `ContainerDriver` until microVM drivers land in S5.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TenantTrustTier {
    SelfHostLocal,
    StaffDogfood,
    UntrustedPublic,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IsolationKind {
    Container,
    MicroVm,
}

/// Enforces S1 hosted admission rules for sandbox drivers.
pub const fn check_driver_admission(
    tier: TenantTrustTier,
    driver: IsolationKind,
) -> Result<(), &'static str> {
    // Every pair is spelled out, with no wildcard, so a new tier or isolation kind can't be
    // admitted by default: the compiler asks for a decision (spec 008, R1).
    match (tier, driver) {
        (TenantTrustTier::UntrustedPublic, IsolationKind::Container) => Err(
            "untrusted public tenants require microVM isolation (ContainerDriver is dogfood-only)",
        ),
        (TenantTrustTier::UntrustedPublic, IsolationKind::MicroVm)
        | (TenantTrustTier::StaffDogfood, IsolationKind::Container | IsolationKind::MicroVm)
        | (TenantTrustTier::SelfHostLocal, IsolationKind::Container | IsolationKind::MicroVm) => {
            Ok(())
        }
    }
}

#[derive(Clone)]
pub struct SandboxSpec {
    pub sandbox_id: SandboxId,
    pub bot_id: Uuid,
    pub image: String,
    pub workspace_dir: PathBuf,
    pub channel_dir: PathBuf,
    pub egress_proxy_addr: SocketAddr,
    pub egress_policy: EgressPolicyConfig,
    pub start_token: [u8; 32],
    pub quotas: SandboxQuota,
}

impl std::fmt::Debug for SandboxSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SandboxSpec")
            .field("sandbox_id", &self.sandbox_id)
            .field("bot_id", &self.bot_id)
            .field("image", &self.image)
            .field("workspace_dir", &self.workspace_dir)
            .field("channel_dir", &self.channel_dir)
            .field("egress_proxy_addr", &self.egress_proxy_addr)
            .field("start_token", &"[REDACTED]")
            .field("quotas", &self.quotas)
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SandboxStatus {
    Created,
    Running,
    Stopped,
}

#[derive(Debug, Error)]
pub enum DriverError {
    #[error("sandbox {0} not found")]
    NotFound(SandboxId),
    #[error("channel protocol error ({code:?}): {message}")]
    Protocol {
        code: ProtocolErrorCode,
        message: String,
    },
    /// The computer understood the request and would not or could not do it, for example because
    /// a page changed. The text says why; nothing is wrong with the channel.
    #[error("{0}")]
    Refused(String),
    #[error("secret environment variable `{0}` is forbidden in sandbox spec")]
    SecretEnvRejected(String),
    #[error("channel disconnected")]
    Disconnected,
    #[error("container runtime error: {0}")]
    Runtime(String),
    /// The requested isolation can't be provided on this host. Callers must report it and
    /// must not fall back to a weaker driver.
    #[error("microVM isolation unavailable: {0}")]
    IsolationUnavailable(String),
}

impl DriverError {
    #[must_use]
    pub const fn code(&self) -> Option<ProtocolErrorCode> {
        match self {
            Self::Protocol { code, .. } => Some(*code),
            _ => None,
        }
    }
}

const FORBIDDEN_SECRET_ENV_PATTERNS: &[&str] = &[
    "API_KEY",
    "SECRET",
    "TOKEN",
    "PASSWORD",
    "PRIVATE_KEY",
    "CREDENTIAL",
];

/// Rejects sandbox env vars whose names look like secrets. Shared by every driver.
pub fn validate_no_secret_env(env: &BTreeMap<String, String>) -> Result<(), DriverError> {
    for key in env.keys() {
        let upper = key.to_ascii_uppercase();
        if FORBIDDEN_SECRET_ENV_PATTERNS
            .iter()
            .any(|pat| upper.contains(pat))
        {
            return Err(DriverError::SecretEnvRejected(key.clone()));
        }
    }
    Ok(())
}

/// Admission for a concrete driver: what it says it isolates with, checked against the tenant.
pub fn admit_driver(tier: TenantTrustTier, driver: &dyn SandboxDriver) -> Result<(), &'static str> {
    check_driver_admission(tier, driver.isolation())
}

#[async_trait]
pub trait SandboxDriver: Send + Sync {
    /// What this driver isolates guests with. The default is the weakest kind, so a driver that
    /// forgets to say is treated as a container by admission.
    fn isolation(&self) -> IsolationKind {
        IsolationKind::Container
    }

    /// Static driver capabilities (Firecracker always reports `gpu: false`).
    fn capabilities(&self) -> DriverCapabilities {
        DriverCapabilities::default()
    }

    async fn create(&self, spec: SandboxSpec) -> Result<(), DriverError>;
    async fn start(&self, sandbox_id: SandboxId) -> Result<(), DriverError>;
    async fn stop(&self, sandbox_id: SandboxId) -> Result<(), DriverError>;
    async fn destroy(&self, sandbox_id: SandboxId) -> Result<(), DriverError>;

    async fn exec(
        &self,
        sandbox_id: SandboxId,
        cmd: &str,
        args: &[String],
        env: BTreeMap<String, String>,
        cwd: Option<String>,
        timeout_ms: u64,
        stdin: Option<Vec<u8>>,
    ) -> Result<ExecResult, DriverError>;

    async fn put_file(
        &self,
        sandbox_id: SandboxId,
        rel_path: &str,
        data: &[u8],
    ) -> Result<(), DriverError>;

    async fn get_file(&self, sandbox_id: SandboxId, rel_path: &str)
    -> Result<Vec<u8>, DriverError>;

    async fn screenshot(&self, sandbox_id: SandboxId) -> Result<Vec<u8>, DriverError>;
    async fn health(&self, sandbox_id: SandboxId) -> Result<HealthResult, DriverError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn driver_error_code_and_admission_work() {
        assert_eq!(DriverError::Disconnected.code(), None);
        assert_eq!(
            DriverError::Protocol {
                code: ProtocolErrorCode::Timeout,
                message: "t".into(),
            }
            .code(),
            Some(ProtocolErrorCode::Timeout)
        );
        assert!(
            check_driver_admission(TenantTrustTier::StaffDogfood, IsolationKind::Container).is_ok()
        );
        assert!(
            check_driver_admission(TenantTrustTier::UntrustedPublic, IsolationKind::Container)
                .is_err()
        );
    }

    #[test]
    fn only_untrusted_tenants_on_containers_are_refused() {
        let tiers = [
            TenantTrustTier::SelfHostLocal,
            TenantTrustTier::StaffDogfood,
            TenantTrustTier::UntrustedPublic,
        ];
        for tier in tiers {
            for kind in [IsolationKind::Container, IsolationKind::MicroVm] {
                let refused =
                    tier == TenantTrustTier::UntrustedPublic && kind == IsolationKind::Container;
                assert_eq!(
                    check_driver_admission(tier, kind).is_err(),
                    refused,
                    "{tier:?} on {kind:?}"
                );
            }
        }
    }
}
