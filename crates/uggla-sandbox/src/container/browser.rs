//! The bot's browser in a container of its own, beside the one its commands run in. The two share
//! `/workspace` and nothing else, so no command can read what a person signed in to.
//!
//! The browser's home, with its profile, is a volume that only its container mounts. The
//! container starts when the browser is first used and goes when the computer goes.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use bollard::models::{ContainerCreateBody, Mount, MountType, VolumeCreateRequest};
use bollard::query_parameters::{
    CreateContainerOptionsBuilder, RemoveVolumeOptionsBuilder, StartContainerOptions,
};
use uuid::Uuid;

use super::{
    Arc, BTreeMap, ContainerDriver, DriverError, HostChannelSession, Mutex, OWNER_LABEL, SandboxId,
    SandboxSpec, Tunnels,
};

/// Where the volume is mounted. The image has this folder, owned by the guest's user, and a new
/// volume takes its owner from it.
const HOME: &str = "/browser";
/// Where the profile was when one container did everything.
pub(super) const OLD_PROFILE: &str = ".chrome-profile";

/// The browser's side of one computer.
#[derive(Default)]
pub(super) struct BrowserHalf {
    /// Held while it starts, so two calls don't start two.
    turn: Arc<Mutex<()>>,
    up: Option<(Arc<HostChannelSession>, Tunnels)>,
    /// Its volume was made for this computer and nothing has been put in it.
    empty: bool,
}

pub(super) fn container_name(computer: &str) -> String {
    format!("{computer}-browser")
}

fn volume_name(bot_id: Uuid) -> String {
    format!("uggla-browser-{bot_id}")
}

fn channel_dir(computer: &Path) -> PathBuf {
    let mut name = computer.file_name().unwrap_or_default().to_os_string();
    name.push("-browser");
    computer.with_file_name(name)
}

fn failed(err: bollard::errors::Error) -> DriverError {
    DriverError::Runtime(err.to_string())
}

const fn is_missing(err: &bollard::errors::Error) -> bool {
    matches!(
        err,
        bollard::errors::Error::DockerResponseServerError {
            status_code: 404,
            ..
        }
    )
}

/// The browser's container: the same walls as the computer's, plus the volume. Nothing it runs or
/// reads its settings from is in `/workspace`, where a command could have put it.
#[must_use]
pub fn build_config(spec: &SandboxSpec) -> ContainerCreateBody {
    let mut body = ContainerDriver::build_browser_container_config(spec);
    if let Some(mounts) = body.host_config.as_mut().and_then(|h| h.mounts.as_mut()) {
        mounts.push(Mount {
            target: Some(HOME.to_string()),
            source: Some(volume_name(spec.bot_id)),
            typ: Some(MountType::VOLUME),
            read_only: Some(false),
            ..Default::default()
        });
    }
    let env = body.env.get_or_insert_with(Vec::new);
    env.retain(|e| !e.starts_with("TMPDIR="));
    env.extend([
        format!("HOME={HOME}"),
        format!("UGGLA_BROWSER_HOME={HOME}"),
        format!("XDG_CACHE_HOME={HOME}/.cache"),
        "TMPDIR=/tmp".to_string(),
        "PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin".to_string(),
    ]);
    body.working_dir = Some("/".to_string());
    body
}

impl ContainerDriver {
    /// Whether the browser gets a container of its own. A browser shown on the desktop has to
    /// share the desktop's, where commands run too.
    pub(super) const fn splits_browser(&self) -> bool {
        self.browser_enabled && self.browser_apart && !self.browser_on_desktop
    }

    /// Makes the bot's browser volume if there is none, before any command can run. Says whether
    /// it is new.
    pub(super) async fn ensure_browser_volume(&self, bot_id: Uuid) -> Result<bool, DriverError> {
        let name = volume_name(bot_id);
        match self.docker.inspect_volume(&name).await {
            Ok(_) => return Ok(false),
            Err(err) if is_missing(&err) => {}
            Err(err) => return Err(failed(err)),
        }
        let labels = self
            .owner
            .as_ref()
            .map(|owner| HashMap::from([(OWNER_LABEL.to_string(), owner.clone())]));
        self.docker
            .create_volume(VolumeCreateRequest {
                name: Some(name),
                labels,
                ..Default::default()
            })
            .await
            .map_err(failed)?;
        Ok(true)
    }

    pub(super) async fn remove_browser_volume(&self, bot_id: Uuid) -> Result<(), DriverError> {
        let options = RemoveVolumeOptionsBuilder::default().force(true).build();
        match self
            .docker
            .remove_volume(&volume_name(bot_id), Some(options))
            .await
        {
            Err(err) if !is_missing(&err) => Err(failed(err)),
            _ => Ok(()),
        }
    }

    pub(super) fn new_browser_half(empty: bool) -> BrowserHalf {
        BrowserHalf {
            empty,
            ..Default::default()
        }
    }

    /// The browser's channel if it is running. Doesn't start it.
    pub(super) async fn running_browser(&self, id: SandboxId) -> Option<Arc<HostChannelSession>> {
        let map = self.sandboxes.lock().await;
        let (session, _) = map.get(&id)?.browser.up.as_ref()?;
        session.is_connected().then(|| Arc::clone(session))
    }

    pub(super) async fn has_empty_browser(&self, id: SandboxId) -> bool {
        let map = self.sandboxes.lock().await;
        map.get(&id).is_some_and(|c| c.browser.empty)
    }

    /// The browser's channel, started if need be.
    pub(super) async fn browser_half(
        &self,
        id: SandboxId,
    ) -> Result<Arc<HostChannelSession>, DriverError> {
        let turn = {
            let map = self.sandboxes.lock().await;
            let computer = map.get(&id).ok_or(DriverError::NotFound(id))?;
            Arc::clone(&computer.browser.turn)
        };
        let _turn = turn.lock().await;
        if let Some(session) = self.running_browser(id).await {
            return Ok(session);
        }
        let (mut spec, computer, policy) = {
            let mut map = self.sandboxes.lock().await;
            let entry = map.get_mut(&id).ok_or(DriverError::NotFound(id))?;
            if entry.session.is_none() {
                return Err(DriverError::Disconnected);
            }
            entry.browser.up = None;
            (
                entry.spec.clone(),
                entry.container_name.clone(),
                Arc::clone(&entry.live_policy),
            )
        };
        spec.channel_dir = channel_dir(&spec.channel_dir);
        // Its own token: a command can read the one its container was given.
        let token = [*Uuid::new_v4().as_bytes(), *Uuid::new_v4().as_bytes()].concat();
        spec.start_token.copy_from_slice(&token);
        std::fs::create_dir_all(&spec.channel_dir)
            .map_err(|e| DriverError::Runtime(e.to_string()))?;

        let name = container_name(&computer);
        self.remove_container(&name).await;
        let started = self.start_browser(&spec, &name, policy).await;
        if let Ok((session, tunnels)) = started {
            let session = Arc::new(session);
            let mut map = self.sandboxes.lock().await;
            // The computer may have been stopped while this started.
            if let Some(entry) = map.get_mut(&id).filter(|e| e.session.is_some()) {
                entry.browser.up = Some((Arc::clone(&session), tunnels));
                entry.browser.empty = false;
                return Ok(session);
            }
            drop(map);
            self.remove_container(&name).await;
            return Err(DriverError::Disconnected);
        }
        self.remove_container(&name).await;
        started.map(|(session, _)| Arc::new(session))
    }

    async fn start_browser(
        &self,
        spec: &SandboxSpec,
        name: &str,
        policy: Arc<std::sync::RwLock<crate::egress::EgressPolicyConfig>>,
    ) -> Result<(HostChannelSession, Tunnels), DriverError> {
        let config = self.for_this_engine(build_config(spec), spec)?;
        let options = CreateContainerOptionsBuilder::default().name(name).build();
        self.docker
            .create_container(Some(options), config)
            .await
            .map_err(failed)?;
        let listener = self.listen(spec, name).await?;
        self.docker
            .start_container(name, None::<StartContainerOptions>)
            .await
            .map_err(failed)?;
        let session = Self::greet(&listener).await?;
        Ok((session, Tunnels::serve(listener, policy)))
    }

    /// Moves a profile from the workspace, where it used to be, to the browser's own home.
    pub(super) async fn move_old_profile(
        &self,
        id: SandboxId,
        shell: &HostChannelSession,
    ) -> Result<(), DriverError> {
        let profile = shell.profile_seal().await?;
        let browser = self.browser_half(id).await?;
        browser.profile_restore(profile).await?;
        let args = ["-rf".to_string(), OLD_PROFILE.to_string()];
        let removed = shell
            .exec("/bin/rm", &args, BTreeMap::new(), None, 60_000, None)
            .await?;
        if removed.exit_code != 0 {
            return Err(DriverError::Runtime(
                String::from_utf8_lossy(&removed.stderr).trim().to_string(),
            ));
        }
        Ok(())
    }
}
