//! What a bot computer needs from its driver beyond [`SandboxDriver`]: the live terminal, the
//! browser, the desktop, and housekeeping. All of the live parts run over the guest's
//! authenticated channel, so a driver only has to hand over the [`HostChannelSession`] and
//! containers and microVMs behave the same.

use std::sync::Arc;

use async_trait::async_trait;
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
    ) -> Result<Arc<HostChannelSession>, DriverError>;

    /// Whether the browser has a container of its own, so commands can't read its profile.
    fn browser_apart(&self) -> bool {
        false
    }

    /// The channel to the guest the browser is in, started if need be.
    async fn browser_session_for(
        &self,
        sandbox_id: SandboxId,
    ) -> Result<Arc<HostChannelSession>, DriverError> {
        self.session_for(sandbox_id).await
    }

    /// Whether the browser was used since the computer started. Doesn't start it.
    async fn browser_is_up(&self, _sandbox_id: SandboxId) -> bool {
        true
    }

    /// Whether a saved profile should be put back. False when the browser kept its own.
    async fn wants_saved_profile(&self, _sandbox_id: SandboxId) -> bool {
        true
    }

    /// Deletes what the browser keeps outside the workspace. Its computer must be stopped.
    async fn forget_browser(&self, _bot_id: Uuid) -> Result<(), DriverError> {
        Ok(())
    }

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
        let guest = self.session_for(sandbox_id).await?;
        guest.pty_open(session_id, 120, 32).await
    }

    async fn pty_input(
        &self,
        sandbox_id: SandboxId,
        session_id: Uuid,
        data: Vec<u8>,
    ) -> Result<Vec<u8>, DriverError> {
        let guest = self.session_for(sandbox_id).await?;
        guest.pty_input(session_id, data).await
    }

    async fn pty_read(
        &self,
        sandbox_id: SandboxId,
        session_id: Uuid,
    ) -> Result<Vec<u8>, DriverError> {
        let guest = self.session_for(sandbox_id).await?;
        guest.pty_read(session_id).await
    }

    async fn pty_close(&self, sandbox_id: SandboxId, session_id: Uuid) -> Result<(), DriverError> {
        let guest = self.session_for(sandbox_id).await?;
        guest.pty_close(session_id).await
    }

    async fn browser_open(
        &self,
        sandbox_id: SandboxId,
        url: &str,
        max_tabs: u32,
    ) -> Result<crate::host_channel::BrowserOpenOutput, DriverError> {
        let guest = self.browser_session_for(sandbox_id).await?;
        guest.browser_open(url, max_tabs).await
    }

    async fn browser_back(
        &self,
        sandbox_id: SandboxId,
    ) -> Result<crate::host_channel::BrowserOpenOutput, DriverError> {
        let guest = self.browser_session_for(sandbox_id).await?;
        guest.browser_back().await
    }

    async fn browser_read(
        &self,
        sandbox_id: SandboxId,
        offset: u64,
        limit: u64,
    ) -> Result<crate::host_channel::BrowserReadOutput, DriverError> {
        let guest = self.browser_session_for(sandbox_id).await?;
        guest.browser_read(offset, limit).await
    }

    async fn browser_snapshot(
        &self,
        sandbox_id: SandboxId,
        page_id: &str,
    ) -> Result<crate::cdp::AxSnapshot, DriverError> {
        let guest = self.browser_session_for(sandbox_id).await?;
        guest.browser_snapshot(page_id).await
    }

    async fn browser_act(
        &self,
        sandbox_id: SandboxId,
        element_ref: crate::cdp::ElementRef,
        action: crate::cdp::CdpActionKind,
    ) -> Result<String, DriverError> {
        let guest = self.browser_session_for(sandbox_id).await?;
        guest.browser_act(element_ref, action).await
    }

    /// [`Self::browser_act`] with a cap on how long the guest waits for the element to be
    /// ready. Live View frames keep coming during the wait.
    async fn browser_act_within(
        &self,
        sandbox_id: SandboxId,
        element_ref: crate::cdp::ElementRef,
        action: crate::cdp::CdpActionKind,
        wait_ms: Option<u32>,
    ) -> Result<String, DriverError> {
        let guest = self.browser_session_for(sandbox_id).await?;
        guest.browser_act_within(element_ref, action, wait_ms).await
    }

    async fn browser_logs(
        &self,
        sandbox_id: SandboxId,
        since: u64,
        max: u32,
        min_level: crate::browser_logs::BrowserLogLevel,
    ) -> Result<crate::browser_logs::BrowserLogsOutput, DriverError> {
        let guest = self.browser_session_for(sandbox_id).await?;
        guest.browser_logs(since, max, min_level).await
    }

    async fn browser_qa(
        &self,
        sandbox_id: SandboxId,
        op: crate::browser_qa::BrowserQaOp,
    ) -> Result<crate::browser_qa::BrowserQaOutput, DriverError> {
        let guest = self.browser_session_for(sandbox_id).await?;
        guest.browser_qa(op).await
    }

    async fn desktop_input_pointer(
        &self,
        sandbox_id: SandboxId,
        x: u32,
        y: u32,
        button: u8,
    ) -> Result<(), DriverError> {
        let guest = self.session_for(sandbox_id).await?;
        guest.desktop_input_pointer(x, y, button).await
    }

    async fn desktop_input_key(
        &self,
        sandbox_id: SandboxId,
        key: &str,
        pressed: bool,
    ) -> Result<(), DriverError> {
        let guest = self.session_for(sandbox_id).await?;
        guest.desktop_input_key(key, pressed).await
    }

    async fn desktop_input_scroll(
        &self,
        sandbox_id: SandboxId,
        dx: i32,
        dy: i32,
    ) -> Result<(), DriverError> {
        let guest = self.session_for(sandbox_id).await?;
        guest.desktop_input_scroll(dx, dy).await
    }

    async fn desktop_input_release(&self, sandbox_id: SandboxId) -> Result<(), DriverError> {
        let guest = self.session_for(sandbox_id).await?;
        guest.desktop_input_release().await
    }

    async fn browser_input_pointer(
        &self,
        sandbox_id: SandboxId,
        x: u32,
        y: u32,
        button: u8,
    ) -> Result<(), DriverError> {
        let guest = self.browser_session_for(sandbox_id).await?;
        guest.browser_input_pointer(x, y, button).await
    }

    async fn browser_input_key(
        &self,
        sandbox_id: SandboxId,
        key: &str,
        pressed: bool,
    ) -> Result<(), DriverError> {
        let guest = self.browser_session_for(sandbox_id).await?;
        guest.browser_input_key(key, pressed).await
    }

    async fn browser_input_scroll(
        &self,
        sandbox_id: SandboxId,
        dx: i32,
        dy: i32,
    ) -> Result<(), DriverError> {
        let guest = self.browser_session_for(sandbox_id).await?;
        guest.browser_input_scroll(dx, dy).await
    }

    /// The whole virtual desktop as a JPEG (see [`HostChannelSession::desktop_screenshot`]).
    async fn desktop_screenshot(
        &self,
        sandbox_id: SandboxId,
        force: bool,
    ) -> Result<crate::stream::DesktopScreen, DriverError> {
        let guest = self.session_for(sandbox_id).await?;
        guest.desktop_screenshot(force).await
    }

    async fn profile_seal(&self, sandbox_id: SandboxId) -> Result<Vec<u8>, DriverError> {
        let guest = self.browser_session_for(sandbox_id).await?;
        guest.profile_seal().await
    }

    async fn profile_restore(
        &self,
        sandbox_id: SandboxId,
        archive_bytes: Vec<u8>,
    ) -> Result<(), DriverError> {
        let guest = self.browser_session_for(sandbox_id).await?;
        guest.profile_restore(archive_bytes).await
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
        let guest = self.browser_session_for(sandbox_id).await?;
        guest
            .fill_secret(element_ref, bound_origin, nonce, secret_bytes, any_field)
            .await
    }
}
