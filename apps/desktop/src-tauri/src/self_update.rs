//! Mandatory self-update for the Windows app.
//!
//! The app asks a feed for the newest release, checks that the answer was signed with the
//! release's update key, downloads the installer from the project's own GitHub releases, checks
//! its SHA-256 against the signed answer, and runs it. Nothing is run that was not signed.
//!
//! Without an update key built in (a development build), updating is off and says so.

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use chrono::{DateTime, Utc};
use ed25519_dalek::VerifyingKey;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use thiserror::Error;
use uggla_store::UpdateChannel;

use crate::updater::{UpdateManifest, UpdaterEngine, UpdaterError};

/// Where the signed answer lives: a file on a rolling release the release pipeline refreshes.
pub const FEED_URL: &str =
    "https://github.com/chirag2793/uggla/releases/download/update-feed/update-windows.json";
/// Installers may only come from this project's own release downloads.
const ALLOWED_PREFIX: &str = "https://github.com/chirag2793/uggla/releases/download/";
/// The public half of the update key, in hex, set when the release is built.
const UPDATE_PUBKEY_HEX: Option<&str> = option_env!("UGGLA_UPDATE_PUBKEY");
const MAX_FEED_BYTES: u64 = 64 * 1024;
const MAX_INSTALLER_BYTES: u64 = 300 * 1024 * 1024;

#[derive(Debug, Error)]
pub enum UpdateError {
    #[error("the update feed is not valid: {0}")]
    Feed(String),
    #[error("the update was refused: {0}")]
    Refused(#[from] UpdaterError),
    #[error("the installer address is not one of this project's release downloads: {0}")]
    BadUrl(String),
    #[error("the downloaded installer does not match the signed checksum")]
    DigestMismatch,
    #[error("download failed: {0}")]
    Download(String),
    #[error("{0}")]
    Io(String),
}

/// Which installer this copy of the app came from. They update differently.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flavor {
    /// Per-user install under `%LOCALAPPDATA%`: updates silently, no administrator needed.
    Nsis,
    /// Per-machine install (Program Files): Windows asks for administrator approval.
    Msi,
}

impl Flavor {
    /// An app that sits under the person's local app-data folder came from the per-user
    /// installer; anything else (Program Files) came from the MSI.
    #[must_use]
    pub fn of(exe: &Path, local_app_data: Option<&Path>) -> Self {
        match local_app_data {
            Some(base) if exe.starts_with(base) => Self::Nsis,
            _ => Self::Msi,
        }
    }
}

#[derive(Debug, Deserialize)]
struct WireManifest {
    version: String,
    channel: String,
    pub_date: DateTime<Utc>,
    url: String,
    sha256: String,
    signature: String,
}

#[derive(Debug, Deserialize)]
struct Feed {
    nsis: WireManifest,
    msi: WireManifest,
}

impl WireManifest {
    fn into_manifest(self) -> Result<UpdateManifest, UpdateError> {
        let bad = |what: &str| UpdateError::Feed(what.to_string());
        let channel = UpdateChannel::from_db_str(&self.channel).ok_or_else(|| bad("channel"))?;
        let sha256: [u8; 32] = hex::decode(&self.sha256)
            .map_err(|_| bad("sha256"))?
            .try_into()
            .map_err(|_| bad("sha256 length"))?;
        let signature = hex::decode(&self.signature).map_err(|_| bad("signature"))?;
        Ok(UpdateManifest {
            version: self.version,
            channel,
            pub_date: self.pub_date,
            url: self.url,
            sha256,
            signature,
        })
    }
}

/// The signed answer for `flavor`, from the feed's JSON text.
pub fn parse_feed(json: &str, flavor: Flavor) -> Result<UpdateManifest, UpdateError> {
    let feed: Feed = serde_json::from_str(json).map_err(|e| UpdateError::Feed(e.to_string()))?;
    match flavor {
        Flavor::Nsis => feed.nsis,
        Flavor::Msi => feed.msi,
    }
    .into_manifest()
}

/// Only `https://github.com/<this project>/releases/download/...` and only an installer file.
#[must_use]
pub fn url_allowed(url: &str) -> bool {
    #[cfg(feature = "test-hooks")]
    if url.starts_with("http://127.0.0.1:") {
        return true;
    }
    let Some(rest) = url.strip_prefix(ALLOWED_PREFIX) else {
        return false;
    };
    !rest.is_empty()
        && !rest.contains("..")
        && !rest.contains(['@', '?', '#', '\\', ' '])
        && (rest.ends_with(".exe") || rest.ends_with(".msi"))
}

/// The update engine for this build, or `None` when no update key was built in.
#[must_use]
pub fn engine(current_version: &str) -> Option<UpdaterEngine> {
    #[cfg(feature = "test-hooks")]
    let test_key = std::env::var("UGGLA_UPDATE_PUBKEY").ok();
    #[cfg(feature = "test-hooks")]
    let key = engine_key(test_key.as_deref().or(UPDATE_PUBKEY_HEX)?)?;
    #[cfg(not(feature = "test-hooks"))]
    let key = engine_key(UPDATE_PUBKEY_HEX?)?;
    Some(UpdaterEngine::new(
        key,
        current_version,
        UpdateChannel::Beta,
    ))
}

fn engine_key(hex_key: &str) -> Option<VerifyingKey> {
    let bytes: [u8; 32] = hex::decode(hex_key.trim()).ok()?.try_into().ok()?;
    VerifyingKey::from_bytes(&bytes).ok()
}

#[cfg(not(feature = "test-hooks"))]
const PROTO: &str = "=https";
#[cfg(feature = "test-hooks")]
const PROTO: &str = "=http,https";

/// The feed address: fixed, except that a test build may name another one.
#[must_use]
pub fn feed_url() -> String {
    #[cfg(feature = "test-hooks")]
    if let Ok(url) = std::env::var("UGGLA_UPDATE_FEED_URL") {
        return url;
    }
    FEED_URL.to_string()
}

/// Gets a file. A trait so tests can answer without a network.
pub trait Fetcher {
    fn fetch(&self, url: &str, dest: &Path, max_bytes: u64) -> Result<(), UpdateError>;
}

/// Downloads with the `curl.exe` that ships with Windows 10 and 11: HTTPS only, redirects
/// only to HTTPS, a size cap, and a failure on any HTTP error.
pub struct CurlFetcher;

impl Fetcher for CurlFetcher {
    fn fetch(&self, url: &str, dest: &Path, max_bytes: u64) -> Result<(), UpdateError> {
        let mut command = Command::new("curl");
        command
            .args([
                "--fail",
                "--location",
                "--silent",
                "--show-error",
                "--proto",
                PROTO,
                "--proto-redir",
                "=https",
                "--max-redirs",
                "5",
                "--connect-timeout",
                "20",
                "--max-time",
                "900",
                "--max-filesize",
                &max_bytes.to_string(),
                "--output",
            ])
            .arg(dest)
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt as _;
            command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        let out = command
            .output()
            .map_err(|e| UpdateError::Download(format!("could not run curl: {e}")))?;
        if out.status.success() {
            Ok(())
        } else {
            Err(UpdateError::Download(
                String::from_utf8_lossy(&out.stderr).trim().to_string(),
            ))
        }
    }
}

/// A downloaded, verified installer, ready to run.
#[derive(Debug)]
pub struct Staged {
    pub path: PathBuf,
    pub version: String,
}

/// Looks for a newer release. `Ok(None)` means this copy is current.
///
/// The feed answer must be signed, newer than the running version and point at this project's
/// release downloads; the installer must match the signed SHA-256. Anything else is refused and
/// nothing is left in `dir`.
pub fn check_and_stage(
    engine: &UpdaterEngine,
    fetcher: &dyn Fetcher,
    feed_url: &str,
    flavor: Flavor,
    dir: &Path,
) -> Result<Option<Staged>, UpdateError> {
    std::fs::create_dir_all(dir).map_err(|e| UpdateError::Io(e.to_string()))?;
    uggla_core::private_fs::restrict_to_owner(dir).map_err(|e| UpdateError::Io(e.to_string()))?;
    let feed_file = dir.join("feed.json");
    fetcher.fetch(feed_url, &feed_file, MAX_FEED_BYTES)?;
    let text = std::fs::read_to_string(&feed_file).map_err(|e| UpdateError::Io(e.to_string()))?;
    let _ = std::fs::remove_file(&feed_file);
    let manifest = parse_feed(&text, flavor)?;
    match engine.verify_offline(&manifest) {
        Ok(()) => {}
        // Not newer than this copy: nothing to do.
        Err(UpdaterError::DowngradeOrReplay(_)) => return Ok(None),
        Err(other) => return Err(other.into()),
    }
    if !url_allowed(&manifest.url) {
        return Err(UpdateError::BadUrl(manifest.url));
    }
    let name = manifest
        .url
        .rsplit('/')
        .next()
        .unwrap_or("uggla-update.exe");
    let part = dir.join(format!("{name}.part"));
    let target = dir.join(name);
    let _ = std::fs::remove_file(&part);
    fetcher.fetch(&manifest.url, &part, MAX_INSTALLER_BYTES)?;
    if let Err(e) = verify_file(&part, &manifest.sha256) {
        let _ = std::fs::remove_file(&part);
        return Err(e);
    }
    std::fs::rename(&part, &target).map_err(|e| UpdateError::Io(e.to_string()))?;
    Ok(Some(Staged {
        path: target,
        version: manifest.version,
    }))
}

fn verify_file(path: &Path, expected: &[u8; 32]) -> Result<(), UpdateError> {
    let mut file = std::fs::File::open(path).map_err(|e| UpdateError::Io(e.to_string()))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| UpdateError::Io(e.to_string()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let actual: [u8; 32] = hasher.finalize().into();
    if &actual == expected {
        Ok(())
    } else {
        Err(UpdateError::DigestMismatch)
    }
}

/// Starts the installer and returns at once; the caller then exits so the installer can replace
/// the program files. NSIS: passive progress window, update mode (keeps data), starts the app
/// again afterwards. MSI: Windows asks for administrator approval, and the app is started again
/// from `app_exe` when the installer is done (also if it was declined, so Uggla never just
/// disappears).
pub fn launch_installer(
    staged: &Staged,
    flavor: Flavor,
    app_exe: &std::path::Path,
) -> std::io::Result<()> {
    let mut command = match flavor {
        Flavor::Nsis => {
            let mut c = Command::new(&staged.path);
            c.args(["/P", "/UPDATE", "/R"]);
            c
        }
        Flavor::Msi => msi_command(&staged.path, app_exe)?,
    };
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
}

/// Characters that would change what a `cmd` line means; neither path should contain any.
/// Only the Windows command line uses it, and the tests check it on every system.
#[cfg(any(windows, test))]
fn safe_for_cmd(path: &std::path::Path) -> bool {
    !path
        .to_string_lossy()
        .contains(['"', '&', '%', '^', '|', '<', '>'])
}

#[cfg(windows)]
fn msi_command(msi: &std::path::Path, app_exe: &std::path::Path) -> std::io::Result<Command> {
    use std::os::windows::process::CommandExt as _;
    if !safe_for_cmd(msi) || !safe_for_cmd(app_exe) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "a path has characters that are not allowed",
        ));
    }
    let mut c = Command::new("cmd");
    c.raw_arg(format!(
        "/C start \"\" /wait msiexec /i \"{}\" /passive /norestart & start \"\" \"{}\"",
        msi.display(),
        app_exe.display()
    ));
    Ok(c)
}

#[cfg(not(windows))]
fn msi_command(msi: &std::path::Path, _app_exe: &std::path::Path) -> std::io::Result<Command> {
    let mut c = Command::new("msiexec");
    c.arg("/i").arg(msi).arg("/passive");
    Ok(c)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::HashMap;

    use ed25519_dalek::SigningKey;

    use super::*;
    use crate::updater::sign_update_manifest;

    const GOOD_URL: &str = "https://github.com/chirag2793/uggla/releases/download/v0.1.0-beta.4/Uggla_0.1.0-beta.4_x64-setup.exe";

    struct Fake(RefCell<HashMap<String, Vec<u8>>>);
    impl Fetcher for Fake {
        fn fetch(&self, url: &str, dest: &Path, _max: u64) -> Result<(), UpdateError> {
            match self.0.borrow().get(url) {
                Some(bytes) => {
                    std::fs::write(dest, bytes).map_err(|e| UpdateError::Io(e.to_string()))
                }
                None => Err(UpdateError::Download(format!("404 {url}"))),
            }
        }
    }

    fn key() -> SigningKey {
        SigningKey::from_bytes(&[7u8; 32])
    }

    fn feed_json(version: &str, url: &str, payload: &[u8], channel: UpdateChannel) -> String {
        let manifest = sign_update_manifest(
            UpdateManifest {
                version: version.into(),
                channel,
                pub_date: Utc::now(),
                url: url.into(),
                sha256: Sha256::digest(payload).into(),
                signature: vec![],
            },
            &key(),
        );
        let wire = serde_json::json!({
            "version": manifest.version,
            "channel": manifest.channel.as_db_str(),
            "pub_date": manifest.pub_date,
            "url": manifest.url,
            "sha256": hex::encode(manifest.sha256),
            "signature": hex::encode(&manifest.signature),
        });
        serde_json::json!({ "nsis": wire, "msi": wire }).to_string()
    }

    fn engine_at(version: &str) -> UpdaterEngine {
        UpdaterEngine::new(key().verifying_key(), version, UpdateChannel::Beta)
    }

    fn run(
        feed: String,
        payload: &[u8],
        current: &str,
    ) -> (Result<Option<Staged>, UpdateError>, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let mut files = HashMap::new();
        files.insert("feed".to_string(), feed.into_bytes());
        files.insert(GOOD_URL.to_string(), payload.to_vec());
        let result = check_and_stage(
            &engine_at(current),
            &Fake(RefCell::new(files)),
            "feed",
            Flavor::Nsis,
            dir.path(),
        );
        (result, dir)
    }

    #[test]
    fn a_signed_newer_release_is_downloaded_and_checked() {
        let payload = b"pretend installer";
        let (result, dir) = run(
            feed_json("0.1.0-beta.4", GOOD_URL, payload, UpdateChannel::Beta),
            payload,
            "0.1.0-beta.3",
        );
        let staged = result.unwrap().expect("an update");
        assert_eq!(staged.version, "0.1.0-beta.4");
        assert_eq!(std::fs::read(&staged.path).unwrap(), payload);
        assert!(staged.path.starts_with(dir.path()));
    }

    #[test]
    fn the_same_or_an_older_release_is_not_an_update() {
        let payload = b"x";
        for current in ["0.1.0-beta.4", "0.1.0-beta.10", "0.1.0", "0.2.0-beta.1"] {
            let (result, _d) = run(
                feed_json("0.1.0-beta.4", GOOD_URL, payload, UpdateChannel::Beta),
                payload,
                current,
            );
            assert!(result.unwrap().is_none(), "current {current}");
        }
    }

    #[test]
    fn beta_ten_is_newer_than_beta_three() {
        let payload = b"x";
        let (result, _d) = run(
            feed_json("0.1.0-beta.10", GOOD_URL, payload, UpdateChannel::Beta),
            payload,
            "0.1.0-beta.3",
        );
        assert!(result.unwrap().is_some());
    }

    #[test]
    fn a_feed_signed_with_another_key_is_refused() {
        let payload = b"x";
        let feed = feed_json("0.1.0-beta.4", GOOD_URL, payload, UpdateChannel::Beta);
        let other = UpdaterEngine::new(
            SigningKey::from_bytes(&[9u8; 32]).verifying_key(),
            "0.1.0-beta.3",
            UpdateChannel::Beta,
        );
        let dir = tempfile::tempdir().unwrap();
        let mut files = HashMap::new();
        files.insert("feed".to_string(), feed.into_bytes());
        files.insert(GOOD_URL.to_string(), payload.to_vec());
        let err = check_and_stage(
            &other,
            &Fake(RefCell::new(files)),
            "feed",
            Flavor::Nsis,
            dir.path(),
        )
        .unwrap_err();
        assert!(
            matches!(err, UpdateError::Refused(UpdaterError::InvalidSignature)),
            "{err}"
        );
    }

    #[test]
    fn a_changed_field_breaks_the_signature() {
        let payload = b"x";
        let feed = feed_json("0.1.0-beta.4", GOOD_URL, payload, UpdateChannel::Beta)
            .replace("beta.4/Uggla_0.1.0-beta.4", "beta.4/Evil_0.1.0-beta.4");
        let (result, _d) = run(feed, payload, "0.1.0-beta.3");
        assert!(matches!(
            result.unwrap_err(),
            UpdateError::Refused(UpdaterError::InvalidSignature)
        ));
    }

    #[test]
    fn another_channel_is_refused() {
        let payload = b"x";
        let (result, _d) = run(
            feed_json("0.1.0-beta.4", GOOD_URL, payload, UpdateChannel::Stable),
            payload,
            "0.1.0-beta.3",
        );
        assert!(matches!(
            result.unwrap_err(),
            UpdateError::Refused(UpdaterError::ChannelMismatch)
        ));
    }

    #[test]
    fn an_installer_that_does_not_match_the_signed_checksum_is_deleted() {
        let (result, dir) = run(
            feed_json(
                "0.1.0-beta.4",
                GOOD_URL,
                b"the real one",
                UpdateChannel::Beta,
            ),
            b"a swapped one",
            "0.1.0-beta.3",
        );
        assert!(matches!(result.unwrap_err(), UpdateError::DigestMismatch));
        let left: Vec<_> = std::fs::read_dir(dir.path()).unwrap().collect();
        assert!(left.is_empty(), "nothing is left behind: {left:?}");
    }

    #[test]
    fn only_this_projects_release_downloads_are_allowed() {
        assert!(url_allowed(GOOD_URL));
        for bad in [
            "http://github.com/chirag2793/uggla/releases/download/v1/a.exe",
            "https://github.com/someone-else/uggla/releases/download/v1/a.exe",
            "https://github.com.evil.example/chirag2793/uggla/releases/download/v1/a.exe",
            "https://github.com/chirag2793/uggla/releases/download/../../x/a.exe",
            "https://github.com/chirag2793/uggla/releases/download/v1/a.exe?x=1",
            "https://github.com/chirag2793/uggla/releases/download/v1/a.zip",
            "https://github.com/chirag2793/uggla/releases/download/",
            "file:///C:/x.exe",
        ] {
            assert!(!url_allowed(bad), "{bad}");
        }
        let payload = b"x";
        let (result, _d) = run(
            feed_json(
                "0.1.0-beta.4",
                "https://example.com/Uggla_setup.exe",
                payload,
                UpdateChannel::Beta,
            ),
            payload,
            "0.1.0-beta.3",
        );
        assert!(matches!(result.unwrap_err(), UpdateError::BadUrl(_)));
    }

    #[test]
    fn a_broken_feed_is_an_error_not_a_panic() {
        for bad in ["", "{}", "not json", "{\"nsis\":{},\"msi\":{}}"] {
            let (result, _d) = run(bad.to_string(), b"x", "0.1.0-beta.3");
            assert!(matches!(result.unwrap_err(), UpdateError::Feed(_)), "{bad}");
        }
    }

    #[test]
    fn the_installer_flavour_follows_where_the_app_lives() {
        let local = PathBuf::from("users").join("a").join("Local");
        let per_user = local.join("Uggla").join("uggla-desktop.exe");
        let per_machine = PathBuf::from("program-files")
            .join("Uggla")
            .join("uggla-desktop.exe");
        assert_eq!(Flavor::of(&per_user, Some(&local)), Flavor::Nsis);
        assert_eq!(Flavor::of(&per_machine, Some(&local)), Flavor::Msi);
        assert_eq!(Flavor::of(&per_machine, None), Flavor::Msi);
    }

    #[test]
    fn the_update_key_must_be_32_bytes_of_hex() {
        assert!(engine_key(&hex::encode(key().verifying_key().to_bytes())).is_some());
        assert!(engine_key("abcd").is_none());
        assert!(engine_key("zz").is_none());
    }

    #[test]
    fn paths_with_shell_characters_are_not_put_on_a_command_line() {
        assert!(safe_for_cmd(std::path::Path::new(
            "C:/Program Files/Uggla/u.exe"
        )));
        for bad in ["a&b", "a\"b", "%PATH%", "a|b", "a^b", "a>b", "a<b"] {
            assert!(!safe_for_cmd(std::path::Path::new(bad)), "{bad}");
        }
    }
}
