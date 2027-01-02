//! A bot computer for tests: the real guest daemon, in this process, on its own folder.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use tokio::net::UnixStream;
use tokio::sync::{Mutex, Semaphore};
use uggla_core::SandboxId;
use uggla_guest::browser::{BrowserEngine, ChromiumSettings};
use uggla_guest::{GuestConfig, desktop, serve_channel_with_desktop};
use uggla_sandbox::computer::ComputerDriver;
use uggla_sandbox::driver::{DriverError, IsolationKind, SandboxDriver, SandboxSpec};
use uggla_sandbox::egress::EgressPolicyConfig;
use uggla_sandbox::host_channel::{HostChannelListener, HostChannelSession};
use uggla_sandbox::protocol::{ExecResult, HealthResult};
use uuid::Uuid;

/// A computer with its own disk (`root`), reached only over the channel.
#[derive(Default)]
pub struct OwnDisk {
    pub root: PathBuf,
    pub sockets: PathBuf,
    pub specs: Mutex<HashMap<SandboxId, SandboxSpec>>,
    pub live: Mutex<HashMap<SandboxId, Arc<HostChannelSession>>>,
    pub forgotten: Arc<Mutex<Vec<Uuid>>>,
    /// Bots whose computer starts only when the test lets it.
    pub held: HashMap<Uuid, Arc<Semaphore>>,
    /// How often the browser's profile was sealed, which closes the browser.
    pub sealed: Arc<AtomicUsize>,
    /// A real browser for the guest, instead of the stand-in.
    pub chromium: Option<ChromiumSettings>,
    /// Keeps files in the host's workspace folder, as containers do, not on a disk of its own.
    pub on_host: bool,
}

impl OwnDisk {
    async fn session(&self, id: SandboxId) -> Result<Arc<HostChannelSession>, DriverError> {
        self.live
            .lock()
            .await
            .get(&id)
            .cloned()
            .ok_or(DriverError::NotFound(id))
    }
}

#[async_trait]
impl SandboxDriver for OwnDisk {
    fn isolation(&self) -> IsolationKind {
        IsolationKind::MicroVm
    }
    async fn create(&self, spec: SandboxSpec) -> Result<(), DriverError> {
        assert_eq!(
            spec.workspace_dir.exists(),
            self.on_host,
            "a host folder is made only where the files are kept on the host"
        );
        self.specs.lock().await.insert(spec.sandbox_id, spec);
        Ok(())
    }
    async fn start(&self, id: SandboxId) -> Result<(), DriverError> {
        let spec = self.specs.lock().await[&id].clone();
        if let Some(held) = self.held.get(&spec.bot_id) {
            held.acquire().await.unwrap().forget();
        }
        let socket = self
            .sockets
            .join(format!("{}.sock", Uuid::new_v4().simple()));
        let listener = HostChannelListener::bind(&socket, id, spec.start_token).await?;
        let workspace_root = self.root.join(spec.bot_id.to_string());
        std::fs::create_dir_all(&workspace_root).unwrap();
        let engine = self
            .chromium
            .clone()
            .map_or(BrowserEngine::TestDouble, BrowserEngine::Chromium);
        tokio::spawn(async move {
            let stream = UnixStream::connect(&socket).await.unwrap();
            let guest = GuestConfig {
                sandbox_id: id,
                start_token: spec.start_token,
                channel_socket: socket,
                workspace_root,
            };
            let no_screen = desktop::Desktop::none();
            let _ = serve_channel_with_desktop(stream, guest, engine, no_screen).await;
        });
        let session = listener.accept_authenticated().await?;
        self.live.lock().await.insert(id, Arc::new(session));
        Ok(())
    }
    async fn stop(&self, id: SandboxId) -> Result<(), DriverError> {
        self.live.lock().await.remove(&id);
        Ok(())
    }
    async fn destroy(&self, id: SandboxId) -> Result<(), DriverError> {
        self.stop(id).await
    }
    async fn exec(
        &self,
        id: SandboxId,
        cmd: &str,
        args: &[String],
        env: BTreeMap<String, String>,
        cwd: Option<String>,
        timeout_ms: u64,
        stdin: Option<Vec<u8>>,
    ) -> Result<ExecResult, DriverError> {
        let guest = self.session(id).await?;
        guest.exec(cmd, args, env, cwd, timeout_ms, stdin).await
    }
    async fn put_file(&self, id: SandboxId, path: &str, data: &[u8]) -> Result<(), DriverError> {
        self.session(id).await?.put_file(path, data).await
    }
    async fn get_file(&self, id: SandboxId, path: &str) -> Result<Vec<u8>, DriverError> {
        self.session(id).await?.get_file(path).await
    }
    async fn screenshot(&self, id: SandboxId) -> Result<Vec<u8>, DriverError> {
        self.session(id).await?.screenshot().await
    }
    async fn health(&self, id: SandboxId) -> Result<HealthResult, DriverError> {
        self.session(id).await?.health().await
    }
}

#[async_trait]
impl ComputerDriver for OwnDisk {
    async fn session_for(&self, id: SandboxId) -> Result<Arc<HostChannelSession>, DriverError> {
        self.session(id).await
    }
    async fn remove_stale(&self, id: SandboxId) {
        let _ = self.stop(id).await;
    }
    async fn set_egress_policy(&self, _id: SandboxId, _policy: EgressPolicyConfig) -> bool {
        true
    }
    async fn profile_seal(&self, id: SandboxId) -> Result<Vec<u8>, DriverError> {
        self.sealed.fetch_add(1, Ordering::SeqCst);
        self.session(id).await?.profile_seal().await
    }
    fn workspace_on_host(&self) -> bool {
        self.on_host
    }
    fn bot_can_be_root(&self) -> bool {
        true
    }
    async fn forget_bot(&self, bot_id: Uuid) -> Result<(), DriverError> {
        self.forgotten.lock().await.push(bot_id);
        Ok(())
    }
}
