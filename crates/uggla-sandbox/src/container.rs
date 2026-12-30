use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use bollard::Docker;
use bollard::models::{ContainerCreateBody, HostConfig, Mount, MountType};
use bollard::query_parameters::{
    CreateContainerOptionsBuilder, RemoveContainerOptionsBuilder, StartContainerOptions,
    StopContainerOptionsBuilder,
};
use sha2::Digest as _;
use tokio::sync::Mutex;
use uggla_core::SandboxId;

use crate::computer::ComputerDriver;
use crate::driver::{DriverError, SandboxDriver, SandboxSpec};
#[allow(unused_imports)]
use crate::egress::EgressPolicyConfig;
use crate::egress::{EgressProxy, HickoryDnsResolver};
use crate::host_channel::{HostChannelListener, HostChannelSession, MuxAcceptor};
use crate::mux::Mux;
use crate::protocol::{ExecResult, HealthResult};

pub mod browser;

/// Writes a file only this user can read, creating it fresh.
fn write_private(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    let tmp = path.with_extension("tmp");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&tmp)?;
    // Windows has no mode bits: limit the file to this user before anything is written to it.
    #[cfg(not(unix))]
    uggla_core::private_fs::restrict_to_owner(&tmp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    std::fs::rename(tmp, path)
}

/// How the host reaches a guest. Both carry the same authenticated protocol.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelTransport {
    /// A Unix socket the host binds and mounts into the container. Linux and macOS hosts.
    Socket,
    /// The container's own private socket, carried to the host over Docker's attach stream. A
    /// Windows host cannot share a Unix socket with the container's VM (see
    /// `docs/windows-host-channel.md`).
    Relay,
}

impl Default for ChannelTransport {
    fn default() -> Self {
        if cfg!(windows) {
            Self::Relay
        } else {
            Self::Socket
        }
    }
}

impl ChannelTransport {
    /// The default for this host, unless `UGGLA_SANDBOX_CHANNEL` says `socket` or `relay`.
    #[must_use]
    pub fn from_env() -> Self {
        match std::env::var("UGGLA_SANDBOX_CHANNEL").as_deref() {
            Ok("socket") => Self::Socket,
            Ok("relay") => Self::Relay,
            _ => Self::default(),
        }
    }
}

struct ManagedSandbox {
    spec: SandboxSpec,
    container_name: String,
    proxy: Option<EgressProxy>,
    session: Option<Arc<HostChannelSession>>,
    tunnels: Option<Tunnels>,
    browser: browser::BrowserHalf,
    /// The bot's profile is still in its workspace; [`SandboxDriver::start`] moves it.
    old_profile: bool,
    /// The policy the tunnels consult for every new connection.
    live_policy: Arc<std::sync::RwLock<crate::egress::EgressPolicyConfig>>,
}

/// Serves a guest's loopback-proxy tunnels over its channel, until dropped.
struct Tunnels(tokio::task::JoinHandle<()>);

impl Tunnels {
    /// The policy is asked for every new connection.
    fn serve(
        listener: HostChannelListener,
        policy: Arc<std::sync::RwLock<crate::egress::EgressPolicyConfig>>,
    ) -> Self {
        let resolver: Arc<dyn crate::egress::DnsResolver> =
            Arc::new(HickoryDnsResolver::system_or_default());
        Self(tokio::spawn(listener.serve_proxy_tunnels(policy, resolver)))
    }
}

impl Drop for Tunnels {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Which engine answers the Docker API. Podman's compatible API reads `seccomp=` as a path to a
/// profile file, where Docker takes the profile itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainerEngine {
    Docker,
    Podman,
}

/// Rootless Linux container driver backed by `bollard` (Podman or Docker).
///
/// Dogfood-only for S1; microVM isolation (Firecracker/Kata) replaces this for untrusted
/// public tenants at S5 per Constitution III.
pub struct ContainerDriver {
    docker: Docker,
    engine: ContainerEngine,
    sandboxes: Mutex<HashMap<SandboxId, ManagedSandbox>>,
    /// When set, guests are created with the Chromium profile ([`Self::build_browser_container_config`]).
    browser_enabled: bool,
    /// When set (with the browser), the guest shows Chromium on its desktop instead of running
    /// it headless ([`Self::show_browser_on_desktop`]).
    browser_on_desktop: bool,
    /// See [`browser`].
    browser_apart: bool,
    channel: ChannelTransport,
    /// Which server's computers these are ([`Self::with_owner`]).
    owner: Option<String>,
    host_is_root: tokio::sync::OnceCell<bool>,
}

/// The label that says which server a container belongs to.
const OWNER_LABEL: &str = "uggla.owner";

/// Whether a container service with these security options runs as root. Docker Desktop runs in a
/// virtual machine of its own, so there it does not matter.
fn is_rootful(security_options: &[String], operating_system: &str) -> bool {
    operating_system != "Docker Desktop" && !security_options.iter().any(|o| o.contains("rootless"))
}

/// Where Podman's Docker-compatible socket usually is: this user's (rootless) first, then the
/// system service's.
#[must_use]
pub fn podman_socket_candidates(xdg_runtime_dir: Option<&std::path::Path>) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(dir) = xdg_runtime_dir {
        out.push(dir.join("podman").join("podman.sock"));
    }
    out.push(PathBuf::from("/run/podman/podman.sock"));
    out
}

/// `name@sha256:<64 hex>`: the content cannot change under this name.
#[must_use]
pub fn is_digest_pinned(image: &str) -> bool {
    image.rsplit_once("@sha256:").is_some_and(|(name, hex)| {
        !name.is_empty() && hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit())
    })
}

impl ContainerDriver {
    pub fn connect_local_defaults() -> Result<Self, DriverError> {
        let docker = Docker::connect_with_local_defaults()
            .map_err(|e| DriverError::Runtime(e.to_string()))?;
        Ok(Self {
            docker,
            engine: ContainerEngine::Docker,
            sandboxes: Mutex::new(HashMap::new()),
            browser_enabled: false,
            browser_on_desktop: false,
            browser_apart: false,
            channel: ChannelTransport::from_env(),
            owner: None,
            host_is_root: tokio::sync::OnceCell::new(),
        })
    }

    /// Connects to Podman through its Docker-compatible API: `DOCKER_HOST` when set, else this
    /// user's rootless socket, else the system socket.
    pub fn connect_podman() -> Result<Self, DriverError> {
        let docker = if std::env::var_os("DOCKER_HOST").is_some() {
            Docker::connect_with_local_defaults()
        } else {
            #[cfg(unix)]
            {
                let xdg = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
                let socket = podman_socket_candidates(xdg.as_deref())
                    .into_iter()
                    .find(|p| p.exists())
                    .ok_or_else(|| {
                        DriverError::Runtime(
                            "Podman's API socket was not found. Start it with `systemctl --user \
                             enable --now podman.socket` (or `sudo systemctl enable --now \
                             podman.socket` for the system one), or set DOCKER_HOST"
                                .into(),
                        )
                    })?;
                Docker::connect_with_unix(
                    &socket.to_string_lossy(),
                    120,
                    bollard::API_DEFAULT_VERSION,
                )
            }
            #[cfg(not(unix))]
            {
                return Err(DriverError::Runtime(
                    "set DOCKER_HOST to Podman's address (for example npipe:////./pipe/podman-machine-default)"
                        .into(),
                ));
            }
        }
        .map_err(|e| DriverError::Runtime(e.to_string()))?;
        Ok(Self {
            docker,
            engine: ContainerEngine::Podman,
            sandboxes: Mutex::new(HashMap::new()),
            browser_enabled: false,
            browser_on_desktop: false,
            browser_apart: false,
            channel: ChannelTransport::from_env(),
            owner: None,
            host_is_root: tokio::sync::OnceCell::new(),
        })
    }

    #[must_use]
    pub fn engine(&self) -> ContainerEngine {
        self.engine
    }

    /// Makes sure the guest image is present. Only an image named by digest is downloaded: its
    /// content is fixed by the name. A missing tag is reported, since pulling it could fetch
    /// whatever a registry serves under that name.
    pub async fn ensure_image(&self, image: &str) -> Result<(), DriverError> {
        if self.docker.inspect_image(image).await.is_ok() {
            return Ok(());
        }
        if !is_digest_pinned(image) {
            return Err(DriverError::Runtime(format!(
                "the bot computer image {image} is not on this machine. Build it with \
                 scripts/build-guest-image.sh, or set UGGLA_SANDBOX_IMAGE to an image named by \
                 digest (name@sha256:...)"
            )));
        }
        tracing::info!(%image, "downloading the bot computer image (first use only)");
        let mut pull = self.docker.create_image(
            Some(
                bollard::query_parameters::CreateImageOptionsBuilder::default()
                    .from_image(image)
                    .build(),
            ),
            None,
            None,
        );
        while let Some(step) = futures_util::StreamExt::next(&mut pull).await {
            step.map_err(|e| {
                DriverError::Runtime(format!("could not download the bot computer image: {e}"))
            })?;
        }
        tracing::info!(%image, "bot computer image ready");
        Ok(())
    }

    /// For Podman: writes an inline seccomp profile to `dir` and refers to it by path.
    pub fn seccomp_as_file(
        config: &mut ContainerCreateBody,
        dir: &std::path::Path,
    ) -> Result<(), DriverError> {
        let Some(opts) = config
            .host_config
            .as_mut()
            .and_then(|h| h.security_opt.as_mut())
        else {
            return Ok(());
        };
        for opt in opts.iter_mut() {
            let Some(profile) = opt.strip_prefix("seccomp=").filter(|p| p.starts_with('{')) else {
                continue;
            };
            let digest = sha2::Sha256::digest(profile.as_bytes());
            let path = dir.join(format!("seccomp-{}.json", hex::encode(&digest[..8])));
            if !path.exists() {
                write_private(&path, profile.as_bytes())
                    .map_err(|e| DriverError::Runtime(format!("{}: {e}", path.display())))?;
            }
            *opt = format!("seccomp={}", path.display());
        }
        Ok(())
    }

    /// Creates guests with the Chromium container profile (narrow seccomp allowing the
    /// browser's own user-namespace sandbox, a tmpfs for scratch space, and the in-guest
    /// loopback proxy tunnel). Without it a guest is terminal-only.
    #[must_use]
    pub fn with_browser(mut self, enabled: bool) -> Self {
        self.browser_enabled = enabled;
        self
    }

    /// Shows each guest's Chromium on its desktop (`DISPLAY=:99`) so it appears in Live View,
    /// instead of running it headless. Only meaningful with [`Self::with_browser`]. The
    /// container is created exactly as before; the guest is only told to start the browser
    /// with a window. Off by default.
    #[must_use]
    pub fn with_browser_on_desktop(mut self, enabled: bool) -> Self {
        self.browser_on_desktop = enabled;
        self
    }

    /// Runs each computer's browser in a container of its own ([`browser`]), so commands can't
    /// read what a person signed in to. No effect while the browser is shown on the desktop.
    #[must_use]
    pub fn with_browser_apart(mut self, enabled: bool) -> Self {
        self.browser_apart = enabled;
        self
    }

    /// Labels the containers with the server they belong to, so [`ComputerDriver::remove_leftovers`]
    /// finds this server's and leaves another's alone.
    #[must_use]
    pub fn with_owner(mut self, owner: String) -> Self {
        self.owner = Some(owner);
        self
    }

    /// Chooses how the host reaches guests. The default suits the host; see [`ChannelTransport`].
    #[must_use]
    pub fn with_channel(mut self, channel: ChannelTransport) -> Self {
        self.channel = channel;
        self
    }

    /// Turns a container configuration into one whose channel is carried by the container's
    /// attach stream: no host folder is mounted for it, the channel socket lives on a private
    /// tmpfs inside the container, and the container's first process is `sandboxd relay`, which
    /// starts the guest and forwards its connections over stdin and stdout.
    pub fn use_relay_channel(config: &mut ContainerCreateBody) {
        if let Some(host) = config.host_config.as_mut() {
            if let Some(mounts) = host.mounts.as_mut() {
                mounts.retain(|m| m.target.as_deref() != Some("/run/uggla-chan"));
            }
            host.tmpfs.get_or_insert_with(Default::default).insert(
                "/run/uggla-chan".to_string(),
                "rw,noexec,nosuid,nodev,size=1m,mode=0700,uid=65534,gid=65534".to_string(),
            );
        }
        config.cmd = Some(vec!["relay".to_string()]);
        config.open_stdin = Some(true);
        config.attach_stdin = Some(true);
        config.attach_stdout = Some(true);
        config.attach_stderr = Some(true);
        config.tty = Some(false);
    }

    /// Adds the one setting that tells the guest to show the browser on its desktop.
    pub fn show_browser_on_desktop(config: &mut ContainerCreateBody) {
        config
            .env
            .get_or_insert_with(Vec::new)
            .push("UGGLA_BROWSER_ON_DESKTOP=1".to_string());
    }

    /// Validates that no LLM keys or connector tokens are passed into sandbox `Exec` env.
    pub fn validate_no_secret_env(env: &BTreeMap<String, String>) -> Result<(), DriverError> {
        crate::driver::validate_no_secret_env(env)
    }

    /// Builds the hardened OCI container configuration (non-root, cap-drop ALL,
    /// no-new-privileges, read-only rootfs, quotas, private channel bind mount).
    #[must_use]
    pub fn build_container_config(spec: &SandboxSpec) -> ContainerCreateBody {
        let chan_mount = Mount {
            target: Some("/run/uggla-chan".to_string()),
            source: Some(spec.channel_dir.display().to_string()),
            typ: Some(MountType::BIND),
            read_only: Some(false),
            ..Default::default()
        };
        let workspace_mount = Mount {
            target: Some("/workspace".to_string()),
            source: Some(spec.workspace_dir.display().to_string()),
            typ: Some(MountType::BIND),
            read_only: Some(false),
            ..Default::default()
        };

        let host_config = HostConfig {
            cap_drop: Some(vec!["ALL".to_string()]),
            security_opt: Some(vec!["no-new-privileges:true".to_string()]),
            readonly_rootfs: Some(true),
            mounts: Some(vec![chan_mount, workspace_mount]),
            memory: Some(spec.quotas.memory_bytes as i64),
            nano_cpus: Some((spec.quotas.cpu_cores * 1_000_000_000.0) as i64),
            pids_limit: Some(spec.quotas.pids_limit),
            network_mode: Some("none".to_string()),
            ..Default::default()
        };

        let env = vec![
            "UGGLA_CHAN_SOCK=/run/uggla-chan/chan.sock".to_string(),
            format!("UGGLA_SANDBOX_ID={}", spec.sandbox_id),
            format!("UGGLA_START_TOKEN_HEX={}", hex::encode(spec.start_token)),
            "UGGLA_WORKSPACE=/workspace".to_string(),
            format!("HTTP_PROXY=http://{}", spec.egress_proxy_addr),
            format!("HTTPS_PROXY=http://{}", spec.egress_proxy_addr),
        ];

        ContainerCreateBody {
            image: Some(spec.image.clone()),
            user: Some("65534:65534".to_string()),
            env: Some(env),
            host_config: Some(host_config),
            ..Default::default()
        }
    }

    /// Variant of [`Self::build_container_config`] attaching the narrow Chromium seccomp
    /// profile (allowing unprivileged userns while keeping `cap_drop: ALL` and `no-new-privileges`)
    /// and pointing guest browsers to the in-guest loopback proxy tunnel (`127.0.0.1:8888`).
    #[must_use]
    pub fn build_browser_container_config(spec: &SandboxSpec) -> ContainerCreateBody {
        let mut body = Self::build_container_config(spec);
        if let Some(ref mut host) = body.host_config {
            let mut sec = host.security_opt.clone().unwrap_or_default();
            sec.push(format!(
                "seccomp={}",
                crate::seccomp_chromium::CHROMIUM_SECCOMP_PROFILE_JSON
            ));
            host.security_opt = Some(sec);
            // The rootfs is read-only, but Chromium needs scratch space. A size-capped,
            // non-executable tmpfs keeps that off the image and out of the workspace.
            let mut tmpfs = host.tmpfs.take().unwrap_or_default();
            tmpfs.insert(
                "/tmp".to_string(),
                "rw,noexec,nosuid,nodev,size=256m,mode=1777".to_string(),
            );
            host.tmpfs = Some(tmpfs);
            host.shm_size = Some(256 * 1024 * 1024);
        }
        let mut env = body.env.unwrap_or_default();
        env.retain(|item| !item.starts_with("HTTP_PROXY=") && !item.starts_with("HTTPS_PROXY="));
        env.push("UGGLA_PROXY_LISTEN=127.0.0.1:8888".to_string());
        env.retain(|item| {
            ![
                "http_proxy=",
                "https_proxy=",
                "NO_PROXY=",
                "no_proxy=",
                "TMPDIR=",
            ]
            .iter()
            .any(|p| item.starts_with(p))
        });
        for name in ["HTTP_PROXY", "HTTPS_PROXY", "http_proxy", "https_proxy"] {
            env.push(format!("{name}=http://127.0.0.1:8888"));
        }
        // Local addresses never go through the proxy, which refuses them by design.
        env.push("NO_PROXY=localhost,127.0.0.1,::1".to_string());
        env.push("no_proxy=localhost,127.0.0.1,::1".to_string());
        // `/tmp` is `noexec`; builds that run what they compile need a place that is not.
        env.push("TMPDIR=/workspace/.tmp".to_string());
        body.env = Some(env);
        body
    }
}

/// Turns the container's attached output into a byte stream: what the relay writes to stdout is
/// the channel, and what it writes to stderr is logged.
fn attach_reader(
    mut output: std::pin::Pin<
        Box<
            dyn futures_util::Stream<
                    Item = Result<bollard::container::LogOutput, bollard::errors::Error>,
                > + Send,
        >,
    >,
    sandbox_id: SandboxId,
) -> tokio::io::DuplexStream {
    use tokio::io::AsyncWriteExt as _;
    let (reader, mut writer) = tokio::io::duplex(256 * 1024);
    tokio::spawn(async move {
        while let Some(item) = futures_util::StreamExt::next(&mut output).await {
            match item {
                Ok(bollard::container::LogOutput::StdOut { message }) => {
                    if writer.write_all(&message).await.is_err() {
                        return;
                    }
                }
                Ok(bollard::container::LogOutput::StdErr { message }) => {
                    tracing::debug!(%sandbox_id, "guest: {}", String::from_utf8_lossy(&message).trim_end());
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
        let _ = writer.shutdown().await;
    });
    reader
}

#[async_trait]
impl SandboxDriver for ContainerDriver {
    async fn create(&self, spec: SandboxSpec) -> Result<(), DriverError> {
        let container_name = format!("uggla-sbx-{}", spec.sandbox_id);
        let mut config = if self.browser_enabled {
            Self::build_browser_container_config(&spec)
        } else {
            Self::build_container_config(&spec)
        };
        if self.browser_enabled && self.browser_on_desktop {
            Self::show_browser_on_desktop(&mut config);
        }
        let config = self.for_this_engine(config, &spec)?;
        self.ensure_image(&spec.image).await?;

        let (mut empty, mut old_profile) = (false, false);
        if self.splits_browser() {
            empty = self.ensure_browser_volume(spec.bot_id).await?;
            // Only for a new volume: whatever appears there later was put there by a command.
            old_profile = empty && spec.workspace_dir.join(browser::OLD_PROFILE).is_dir();
        }

        self.docker
            .create_container(
                Some(
                    CreateContainerOptionsBuilder::default()
                        .name(&container_name)
                        .build(),
                ),
                config,
            )
            .await
            .map_err(|e| DriverError::Runtime(e.to_string()))?;

        let mut map = self.sandboxes.lock().await;
        map.insert(
            spec.sandbox_id,
            ManagedSandbox {
                live_policy: Arc::new(std::sync::RwLock::new(spec.egress_policy.clone())),
                spec,
                container_name,
                proxy: None,
                session: None,
                tunnels: None,
                browser: Self::new_browser_half(empty),
                old_profile,
            },
        );
        Ok(())
    }

    async fn start(&self, sandbox_id: SandboxId) -> Result<(), DriverError> {
        let (spec, container_name) = {
            let map = self.sandboxes.lock().await;
            let entry = map
                .get(&sandbox_id)
                .ok_or(DriverError::NotFound(sandbox_id))?;
            (entry.spec.clone(), entry.container_name.clone())
        };

        let listener = self.listen(&spec, &container_name).await?;
        let resolver = Arc::new(HickoryDnsResolver::system_or_default());
        let proxy = EgressProxy::start(
            spec.egress_proxy_addr,
            sandbox_id,
            spec.egress_policy.clone(),
            resolver,
        )
        .await
        .map_err(|e| DriverError::Runtime(e.to_string()))?;

        self.docker
            .start_container(&container_name, None::<StartContainerOptions>)
            .await
            .map_err(|e| DriverError::Runtime(e.to_string()))?;

        let session = Arc::new(Self::greet(&listener).await?);

        // After the guest has authenticated, the same socket carries its proxy tunnels. Each is
        // validated by `connect_validated`.
        let (policy, old_profile) = {
            let map = self.sandboxes.lock().await;
            let entry = map
                .get(&sandbox_id)
                .ok_or(DriverError::NotFound(sandbox_id))?;
            (Arc::clone(&entry.live_policy), entry.old_profile)
        };
        let tunnels = self
            .browser_enabled
            .then(|| Tunnels::serve(listener, policy));

        let mut map = self.sandboxes.lock().await;
        if let Some(entry) = map.get_mut(&sandbox_id) {
            entry.proxy = Some(proxy);
            entry.session = Some(Arc::clone(&session));
            entry.tunnels = tunnels;
            entry.old_profile = false;
        }
        drop(map);
        if old_profile && let Err(err) = self.move_old_profile(sandbox_id, &session).await {
            tracing::warn!(
                %sandbox_id, %err,
                "the browser's saved sign-ins could not be moved out of the workspace"
            );
        }
        Ok(())
    }

    async fn stop(&self, sandbox_id: SandboxId) -> Result<(), DriverError> {
        let (container_name, proxy) = {
            let mut map = self.sandboxes.lock().await;
            let entry = map
                .get_mut(&sandbox_id)
                .ok_or(DriverError::NotFound(sandbox_id))?;
            entry.session = None;
            entry.tunnels = None;
            entry.browser = Self::new_browser_half(false);
            (entry.container_name.clone(), entry.proxy.take())
        };

        self.remove_container(&browser::container_name(&container_name))
            .await;
        let _ = self
            .docker
            .stop_container(
                &container_name,
                Some(StopContainerOptionsBuilder::default().t(5).build()),
            )
            .await;
        if let Some(p) = proxy {
            p.shutdown().await;
        }
        Ok(())
    }

    async fn destroy(&self, sandbox_id: SandboxId) -> Result<(), DriverError> {
        let _ = self.stop(sandbox_id).await;
        let container_name = {
            let mut map = self.sandboxes.lock().await;
            let entry = map
                .remove(&sandbox_id)
                .ok_or(DriverError::NotFound(sandbox_id))?;
            entry.container_name.clone()
        };

        self.docker
            .remove_container(
                &container_name,
                Some(RemoveContainerOptionsBuilder::default().force(true).build()),
            )
            .await
            .map_err(|e| DriverError::Runtime(e.to_string()))?;
        Ok(())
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
        Self::validate_no_secret_env(&env)?;
        let guest = self.session_for(sandbox_id).await?;
        guest.exec(cmd, args, env, cwd, timeout_ms, stdin).await
    }

    async fn put_file(
        &self,
        sandbox_id: SandboxId,
        rel_path: &str,
        data: &[u8],
    ) -> Result<(), DriverError> {
        let guest = self.session_for(sandbox_id).await?;
        guest.put_file(rel_path, data).await
    }

    async fn get_file(
        &self,
        sandbox_id: SandboxId,
        rel_path: &str,
    ) -> Result<Vec<u8>, DriverError> {
        let guest = self.session_for(sandbox_id).await?;
        guest.get_file(rel_path).await
    }

    async fn screenshot(&self, sandbox_id: SandboxId) -> Result<Vec<u8>, DriverError> {
        // Looking doesn't start the browser: without one the computer answers with a blank page.
        let guest = match self.running_browser(sandbox_id).await {
            Some(browser) => browser,
            None => self.session_for(sandbox_id).await?,
        };
        guest.screenshot().await
    }

    async fn health(&self, sandbox_id: SandboxId) -> Result<HealthResult, DriverError> {
        let guest = self.session_for(sandbox_id).await?;
        guest.health().await
    }
}

#[async_trait]
impl ComputerDriver for ContainerDriver {
    fn workspace_on_host(&self) -> bool {
        true
    }

    /// Replaces a running computer's egress policy. It applies to every tunnel opened after
    /// this call. Returns `false` when the sandbox is not known to this driver.
    async fn set_egress_policy(
        &self,
        sandbox_id: SandboxId,
        policy: crate::egress::EgressPolicyConfig,
    ) -> bool {
        let map = self.sandboxes.lock().await;
        let Some(entry) = map.get(&sandbox_id) else {
            return false;
        };
        match entry.live_policy.write() {
            Ok(mut live) => {
                *live = policy;
                true
            }
            Err(_) => false,
        }
    }

    /// Removes a container left behind by an earlier process, if there is one.
    async fn remove_stale(&self, sandbox_id: SandboxId) {
        let name = format!("uggla-sbx-{sandbox_id}");
        let browser = browser::container_name(&name);
        // First, so that a browser that is starting finds its computer gone.
        self.sandboxes.lock().await.remove(&sandbox_id);
        tokio::join!(
            self.remove_container(&browser),
            self.remove_container(&name),
        );
    }

    fn browser_apart(&self) -> bool {
        self.splits_browser()
    }

    async fn browser_session_for(
        &self,
        sandbox_id: SandboxId,
    ) -> Result<Arc<HostChannelSession>, DriverError> {
        if self.splits_browser() {
            self.browser_half(sandbox_id).await
        } else {
            self.session_for(sandbox_id).await
        }
    }

    async fn browser_is_up(&self, sandbox_id: SandboxId) -> bool {
        !self.splits_browser() || self.running_browser(sandbox_id).await.is_some()
    }

    async fn wants_saved_profile(&self, sandbox_id: SandboxId) -> bool {
        !self.splits_browser() || self.has_empty_browser(sandbox_id).await
    }

    async fn forget_browser(&self, bot_id: uuid::Uuid) -> Result<(), DriverError> {
        if self.splits_browser() {
            self.remove_browser_volume(bot_id).await?;
        }
        Ok(())
    }

    async fn forget_bot(&self, bot_id: uuid::Uuid) -> Result<(), DriverError> {
        // Also when the browser no longer runs apart: it may have before.
        self.remove_browser_volume(bot_id).await
    }

    async fn remove_leftovers(&self) -> Result<usize, DriverError> {
        let Some(owner) = &self.owner else {
            return Ok(0);
        };
        let failed = |e: bollard::errors::Error| DriverError::Runtime(e.to_string());
        let label = format!("{OWNER_LABEL}={owner}");
        let found = self
            .docker
            .list_containers(Some(
                bollard::query_parameters::ListContainersOptionsBuilder::default()
                    .all(true)
                    .filters(&HashMap::from([("label".to_string(), vec![label])]))
                    .build(),
            ))
            .await
            .map_err(failed)?;
        let ours: Vec<String> = {
            let map = self.sandboxes.lock().await;
            map.values()
                .flat_map(|s| {
                    let browser = browser::container_name(&s.container_name);
                    [s.container_name.clone(), browser]
                })
                .collect()
        };
        let mut removed = 0;
        for container in found {
            let names = container.names.unwrap_or_default();
            let Some(name) = names.first().map(|n| n.trim_start_matches('/')) else {
                continue;
            };
            if ours.iter().any(|n| n == name) {
                continue;
            }
            self.docker
                .remove_container(
                    name,
                    Some(RemoveContainerOptionsBuilder::default().force(true).build()),
                )
                .await
                .map_err(failed)?;
            removed += 1;
        }
        Ok(removed)
    }

    async fn host_is_root(&self) -> bool {
        self.host_is_root
            .get_or_try_init(|| async {
                self.docker.info().await.map(|info| {
                    is_rootful(
                        &info.security_options.unwrap_or_default(),
                        &info.operating_system.unwrap_or_default(),
                    )
                })
            })
            .await
            .copied()
            .unwrap_or(false)
    }

    async fn session_for(
        &self,
        sandbox_id: SandboxId,
    ) -> Result<Arc<HostChannelSession>, DriverError> {
        let map = self.sandboxes.lock().await;
        let entry = map
            .get(&sandbox_id)
            .ok_or(DriverError::NotFound(sandbox_id))?;
        entry.session.clone().ok_or(DriverError::Disconnected)
    }
}

impl ContainerDriver {
    async fn remove_container(&self, name: &str) {
        let options = RemoveContainerOptionsBuilder::default().force(true).build();
        let _ = self.docker.remove_container(name, Some(options)).await;
    }

    /// Fits a container to how this host and engine work, and says whose it is.
    fn for_this_engine(
        &self,
        mut config: ContainerCreateBody,
        spec: &SandboxSpec,
    ) -> Result<ContainerCreateBody, DriverError> {
        if self.channel == ChannelTransport::Relay {
            Self::use_relay_channel(&mut config);
        }
        if self.engine == ContainerEngine::Podman {
            // The channel folder's parent is private to this user and not mounted in a guest.
            let dir = spec
                .channel_dir
                .parent()
                .map_or_else(|| spec.channel_dir.clone(), std::path::Path::to_path_buf);
            Self::seccomp_as_file(&mut config, &dir)?;
        }
        if let Some(owner) = &self.owner {
            config.labels = Some(HashMap::from([(OWNER_LABEL.to_string(), owner.clone())]));
        }
        Ok(config)
    }

    /// Waits for a guest that was just started to say who it is.
    async fn greet(listener: &HostChannelListener) -> Result<HostChannelSession, DriverError> {
        tokio::time::timeout(
            std::time::Duration::from_secs(15),
            listener.accept_authenticated(),
        )
        .await
        .map_err(|_| DriverError::Runtime("timed out waiting for guest Hello".into()))?
    }

    /// The host's end of a container's channel. Call it before the container starts.
    async fn listen(
        &self,
        spec: &SandboxSpec,
        container_name: &str,
    ) -> Result<HostChannelListener, DriverError> {
        let sandbox_id = spec.sandbox_id;
        let relay = self.channel == ChannelTransport::Relay;
        let mut relay_listener = None;
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut socket_listener = None;
        #[cfg(unix)]
        if !relay {
            let sock_path = spec.channel_dir.join("chan.sock");
            let listener =
                HostChannelListener::bind(&sock_path, sandbox_id, spec.start_token).await?;
            // The guest runs as an unprivileged user that is not the host user, so it needs to
            // reach the socket through its own mount. The caller keeps `channel_dir`'s parent
            // private (0700), which keeps other host users out, and the guest must still
            // authenticate with the start token.
            use std::os::unix::fs::PermissionsExt;
            for (path, mode) in [(&spec.channel_dir, 0o711), (&sock_path, 0o666)] {
                std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
                    .map_err(|e| DriverError::Runtime(e.to_string()))?;
            }
            socket_listener = Some(listener);
        }
        if relay {
            // Attach before the container starts so nothing the relay writes is missed.
            let attached = self
                .docker
                .attach_container(
                    container_name,
                    Some(
                        bollard::query_parameters::AttachContainerOptionsBuilder::default()
                            .stdin(true)
                            .stdout(true)
                            .stderr(true)
                            .stream(true)
                            .build(),
                    ),
                )
                .await
                .map_err(|e| DriverError::Runtime(e.to_string()))?;
            let (reader, writer) = (attach_reader(attached.output, sandbox_id), attached.input);
            let (mux, incoming) = Mux::start(reader, writer);
            // The carrier lives as long as the listener holds the incoming side.
            drop(mux);
            relay_listener = Some(HostChannelListener::from_acceptor(
                Box::new(MuxAcceptor::new(incoming)),
                sandbox_id,
                spec.start_token,
            ));
        }
        match (socket_listener, relay_listener) {
            (Some(l), _) | (None, Some(l)) => Ok(l),
            (None, None) => Err(DriverError::Runtime(
                "this host cannot reach bot computers over a Unix socket; use the relay channel"
                    .into(),
            )),
        }
    }

    /// Registers an already-connected host channel session (for local/test runners without Docker).
    pub async fn register_connected_session(
        &self,
        spec: SandboxSpec,
        session: Arc<HostChannelSession>,
    ) {
        let sandbox_id = spec.sandbox_id;
        let container_name = format!("uggla-sbx-{sandbox_id}");
        self.sandboxes.lock().await.insert(
            sandbox_id,
            ManagedSandbox {
                live_policy: Arc::new(std::sync::RwLock::new(spec.egress_policy.clone())),
                spec,
                container_name,
                proxy: None,
                session: Some(session),
                tunnels: None,
                browser: browser::BrowserHalf::default(),
                old_profile: false,
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::egress::EgressPolicyConfig;

    #[test]
    fn a_rootful_service_is_recognised() {
        let opts = |o: &[&str]| o.iter().map(ToString::to_string).collect::<Vec<_>>();
        let stock = opts(&["name=apparmor", "name=seccomp,profile=builtin"]);
        assert!(is_rootful(&stock, "Ubuntu 24.04 LTS"));
        assert!(!is_rootful(&stock, "Docker Desktop"));
        assert!(!is_rootful(&opts(&["name=rootless"]), "Debian"));
    }

    #[test]
    fn validate_no_secret_env_rejects_all_forbidden_patterns() {
        let mut ok = BTreeMap::new();
        ok.insert("RUST_LOG".into(), "info".into());
        assert!(ContainerDriver::validate_no_secret_env(&ok).is_ok());

        for bad_key in [
            "OPENAI_API_KEY",
            "db_secret",
            "AUTH_TOKEN",
            "DB_PASSWORD",
            "TLS_PRIVATE_KEY",
            "GCP_CREDENTIAL",
        ] {
            let mut bad = BTreeMap::new();
            bad.insert(bad_key.into(), "v".into());
            assert!(matches!(
                ContainerDriver::validate_no_secret_env(&bad),
                Err(DriverError::SecretEnvRejected(_))
            ));
        }
    }

    fn browser_spec() -> SandboxSpec {
        SandboxSpec {
            sandbox_id: SandboxId::new(),
            bot_id: uuid::Uuid::new_v4(),
            image: "uggla/guest:013".into(),
            workspace_dir: "/tmp/ws".into(),
            channel_dir: "/tmp/ch".into(),
            egress_proxy_addr: ([127, 0, 0, 1], 0).into(),
            egress_policy: EgressPolicyConfig::default(),
            start_token: [7u8; 32],
            quotas: Default::default(),
        }
    }

    /// The shell reaches the internet only through the filtered proxy tunnel. Tools differ in
    /// which spelling of the proxy variables they read, so both are set, and local addresses
    /// bypass the proxy so a bot can run and test a server inside its own computer.
    #[test]
    fn shell_traffic_goes_through_the_proxy_under_every_spelling() {
        let body = ContainerDriver::build_browser_container_config(&browser_spec());
        let env = body.env.unwrap();
        for want in [
            "HTTP_PROXY=http://127.0.0.1:8888",
            "HTTPS_PROXY=http://127.0.0.1:8888",
            "http_proxy=http://127.0.0.1:8888",
            "https_proxy=http://127.0.0.1:8888",
            "NO_PROXY=localhost,127.0.0.1,::1",
            "no_proxy=localhost,127.0.0.1,::1",
            "TMPDIR=/workspace/.tmp",
        ] {
            assert!(env.iter().any(|e| e == want), "missing {want} in {env:?}");
        }
        let hc = body.host_config.unwrap();
        assert_eq!(
            hc.network_mode.as_deref(),
            Some("none"),
            "no direct network"
        );
        assert_eq!(hc.cap_drop.as_deref(), Some(&["ALL".to_string()][..]));
    }

    /// Showing the browser on the desktop changes one environment variable and nothing about
    /// the container: same user, capabilities, seccomp, read-only root, no network, no ports.
    #[test]
    fn the_browser_on_the_desktop_changes_nothing_but_one_setting() {
        let plain = ContainerDriver::build_browser_container_config(&browser_spec());
        let mut shown = plain.clone();
        ContainerDriver::show_browser_on_desktop(&mut shown);

        let mut plain_env = plain.env.clone().unwrap();
        let shown_env = shown.env.clone().unwrap();
        plain_env.push("UGGLA_BROWSER_ON_DESKTOP=1".to_string());
        assert_eq!(shown_env, plain_env);
        assert!(
            !plain
                .env
                .as_deref()
                .unwrap_or_default()
                .iter()
                .any(|e| e.starts_with("UGGLA_BROWSER_ON_DESKTOP")),
            "the desktop browser must be off unless asked for"
        );
        assert!(!shown_env.iter().any(|e| e.starts_with("DISPLAY")));

        let host = |b: &ContainerCreateBody| serde_json::to_value(&b.host_config).unwrap();
        assert_eq!(host(&plain), host(&shown));
        assert_eq!(shown.user.as_deref(), Some("65534:65534"));
        assert_eq!(shown.exposed_ports, None);
        let hc = shown.host_config.unwrap();
        assert_eq!(hc.network_mode.as_deref(), Some("none"));
        assert_eq!(hc.readonly_rootfs, Some(true));
        assert_eq!(hc.port_bindings, None);
    }

    /// The relay channel adds no host mount and no network: the channel socket is a private
    /// tmpfs inside the container, the first process is `sandboxd relay`, and stdin/stdout are
    /// attached. The workspace stays the only host folder in the container.
    #[test]
    fn the_relay_channel_mounts_nothing_from_the_host_and_keeps_the_container_sealed() {
        let spec = browser_spec();
        let mut config = ContainerDriver::build_container_config(&spec);
        ContainerDriver::use_relay_channel(&mut config);
        let hc = config.host_config.unwrap();
        let mounts = hc.mounts.unwrap();
        assert_eq!(mounts.len(), 1);
        assert_eq!(mounts[0].target.as_deref(), Some("/workspace"));
        let tmpfs = hc.tmpfs.unwrap();
        let opts = tmpfs.get("/run/uggla-chan").unwrap();
        assert!(
            opts.contains("mode=0700") && opts.contains("uid=65534") && opts.contains("noexec")
        );
        assert_eq!(hc.network_mode.as_deref(), Some("none"));
        assert_eq!(hc.readonly_rootfs, Some(true));
        assert_eq!(hc.cap_drop, Some(vec!["ALL".to_string()]));
        assert_eq!(config.cmd, Some(vec!["relay".to_string()]));
        assert_eq!(config.attach_stdin, Some(true));
        assert_eq!(config.attach_stdout, Some(true));
        assert_eq!(config.open_stdin, Some(true));
        assert_eq!(config.user.as_deref(), Some("65534:65534"));
    }

    /// Podman's Docker-compatible API reads `seccomp=` as a file path. The profile is written once
    /// to a private file and referred to by path; every other option is left as it was.
    #[cfg(unix)]
    #[test]
    fn podman_gets_the_seccomp_profile_as_a_private_file() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let mut body = ContainerDriver::build_browser_container_config(&browser_spec());
        ContainerDriver::seccomp_as_file(&mut body, dir.path()).unwrap();
        let opts = body.host_config.unwrap().security_opt.unwrap();
        assert!(opts.contains(&"no-new-privileges:true".to_string()));
        let path = opts
            .iter()
            .find_map(|o| o.strip_prefix("seccomp="))
            .map(PathBuf::from)
            .unwrap();
        assert!(path.starts_with(dir.path()), "{}", path.display());
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            crate::seccomp_chromium::CHROMIUM_SECCOMP_PROFILE_JSON
        );
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o077, 0);

        // A terminal-only guest has no custom profile, so nothing is written.
        let mut plain = ContainerDriver::build_container_config(&browser_spec());
        let empty = tempfile::tempdir().unwrap();
        ContainerDriver::seccomp_as_file(&mut plain, empty.path()).unwrap();
        assert_eq!(std::fs::read_dir(empty.path()).unwrap().count(), 0);
    }

    #[test]
    fn only_digest_pinned_images_are_downloaded() {
        let hex = "a".repeat(64);
        assert!(is_digest_pinned(&format!(
            "ghcr.io/o/uggla-guest@sha256:{hex}"
        )));
        assert!(is_digest_pinned(&format!(
            "ghcr.io/o/uggla-guest:0.1.0@sha256:{hex}"
        )));
        assert!(!is_digest_pinned("uggla/guest:013"));
        assert!(!is_digest_pinned(&format!("@sha256:{hex}")));
        assert!(!is_digest_pinned("ghcr.io/o/g@sha256:abc"));
        assert!(!is_digest_pinned(&format!(
            "ghcr.io/o/g@sha256:{}",
            "z".repeat(64)
        )));
    }

    #[test]
    fn podman_is_looked_for_in_the_user_socket_then_the_system_one() {
        let found = podman_socket_candidates(Some(std::path::Path::new("/run/user/1000")));
        assert_eq!(
            found,
            vec![
                PathBuf::from("/run/user/1000/podman/podman.sock"),
                PathBuf::from("/run/podman/podman.sock"),
            ]
        );
        assert_eq!(
            podman_socket_candidates(None),
            vec![PathBuf::from("/run/podman/podman.sock")]
        );
    }

    // Needs a local Docker daemon: present on the Linux CI runners, absent on hosted macOS.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn container_driver_reports_not_found_and_disconnected_without_side_effects() {
        let driver = ContainerDriver::connect_local_defaults().unwrap();
        let missing = SandboxId::new();

        assert!(matches!(
            driver.start(missing).await,
            Err(DriverError::NotFound(_))
        ));
        assert!(matches!(
            driver.stop(missing).await,
            Err(DriverError::NotFound(_))
        ));
        assert!(matches!(
            driver.destroy(missing).await,
            Err(DriverError::NotFound(_))
        ));
        assert!(matches!(
            driver
                .exec(missing, "true", &[], BTreeMap::new(), None, 100, None)
                .await,
            Err(DriverError::NotFound(_))
        ));
        assert!(matches!(
            driver.put_file(missing, "a", b"x").await,
            Err(DriverError::NotFound(_))
        ));
        assert!(matches!(
            driver.get_file(missing, "a").await,
            Err(DriverError::NotFound(_))
        ));
        assert!(matches!(
            driver.screenshot(missing).await,
            Err(DriverError::NotFound(_))
        ));
        assert!(matches!(
            driver.health(missing).await,
            Err(DriverError::NotFound(_))
        ));

        // Disconnected entry when session is None
        let disc = SandboxId::new();
        {
            let mut map = driver.sandboxes.lock().await;
            map.insert(
                disc,
                ManagedSandbox {
                    spec: SandboxSpec {
                        sandbox_id: disc,
                        bot_id: uuid::Uuid::new_v4(),
                        image: "alpine:latest".into(),
                        workspace_dir: std::path::PathBuf::from("/tmp"),
                        channel_dir: std::path::PathBuf::from("/tmp"),
                        egress_proxy_addr: "127.0.0.1:0".parse().unwrap(),
                        egress_policy: EgressPolicyConfig::default(),
                        start_token: [0; 32],
                        quotas: crate::driver::SandboxQuota::default(),
                    },
                    container_name: format!("uggla-test-{disc}"),
                    proxy: None,
                    session: None,
                    tunnels: None,
                    browser: browser::BrowserHalf::default(),
                    old_profile: false,
                    live_policy: Arc::new(std::sync::RwLock::new(EgressPolicyConfig::default())),
                },
            );
        }
        assert!(matches!(
            driver.health(disc).await,
            Err(DriverError::Disconnected)
        ));
    }
}
