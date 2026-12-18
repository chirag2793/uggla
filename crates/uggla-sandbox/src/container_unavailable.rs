//! The container driver on hosts without Unix domain sockets (Windows).
//!
//! The real driver talks to `sandboxd` over a Unix socket bind-mounted into the container, so it
//! cannot run here yet. This stand-in has the same API so the host builds, but it can never be
//! constructed: [`ContainerDriver::connect_local_defaults`] always fails with a plain message.
//! Every other method takes `&self` of an uninhabited type, so none of them can run. Nothing
//! falls back to running bot code unsandboxed.

use std::collections::BTreeMap;
use std::convert::Infallible;

use async_trait::async_trait;
use uggla_core::SandboxId;

use crate::browser_output::{BrowserOpenOutput, BrowserReadOutput};
use crate::driver::{DriverError, SandboxDriver, SandboxSpec};
use crate::protocol::{ExecResult, HealthResult};

/// Why bot computers are off on this host.
pub const UNAVAILABLE_MESSAGE: &str = "Bot computers are not available on Windows yet: the \
     container driver needs Unix sockets. Run the server without UGGLA_SANDBOX, or run it \
     under WSL2 for bot computers.";

/// Stand-in for the container driver. It cannot be constructed.
pub struct ContainerDriver {
    never: Infallible,
}

impl std::fmt::Debug for ContainerDriver {
    fn fmt(&self, _: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.never {}
    }
}

impl ContainerDriver {
    /// Always fails on this host; see [`UNAVAILABLE_MESSAGE`].
    pub fn connect_local_defaults() -> Result<Self, DriverError> {
        Err(DriverError::Runtime(UNAVAILABLE_MESSAGE.to_string()))
    }

    /// Always fails on this host; see [`UNAVAILABLE_MESSAGE`].
    pub fn connect_podman() -> Result<Self, DriverError> {
        Err(DriverError::Runtime(UNAVAILABLE_MESSAGE.to_string()))
    }

    pub async fn set_egress_policy(
        &self,
        _sandbox_id: SandboxId,
        _policy: crate::egress::EgressPolicyConfig,
    ) -> bool {
        match self.never {}
    }

    #[must_use]
    pub fn with_browser(self, _enabled: bool) -> Self {
        match self.never {}
    }

    #[must_use]
    pub fn with_browser_on_desktop(self, _enabled: bool) -> Self {
        match self.never {}
    }

    /// The same check the real driver runs before every `Exec`.
    pub fn validate_no_secret_env(env: &BTreeMap<String, String>) -> Result<(), DriverError> {
        crate::driver::validate_no_secret_env(env)
    }

    pub async fn remove_stale(&self, _sandbox_id: SandboxId) {
        match self.never {}
    }

    pub async fn pty_open(
        &self,
        _sandbox_id: SandboxId,
        _session_id: uuid::Uuid,
    ) -> Result<(), DriverError> {
        match self.never {}
    }

    pub async fn pty_input(
        &self,
        _sandbox_id: SandboxId,
        _session_id: uuid::Uuid,
        _data: Vec<u8>,
    ) -> Result<Vec<u8>, DriverError> {
        match self.never {}
    }

    pub async fn pty_read(
        &self,
        _sandbox_id: SandboxId,
        _session_id: uuid::Uuid,
    ) -> Result<Vec<u8>, DriverError> {
        match self.never {}
    }

    pub async fn pty_close(
        &self,
        _sandbox_id: SandboxId,
        _session_id: uuid::Uuid,
    ) -> Result<(), DriverError> {
        match self.never {}
    }

    pub async fn browser_open(
        &self,
        _sandbox_id: SandboxId,
        _url: &str,
        _max_tabs: u32,
    ) -> Result<BrowserOpenOutput, DriverError> {
        match self.never {}
    }

    pub async fn browser_back(
        &self,
        _sandbox_id: SandboxId,
    ) -> Result<BrowserOpenOutput, DriverError> {
        match self.never {}
    }

    pub async fn browser_read(
        &self,
        _sandbox_id: SandboxId,
        _offset: u64,
        _limit: u64,
    ) -> Result<BrowserReadOutput, DriverError> {
        match self.never {}
    }

    pub async fn browser_snapshot(
        &self,
        _sandbox_id: SandboxId,
        _page_id: &str,
    ) -> Result<crate::cdp::AxSnapshot, DriverError> {
        match self.never {}
    }

    pub async fn browser_act(
        &self,
        _sandbox_id: SandboxId,
        _element_ref: crate::cdp::ElementRef,
        _action: crate::cdp::CdpActionKind,
    ) -> Result<String, DriverError> {
        match self.never {}
    }

    pub async fn browser_act_within(
        &self,
        _sandbox_id: SandboxId,
        _element_ref: crate::cdp::ElementRef,
        _action: crate::cdp::CdpActionKind,
        _wait_ms: Option<u32>,
    ) -> Result<String, DriverError> {
        match self.never {}
    }

    pub async fn browser_logs(
        &self,
        _sandbox_id: SandboxId,
        _since: u64,
        _max: u32,
        _min_level: crate::browser_logs::BrowserLogLevel,
    ) -> Result<crate::browser_logs::BrowserLogsOutput, DriverError> {
        match self.never {}
    }

    pub async fn browser_qa(
        &self,
        _sandbox_id: SandboxId,
        _op: crate::browser_qa::BrowserQaOp,
    ) -> Result<crate::browser_qa::BrowserQaOutput, DriverError> {
        match self.never {}
    }

    pub async fn desktop_input_pointer(
        &self,
        _sandbox_id: SandboxId,
        _x: u32,
        _y: u32,
        _button: u8,
    ) -> Result<(), DriverError> {
        match self.never {}
    }

    pub async fn desktop_input_key(
        &self,
        _sandbox_id: SandboxId,
        _key: &str,
        _pressed: bool,
    ) -> Result<(), DriverError> {
        match self.never {}
    }

    pub async fn desktop_input_scroll(
        &self,
        _sandbox_id: SandboxId,
        _dx: i32,
        _dy: i32,
    ) -> Result<(), DriverError> {
        match self.never {}
    }

    pub async fn desktop_input_release(&self, _sandbox_id: SandboxId) -> Result<(), DriverError> {
        match self.never {}
    }

    pub async fn browser_input_pointer(
        &self,
        _sandbox_id: SandboxId,
        _x: u32,
        _y: u32,
        _button: u8,
    ) -> Result<(), DriverError> {
        match self.never {}
    }

    pub async fn browser_input_key(
        &self,
        _sandbox_id: SandboxId,
        _key: &str,
        _pressed: bool,
    ) -> Result<(), DriverError> {
        match self.never {}
    }

    pub async fn browser_input_scroll(
        &self,
        _sandbox_id: SandboxId,
        _dx: i32,
        _dy: i32,
    ) -> Result<(), DriverError> {
        match self.never {}
    }

    pub async fn desktop_screenshot(
        &self,
        _sandbox_id: SandboxId,
        _force: bool,
    ) -> Result<crate::stream::DesktopScreen, DriverError> {
        match self.never {}
    }

    pub async fn profile_seal(&self, _sandbox_id: SandboxId) -> Result<Vec<u8>, DriverError> {
        match self.never {}
    }

    pub async fn profile_restore(
        &self,
        _sandbox_id: SandboxId,
        _archive_bytes: Vec<u8>,
    ) -> Result<(), DriverError> {
        match self.never {}
    }

    pub async fn fill_secret(
        &self,
        _sandbox_id: SandboxId,
        _element_ref: crate::cdp::ElementRef,
        _bound_origin: String,
        _nonce: [u8; 16],
        _secret_bytes: Vec<u8>,
    ) -> Result<(bool, String), DriverError> {
        match self.never {}
    }
}

#[async_trait]
impl SandboxDriver for ContainerDriver {
    async fn create(&self, _spec: SandboxSpec) -> Result<(), DriverError> {
        match self.never {}
    }

    async fn start(&self, _sandbox_id: SandboxId) -> Result<(), DriverError> {
        match self.never {}
    }

    async fn stop(&self, _sandbox_id: SandboxId) -> Result<(), DriverError> {
        match self.never {}
    }

    async fn destroy(&self, _sandbox_id: SandboxId) -> Result<(), DriverError> {
        match self.never {}
    }

    async fn exec(
        &self,
        _sandbox_id: SandboxId,
        _cmd: &str,
        _args: &[String],
        _env: BTreeMap<String, String>,
        _cwd: Option<String>,
        _timeout_ms: u64,
        _stdin: Option<Vec<u8>>,
    ) -> Result<ExecResult, DriverError> {
        match self.never {}
    }

    async fn put_file(
        &self,
        _sandbox_id: SandboxId,
        _rel_path: &str,
        _data: &[u8],
    ) -> Result<(), DriverError> {
        match self.never {}
    }

    async fn get_file(
        &self,
        _sandbox_id: SandboxId,
        _rel_path: &str,
    ) -> Result<Vec<u8>, DriverError> {
        match self.never {}
    }

    async fn screenshot(&self, _sandbox_id: SandboxId) -> Result<Vec<u8>, DriverError> {
        match self.never {}
    }

    async fn health(&self, _sandbox_id: SandboxId) -> Result<HealthResult, DriverError> {
        match self.never {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_never_connects_and_says_why() {
        let err = ContainerDriver::connect_local_defaults().unwrap_err();
        assert!(err.to_string().contains("not available on Windows"));
    }

    #[test]
    fn the_secret_env_check_still_runs() {
        let mut bad = BTreeMap::new();
        bad.insert("OPENAI_API_KEY".to_string(), "v".to_string());
        assert!(matches!(
            ContainerDriver::validate_no_secret_env(&bad),
            Err(DriverError::SecretEnvRejected(_))
        ));
    }
}
