//! What a bot computer needs from its driver beyond [`SandboxDriver`]: the live terminal, the
//! browser, the desktop, and housekeeping. All of the live parts run over the guest's
//! authenticated channel, so a driver only has to hand over the [`HostChannelSession`] and
//! containers and microVMs behave the same.

use std::sync::Arc;

use async_trait::async_trait;
use tokio::sync::Mutex;
use uggla_core::SandboxId;
use uuid::Uuid;

use crate::driver::{DriverError, SandboxDriver};
use crate::egress::EgressPolicyConfig;
use crate::host_channel::HostChannelSession;

#[async_trait]
pub trait ComputerDriver: SandboxDriver {
    /// The running guest's channel.
    async fn session_for(
        &self,
        sandbox_id: SandboxId,
    ) -> Result<Arc<Mutex<HostChannelSession>>, DriverError>;

    /// Removes a computer, also one an earlier process left behind. The bot's files are kept.
    async fn remove_stale(&self, sandbox_id: SandboxId);

    /// Replaces a running computer's site rules; the next connection uses them. False when the
    /// computer is not known.
    async fn set_egress_policy(&self, sandbox_id: SandboxId, policy: EgressPolicyConfig) -> bool;

    /// Whether the bot's workspace is a folder on this machine. When it is not, its files can
    /// only be reached through the running guest.
    fn workspace_on_host(&self) -> bool {
        false
    }

    /// Whether the bot can become root inside its computer. Only a guest with its own kernel
    /// may say yes.
    fn bot_can_be_root(&self) -> bool {
        false
    }

    /// Removes the computers an earlier process of this same server left running.
    async fn remove_leftovers(&self) -> Result<usize, DriverError> {
        Ok(0)
    }

    /// Whether whatever runs the computers is root on this machine, so that a program that broke
    /// out of one would be root too. False when that is not known.
    async fn host_is_root(&self) -> bool {
        false
    }

    /// Deletes what the driver itself keeps for a bot after its computer is gone.
    async fn forget_bot(&self, _bot_id: Uuid) -> Result<(), DriverError> {
        Ok(())
    }

    async fn pty_open(&self, sandbox_id: SandboxId, session_id: Uuid) -> Result<(), DriverError> {
        let session = self.session_for(sandbox_id).await?;
        let mut guard = session.lock().await;
        guard.pty_open(session_id, 120, 32).await
    }

    async fn pty_input(
        &self,
        sandbox_id: SandboxId,
        session_id: Uuid,
        data: Vec<u8>,
    ) -> Result<Vec<u8>, DriverError> {
        let session = self.session_for(sandbox_id).await?;
        let mut guard = session.lock().await;
        guard.pty_input(session_id, data).await
    }

    async fn pty_read(
        &self,
        sandbox_id: SandboxId,
        session_id: Uuid,
    ) -> Result<Vec<u8>, DriverError> {
        let session = self.session_for(sandbox_id).await?;
        let mut guard = session.lock().await;
        guard.pty_read(session_id).await
    }

    async fn pty_close(&self, sandbox_id: SandboxId, session_id: Uuid) -> Result<(), DriverError> {
        let session = self.session_for(sandbox_id).await?;
        let mut guard = session.lock().await;
        guard.pty_close(session_id).await
    }

    async fn browser_open(
        &self,
        sandbox_id: SandboxId,
        url: &str,
        max_tabs: u32,
    ) -> Result<crate::host_channel::BrowserOpenOutput, DriverError> {
        let session = self.session_for(sandbox_id).await?;
        let mut guard = session.lock().await;
        guard.browser_open(url, max_tabs).await
    }

    async fn browser_back(
        &self,
        sandbox_id: SandboxId,
    ) -> Result<crate::host_channel::BrowserOpenOutput, DriverError> {
        let session = self.session_for(sandbox_id).await?;
        let mut guard = session.lock().await;
        guard.browser_back().await
    }

    async fn browser_read(
        &self,
        sandbox_id: SandboxId,
        offset: u64,
        limit: u64,
    ) -> Result<crate::host_channel::BrowserReadOutput, DriverError> {
        let session = self.session_for(sandbox_id).await?;
        let mut guard = session.lock().await;
        guard.browser_read(offset, limit).await
    }

    async fn browser_snapshot(
        &self,
        sandbox_id: SandboxId,
        page_id: &str,
    ) -> Result<crate::cdp::AxSnapshot, DriverError> {
        let session = self.session_for(sandbox_id).await?;
        let mut guard = session.lock().await;
        guard.browser_snapshot(page_id).await
    }

    async fn browser_act(
        &self,
        sandbox_id: SandboxId,
        element_ref: crate::cdp::ElementRef,
        action: crate::cdp::CdpActionKind,
    ) -> Result<String, DriverError> {
        let session = self.session_for(sandbox_id).await?;
        let mut guard = session.lock().await;
        guard.browser_act(element_ref, action).await
    }

    /// [`Self::browser_act`] with a cap on how long the guest waits for the element to be
    /// ready. The session stays locked for the wait, so Live View frames pause during it.
    async fn browser_act_within(
        &self,
        sandbox_id: SandboxId,
        element_ref: crate::cdp::ElementRef,
        action: crate::cdp::CdpActionKind,
        wait_ms: Option<u32>,
    ) -> Result<String, DriverError> {
        let session = self.session_for(sandbox_id).await?;
        let mut guard = session.lock().await;
        guard.browser_act_within(element_ref, action, wait_ms).await
    }

    async fn browser_logs(
        &self,
        sandbox_id: SandboxId,
        since: u64,
        max: u32,
        min_level: crate::browser_logs::BrowserLogLevel,
    ) -> Result<crate::browser_logs::BrowserLogsOutput, DriverError> {
        let session = self.session_for(sandbox_id).await?;
        let mut guard = session.lock().await;
        guard.browser_logs(since, max, min_level).await
    }

    async fn browser_qa(
        &self,
        sandbox_id: SandboxId,
        op: crate::browser_qa::BrowserQaOp,
    ) -> Result<crate::browser_qa::BrowserQaOutput, DriverError> {
        let session = self.session_for(sandbox_id).await?;
        let mut guard = session.lock().await;
        guard.browser_qa(op).await
    }

    async fn desktop_input_pointer(
        &self,
        sandbox_id: SandboxId,
        x: u32,
        y: u32,
        button: u8,
    ) -> Result<(), DriverError> {
        let session = self.session_for(sandbox_id).await?;
        let mut guard = session.lock().await;
        guard.desktop_input_pointer(x, y, button).await
    }

    async fn desktop_input_key(
        &self,
        sandbox_id: SandboxId,
        key: &str,
        pressed: bool,
    ) -> Result<(), DriverError> {
        let session = self.session_for(sandbox_id).await?;
        let mut guard = session.lock().await;
        guard.desktop_input_key(key, pressed).await
    }

    async fn desktop_input_scroll(
        &self,
        sandbox_id: SandboxId,
        dx: i32,
        dy: i32,
    ) -> Result<(), DriverError> {
        let session = self.session_for(sandbox_id).await?;
        let mut guard = session.lock().await;
        guard.desktop_input_scroll(dx, dy).await
    }

    async fn desktop_input_release(&self, sandbox_id: SandboxId) -> Result<(), DriverError> {
        let session = self.session_for(sandbox_id).await?;
        let mut guard = session.lock().await;
        guard.desktop_input_release().await
    }

    async fn browser_input_pointer(
        &self,
        sandbox_id: SandboxId,
        x: u32,
        y: u32,
        button: u8,
    ) -> Result<(), DriverError> {
        let session = self.session_for(sandbox_id).await?;
        let mut guard = session.lock().await;
        guard.browser_input_pointer(x, y, button).await
    }

    async fn browser_input_key(
        &self,
        sandbox_id: SandboxId,
        key: &str,
        pressed: bool,
    ) -> Result<(), DriverError> {
        let session = self.session_for(sandbox_id).await?;
        let mut guard = session.lock().await;
        guard.browser_input_key(key, pressed).await
    }

    async fn browser_input_scroll(
        &self,
        sandbox_id: SandboxId,
        dx: i32,
        dy: i32,
    ) -> Result<(), DriverError> {
        let session = self.session_for(sandbox_id).await?;
        let mut guard = session.lock().await;
        guard.browser_input_scroll(dx, dy).await
    }

    /// The whole virtual desktop as a JPEG (see [`HostChannelSession::desktop_screenshot`]).
    async fn desktop_screenshot(
        &self,
        sandbox_id: SandboxId,
        force: bool,
    ) -> Result<crate::stream::DesktopScreen, DriverError> {
        let session = self.session_for(sandbox_id).await?;
        let mut guard = session.lock().await;
        guard.desktop_screenshot(force).await
    }

    async fn profile_seal(&self, sandbox_id: SandboxId) -> Result<Vec<u8>, DriverError> {
        let session = self.session_for(sandbox_id).await?;
        let mut guard = session.lock().await;
        guard.profile_seal().await
    }

    async fn profile_restore(
        &self,
        sandbox_id: SandboxId,
        archive_bytes: Vec<u8>,
    ) -> Result<(), DriverError> {
        let session = self.session_for(sandbox_id).await?;
        let mut guard = session.lock().await;
        guard.profile_restore(archive_bytes).await
    }

    async fn fill_secret(
        &self,
        sandbox_id: SandboxId,
        element_ref: crate::cdp::ElementRef,
        bound_origin: String,
        nonce: [u8; 16],
        secret_bytes: Vec<u8>,
        any_field: bool,
    ) -> Result<(bool, String), DriverError> {
        let session = self.session_for(sandbox_id).await?;
        let mut guard = session.lock().await;
        guard
            .fill_secret(element_ref, bound_origin, nonce, secret_bytes, any_field)
            .await
    }
}
