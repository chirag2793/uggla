pub mod detect_docker;
#[cfg(all(feature = "firecracker", target_os = "linux"))]
pub mod firecracker;
pub mod hyperv;
pub mod hyperv_windows;
pub mod vz;
pub mod vz_macos;
pub mod whpx_qemu;
pub mod wsl2;

use std::collections::BTreeMap;
use std::path::Path;

use async_trait::async_trait;
use tokio::sync::Mutex;
use uggla_core::SandboxId;

use crate::driver::{
    DriverError, IsolationKind, SandboxDriver, SandboxSpec, validate_no_secret_env,
};
use crate::protocol::{ExecResult, HealthResult, ProtocolErrorCode};

const STUB_PNG_1X1: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4,
    0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00, 0x01, 0x00, 0x00,
    0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE,
    0x42, 0x60, 0x82,
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriverIsolationMetadata {
    pub driver_name: String,
    pub host_os: String,
    pub kind: IsolationKind,
    pub weaker_isolation_warning: Option<String>,
}

#[async_trait]
pub trait OsDriverBackend: Send + Sync {
    async fn provision(&self, spec: &SandboxSpec) -> Result<(), DriverError>;
    async fn boot(&self, sandbox_id: SandboxId) -> Result<(), DriverError>;
    async fn shutdown(&self, sandbox_id: SandboxId) -> Result<(), DriverError>;
    async fn teardown(&self, sandbox_id: SandboxId) -> Result<(), DriverError>;
    async fn run_exec(
        &self,
        sandbox_id: SandboxId,
        cmd: &str,
        args: &[String],
        env: &BTreeMap<String, String>,
        cwd: Option<&str>,
        timeout_ms: u64,
        stdin: Option<&[u8]>,
    ) -> Result<ExecResult, DriverError>;
    async fn write_file(
        &self,
        sandbox_id: SandboxId,
        rel_path: &str,
        data: &[u8],
    ) -> Result<(), DriverError>;
    async fn read_file(
        &self,
        sandbox_id: SandboxId,
        rel_path: &str,
    ) -> Result<Vec<u8>, DriverError>;
    async fn capture_screen(&self, sandbox_id: SandboxId) -> Result<Vec<u8>, DriverError>;
    async fn probe_health(&self, sandbox_id: SandboxId) -> Result<HealthResult, DriverError>;
}

pub fn validate_rel_path(rel_path: &str) -> Result<(), DriverError> {
    let p = Path::new(rel_path);
    if p.is_absolute()
        || rel_path.is_empty()
        || p.components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(DriverError::Protocol {
            code: ProtocolErrorCode::PathEscape,
            message: format!("path escape rejected: {rel_path}"),
        });
    }
    Ok(())
}

/// Shared state/enforcement core reused by VzDriver, Wsl2Driver, HyperVDriver, and WhpxQemuDriver.
pub struct ManagedDriverCore<B> {
    pub backend: B,
    sandboxes: Mutex<BTreeMap<SandboxId, bool>>,
}

impl<B> ManagedDriverCore<B> {
    #[must_use]
    pub fn new(backend: B) -> Self {
        Self {
            backend,
            sandboxes: Mutex::new(BTreeMap::new()),
        }
    }

    async fn ensure_running(&self, id: SandboxId) -> Result<(), DriverError> {
        let map = self.sandboxes.lock().await;
        match map.get(&id).copied() {
            Some(true) => Ok(()),
            Some(false) => Err(DriverError::Disconnected),
            None => Err(DriverError::NotFound(id)),
        }
    }
}

#[async_trait]
impl<B: OsDriverBackend> SandboxDriver for ManagedDriverCore<B> {
    async fn create(&self, spec: SandboxSpec) -> Result<(), DriverError> {
        let id = spec.sandbox_id;
        self.backend.provision(&spec).await?;
        self.sandboxes.lock().await.insert(id, false);
        Ok(())
    }

    async fn start(&self, sandbox_id: SandboxId) -> Result<(), DriverError> {
        if !self.sandboxes.lock().await.contains_key(&sandbox_id) {
            return Err(DriverError::NotFound(sandbox_id));
        }
        self.backend.boot(sandbox_id).await?;
        self.sandboxes.lock().await.insert(sandbox_id, true);
        Ok(())
    }

    async fn stop(&self, sandbox_id: SandboxId) -> Result<(), DriverError> {
        if !self.sandboxes.lock().await.contains_key(&sandbox_id) {
            return Err(DriverError::NotFound(sandbox_id));
        }
        self.backend.shutdown(sandbox_id).await?;
        self.sandboxes.lock().await.insert(sandbox_id, false);
        Ok(())
    }

    async fn destroy(&self, sandbox_id: SandboxId) -> Result<(), DriverError> {
        if self.sandboxes.lock().await.remove(&sandbox_id).is_none() {
            return Err(DriverError::NotFound(sandbox_id));
        }
        self.backend.teardown(sandbox_id).await
    }

    async fn exec(
        &self,
        sandbox_id: SandboxId,
        cmd: &str,
        args: &[String],
        env: BTreeMap<String, String>,
        cwd: Option<String>,
        timeout_ms: u64,
        stdin: Option<Vec<u8>>,
    ) -> Result<ExecResult, DriverError> {
        validate_no_secret_env(&env)?;
        self.ensure_running(sandbox_id).await?;
        self.backend
            .run_exec(
                sandbox_id,
                cmd,
                args,
                &env,
                cwd.as_deref(),
                timeout_ms,
                stdin.as_deref(),
            )
            .await
    }

    async fn put_file(
        &self,
        sandbox_id: SandboxId,
        rel_path: &str,
        data: &[u8],
    ) -> Result<(), DriverError> {
        validate_rel_path(rel_path)?;
        self.ensure_running(sandbox_id).await?;
        self.backend.write_file(sandbox_id, rel_path, data).await
    }

    async fn get_file(
        &self,
        sandbox_id: SandboxId,
        rel_path: &str,
    ) -> Result<Vec<u8>, DriverError> {
        validate_rel_path(rel_path)?;
        self.ensure_running(sandbox_id).await?;
        self.backend.read_file(sandbox_id, rel_path).await
    }

    async fn screenshot(&self, sandbox_id: SandboxId) -> Result<Vec<u8>, DriverError> {
        self.ensure_running(sandbox_id).await?;
        self.backend.capture_screen(sandbox_id).await
    }

    async fn health(&self, sandbox_id: SandboxId) -> Result<HealthResult, DriverError> {
        self.ensure_running(sandbox_id).await?;
        self.backend.probe_health(sandbox_id).await
    }
}

/// Shared deterministic simulated backend for cross-platform contract verification when
/// native hypervisor hardware (Apple VZ / Windows WSL2 / Hyper-V / WHPX) is unavailable.
#[derive(Default)]
pub struct SimulatedBackend {
    files: Mutex<BTreeMap<SandboxId, BTreeMap<String, Vec<u8>>>>,
}

#[async_trait]
impl OsDriverBackend for SimulatedBackend {
    async fn provision(&self, spec: &SandboxSpec) -> Result<(), DriverError> {
        self.files
            .lock()
            .await
            .insert(spec.sandbox_id, BTreeMap::new());
        Ok(())
    }

    async fn boot(&self, _sandbox_id: SandboxId) -> Result<(), DriverError> {
        Ok(())
    }

    async fn shutdown(&self, _sandbox_id: SandboxId) -> Result<(), DriverError> {
        Ok(())
    }

    async fn teardown(&self, sandbox_id: SandboxId) -> Result<(), DriverError> {
        self.files.lock().await.remove(&sandbox_id);
        Ok(())
    }

    async fn run_exec(
        &self,
        _sandbox_id: SandboxId,
        cmd: &str,
        args: &[String],
        _env: &BTreeMap<String, String>,
        _cwd: Option<&str>,
        _timeout_ms: u64,
        _stdin: Option<&[u8]>,
    ) -> Result<ExecResult, DriverError> {
        Ok(ExecResult {
            exit_code: 0,
            stdout: format!("{cmd} {}", args.join(" ")).into_bytes(),
            stderr: Vec::new(),
            truncated: false,
        })
    }

    async fn write_file(
        &self,
        sandbox_id: SandboxId,
        rel_path: &str,
        data: &[u8],
    ) -> Result<(), DriverError> {
        let mut map = self.files.lock().await;
        let files = map
            .get_mut(&sandbox_id)
            .ok_or(DriverError::NotFound(sandbox_id))?;
        files.insert(rel_path.to_string(), data.to_vec());
        Ok(())
    }

    async fn read_file(
        &self,
        sandbox_id: SandboxId,
        rel_path: &str,
    ) -> Result<Vec<u8>, DriverError> {
        let map = self.files.lock().await;
        let files = map
            .get(&sandbox_id)
            .ok_or(DriverError::NotFound(sandbox_id))?;
        files
            .get(rel_path)
            .cloned()
            .ok_or_else(|| DriverError::Protocol {
                code: ProtocolErrorCode::Io,
                message: format!("missing file {rel_path}"),
            })
    }

    async fn capture_screen(&self, _sandbox_id: SandboxId) -> Result<Vec<u8>, DriverError> {
        Ok(STUB_PNG_1X1.to_vec())
    }

    async fn probe_health(&self, _sandbox_id: SandboxId) -> Result<HealthResult, DriverError> {
        Ok(HealthResult {
            uptime_secs: 1,
            load_avg_1m: 0.05,
            disk_free_bytes: 256 * 1024 * 1024,
        })
    }
}
