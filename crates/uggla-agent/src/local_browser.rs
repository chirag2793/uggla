//! The local browser (spec 016): a visible browser on the user's own machine that a bot can
//! drive, with its own profile that the user signs in to.
//!
//! It is off for every bot until the user turns it on, the grant expires, and it can be revoked
//! at any moment, which closes the window. It is not a container: it has no network sandbox, so
//! the limits are applied to every navigation here instead. Private, loopback and cloud
//! metadata destinations are always refused, and the bot's block list applies.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};
use serde::Serialize;
use serde_json::Value;
use tokio::sync::Mutex;
use uggla_guest::browser::{
    BrowserEngine, ChromiumSettings, GuestBrowserRuntime, LocalBrowserSettings,
};
use uggla_sandbox::cdp::{CdpActionKind, ElementRef};
use uggla_sandbox::egress::{
    DnsResolver, EgressPolicyConfig, HickoryDnsResolver, domain_permitted, is_denied_ip,
};
use uuid::Uuid;

use crate::sandbox::render_snapshot;

const DEFAULT_TTL_MINUTES: i64 = 60;
const MAX_TTL_MINUTES: i64 = 8 * 60;

/// Names tried, in order, when `UGGLA_LOCAL_BROWSER_BIN` is not set.
const BROWSER_NAMES: &[&str] = &[
    "google-chrome",
    "google-chrome-stable",
    "chromium",
    "chromium-browser",
    "brave-browser",
    "microsoft-edge",
];

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct LocalBrowserStatus {
    /// A browser was found on this machine.
    pub available: bool,
    /// The user has granted this bot the local browser and the grant has not expired.
    pub active: bool,
    pub expires_at: Option<DateTime<Utc>>,
    /// File name of the browser that will be used, never its full path.
    pub browser: Option<String>,
}

struct Entry {
    runtime: GuestBrowserRuntime,
    expires_at: DateTime<Utc>,
    grant: u64,
}

pub struct LocalBrowserManager {
    data_dir: PathBuf,
    bin: Option<PathBuf>,
    headless: bool,
    resolver: Arc<dyn DnsResolver>,
    entries: Mutex<HashMap<Uuid, Arc<Mutex<Entry>>>>,
    grants: std::sync::atomic::AtomicU64,
    /// What each window last showed, so a click is judged by the real element.
    seen: crate::browser_risk::SeenElements,
}

fn find_on_path(name: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
}

impl LocalBrowserManager {
    #[must_use]
    pub fn new(data_dir: PathBuf, bin: Option<PathBuf>, headless: bool) -> Arc<Self> {
        Arc::new(Self {
            data_dir,
            bin,
            headless,
            resolver: Arc::new(HickoryDnsResolver::system_or_default()),
            entries: Mutex::new(HashMap::new()),
            grants: std::sync::atomic::AtomicU64::new(1),
            seen: crate::browser_risk::SeenElements::default(),
        })
    }

    /// `UGGLA_LOCAL_BROWSER_BIN` picks the browser; otherwise the first of a list of common
    /// browsers on `PATH`. `UGGLA_LOCAL_BROWSER_HEADLESS=1` hides the window (tests, servers
    /// without a display).
    #[must_use]
    pub fn from_env(data_dir: PathBuf) -> Arc<Self> {
        let bin = std::env::var_os("UGGLA_LOCAL_BROWSER_BIN")
            .map(PathBuf::from)
            .filter(|p| p.is_file())
            .or_else(|| BROWSER_NAMES.iter().find_map(|n| find_on_path(n)));
        let headless = matches!(
            std::env::var("UGGLA_LOCAL_BROWSER_HEADLESS")
                .ok()
                .as_deref(),
            Some("1" | "true" | "on")
        );
        Self::new(data_dir, bin, headless)
    }

    fn browser_name(&self) -> Option<String> {
        self.bin
            .as_deref()
            .and_then(Path::file_name)
            .map(|n| n.to_string_lossy().into_owned())
    }

    pub async fn status(&self, bot_id: Uuid) -> LocalBrowserStatus {
        let expires_at = match self.entries.lock().await.get(&bot_id) {
            Some(entry) => {
                let expires = entry.lock().await.expires_at;
                (expires > Utc::now()).then_some(expires)
            }
            None => None,
        };
        LocalBrowserStatus {
            available: self.bin.is_some(),
            active: expires_at.is_some(),
            expires_at,
            browser: self.browser_name(),
        }
    }

    /// Grants a bot the local browser for `ttl_minutes` (default one hour, at most eight). The
    /// window opens on the bot's first navigation, not now.
    pub async fn enable(
        self: &Arc<Self>,
        bot_id: Uuid,
        bot_name: Option<&str>,
        ttl_minutes: Option<i64>,
    ) -> Result<LocalBrowserStatus, String> {
        let Some(bin) = self.bin.clone() else {
            return Err("no Chrome, Chromium, Brave or Edge was found on this machine; set UGGLA_LOCAL_BROWSER_BIN".into());
        };
        let ttl = ttl_minutes
            .unwrap_or(DEFAULT_TTL_MINUTES)
            .clamp(1, MAX_TTL_MINUTES);
        // Replacing a grant closes the previous window first.
        self.revoke(bot_id).await;

        let work = self.data_dir.join(bot_id.to_string());
        std::fs::create_dir_all(&work).map_err(|e| format!("{}: {e}", work.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&work, std::fs::Permissions::from_mode(0o700));
        }
        // The profile holds the cookies of every site the user signs in to here.
        #[cfg(not(unix))]
        {
            let _ = uggla_core::private_fs::restrict_to_owner(&work);
        }
        let port = free_loopback_port()?;
        let runtime = GuestBrowserRuntime::with_engine(
            work.clone(),
            String::new(),
            BrowserEngine::Chromium(ChromiumSettings {
                bin,
                proxy_addr: String::new(),
                devtools_port: port,
                on_desktop: false,
                local: Some(LocalBrowserSettings {
                    profile_dir: work.join("profile"),
                    headless: self.headless,
                    // The title bar says whose window it is (T009).
                    window_name: Some(match bot_name {
                        Some(name) => format!("Uggla: {name} is using this window"),
                        None => "Uggla: a bot is using this window".to_string(),
                    }),
                }),
            }),
        );
        let expires_at = Utc::now() + Duration::minutes(ttl);
        let grant = self
            .grants
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.entries.lock().await.insert(
            bot_id,
            Arc::new(Mutex::new(Entry {
                runtime,
                expires_at,
                grant,
            })),
        );

        // The grant ends by itself.
        let manager = Arc::clone(self);
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(ttl.unsigned_abs() * 60)).await;
            manager.revoke_grant(bot_id, grant).await;
        });
        Ok(self.status(bot_id).await)
    }

    /// Ends the grant and closes the window. Returns whether there was one.
    pub async fn revoke(&self, bot_id: Uuid) -> bool {
        let entry = self.entries.lock().await.remove(&bot_id);
        self.seen.forget(bot_id);
        match entry {
            Some(entry) => {
                entry.lock().await.runtime.close_browser().await;
                true
            }
            None => false,
        }
    }

    async fn revoke_grant(&self, bot_id: Uuid, grant: u64) {
        let current = self.entries.lock().await.get(&bot_id).cloned();
        if let Some(entry) = current
            && entry.lock().await.grant == grant
        {
            self.revoke(bot_id).await;
        }
    }

    /// Raises the bot's browser window above the user's other windows. `Ok(false)` when the
    /// window has not opened yet; an error when the bot has no grant.
    pub async fn bring_to_front(&self, bot_id: Uuid) -> Result<bool, String> {
        let entry = self
            .entries
            .lock()
            .await
            .get(&bot_id)
            .cloned()
            .ok_or_else(|| "the local browser is not enabled for this bot".to_string())?;
        let mut guard = entry.lock().await;
        guard.runtime.bring_to_front().await
    }

    /// The element a browser call points at, if this bot's window showed it.
    #[must_use]
    pub fn seen_element(
        &self,
        bot_id: Uuid,
        args: &Value,
    ) -> Option<crate::browser_risk::SeenElement> {
        self.seen.find(bot_id, args)
    }

    pub async fn is_active(&self, bot_id: Uuid) -> bool {
        self.status(bot_id).await.active
    }

    /// Runs one browser tool call in the bot's local browser.
    pub async fn run(
        &self,
        bot_id: Uuid,
        tool: &str,
        args: &Value,
        policy: &EgressPolicyConfig,
    ) -> Result<String, String> {
        let entry = self
            .entries
            .lock()
            .await
            .get(&bot_id)
            .cloned()
            .ok_or_else(|| "the local browser is not enabled for this bot".to_string())?;
        let mut guard = entry.lock().await;
        if guard.expires_at <= Utc::now() {
            drop(guard);
            self.revoke(bot_id).await;
            return Err(
                "the local browser grant has expired; ask the user to enable it again".into(),
            );
        }
        let rt = &mut guard.runtime;
        let result = match tool {
            "browser_open" => {
                let url = args
                    .get("url")
                    .and_then(Value::as_str)
                    .ok_or("missing string argument `url`")?;
                check_navigation(url, policy, self.resolver.as_ref()).await?;
                let page = rt.open_url(url, 1).await?;
                Self::verify_page(rt, &page.url, policy, self.resolver.as_ref()).await?;
                format!("opened {} ({}) [{}]", page.url, page.title, page.page_id)
            }
            "browser_back" => {
                let page = rt.back().await?;
                Self::verify_page(rt, &page.url, policy, self.resolver.as_ref()).await?;
                format!("back to {} ({}) [{}]", page.url, page.title, page.page_id)
            }
            "browser_read" => {
                let offset = args.get("offset").and_then(Value::as_u64).unwrap_or(0);
                let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(12_000);
                let to_usize = |v: u64| usize::try_from(v).unwrap_or(usize::MAX);
                let w = rt.read_text(to_usize(offset), to_usize(limit)).await?;
                crate::sandbox::render_page_window(
                    &w.text,
                    offset,
                    w.total_chars as u64,
                    w.next_offset.map(|n| n as u64),
                )
            }
            "browser_logs" => {
                let q = crate::sandbox::parse_logs_args(args)?;
                crate::sandbox::render_logs(&rt.read_logs(q.since, q.max, q.min_level))
            }
            "browser_snapshot" => {
                let page_id = args.get("page_id").and_then(Value::as_str).unwrap_or("");
                let snap = rt.snapshot(page_id).await.map_err(|e| e.to_string())?;
                self.seen.remember(bot_id, &snap);
                render_snapshot(&snap)
            }
            "browser_click" | "browser_type" => {
                let el: ElementRef = serde_json::from_value(
                    args.get("element_ref")
                        .cloned()
                        .ok_or("missing `element_ref`")?,
                )
                .map_err(|e| format!("invalid element_ref: {e}"))?;
                let kind = if tool == "browser_click" {
                    CdpActionKind::Click
                } else {
                    if args
                        .get("secret_handle")
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.is_empty())
                    {
                        return Err("saved secrets are not used in the local browser; sign in yourself in its window".into());
                    }
                    CdpActionKind::Type {
                        text: args
                            .get("text")
                            .and_then(Value::as_str)
                            .ok_or("missing string argument `text`")?
                            .to_string(),
                    }
                };
                let wait = crate::sandbox::wait_arg(args)?.map(u64::from);
                let out = rt
                    .act_with_wait(&el, &kind, wait)
                    .await
                    .map_err(|e| e.to_string())?;
                // A click can navigate. Check where the page ended up.
                let page = rt.sync_chromium_page().await?;
                Self::verify_page(rt, &page.url, policy, self.resolver.as_ref()).await?;
                out
            }
            n if crate::browser_qa_tools::is_qa_tool(n) => {
                use crate::browser_qa_tools as qa;
                use uggla_sandbox::browser_qa::{BrowserQaOp, TabAction};
                // Only the bot's own computer holds files meant for pages, and its pictures are
                // what the model is shown; this window is on the user's machine.
                if n == qa::UPLOAD {
                    return Err("files are uploaded only from the bot's own computer, never from the local browser on this machine".into());
                }
                if n == qa::SCREENSHOT {
                    return Err("screenshots are taken in the bot's own computer; the local browser window is on the user's screen".into());
                }
                let op = qa::parse(n, args, crate::sandbox::wait_arg)?;
                if let BrowserQaOp::Tabs {
                    action: TabAction::New { url: Some(url) },
                } = &op
                {
                    check_navigation(url, policy, self.resolver.as_ref()).await?;
                }
                // A key can submit a form and a tab can show another page: check where it is.
                let may_move = matches!(
                    &op,
                    BrowserQaOp::Key { .. }
                        | BrowserQaOp::Tabs {
                            action: TabAction::New { .. }
                                | TabAction::Switch { .. }
                                | TabAction::Close { .. }
                        }
                );
                let out = rt.qa(op).await;
                if may_move {
                    let page = rt.sync_chromium_page().await?;
                    Self::verify_page(rt, &page.url, policy, self.resolver.as_ref()).await?;
                }
                qa::render(&out)?
            }
            other => return Err(format!("`{other}` is not a local browser tool")),
        };
        Ok(result)
    }

    /// If the page ended up somewhere that is not allowed (a redirect, a link), the window is
    /// closed rather than left sitting on it.
    async fn verify_page(
        rt: &mut GuestBrowserRuntime,
        url: &str,
        policy: &EgressPolicyConfig,
        resolver: &dyn DnsResolver,
    ) -> Result<(), String> {
        if url == "about:blank" {
            return Ok(());
        }
        if let Err(why) = check_navigation(url, policy, resolver).await {
            rt.close_browser().await;
            return Err(format!("{why}; the local browser window was closed"));
        }
        Ok(())
    }
}

fn free_loopback_port() -> Result<u16, String> {
    std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .map(|a| a.port())
        .map_err(|e| format!("no free local port: {e}"))
}

/// The host part of an http(s) URL, lowercase and without port, userinfo or trailing dot.
fn host_of(url: &str) -> Result<String, String> {
    let (scheme, rest) = url
        .split_once("://")
        .ok_or_else(|| "only http and https addresses can be opened".to_string())?;
    if !matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https") {
        return Err("only http and https addresses can be opened".into());
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    // Anything before the last `@` is credentials, never the host.
    let host_port = authority.rsplit('@').next().unwrap_or("");
    let host = if let Some(inner) = host_port.strip_prefix('[') {
        inner.split(']').next().unwrap_or("")
    } else {
        host_port.split(':').next().unwrap_or("")
    };
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty() {
        return Err("the address has no host".into());
    }
    Ok(host)
}

/// Whether the local browser may go to `url`. Private networks, loopback and cloud metadata
/// are never allowed, whatever the site rules say; then the bot's rules apply.
pub async fn check_navigation(
    url: &str,
    policy: &EgressPolicyConfig,
    resolver: &dyn DnsResolver,
) -> Result<(), String> {
    let host = host_of(url)?;
    let local_name = host == "localhost"
        || [".localhost", ".local", ".internal", ".lan", ".home.arpa"]
            .iter()
            .any(|suffix| host.ends_with(suffix));
    if local_name {
        return Err(format!("{host} is a private address and is never opened"));
    }
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        if is_denied_ip(ip, &policy.host_interface_ips) {
            return Err(format!("{host} is a private address and is never opened"));
        }
        if !policy.allowed_domain_suffixes.is_empty() {
            return Err(
                "addresses by number are not allowed while the bot has an allow list".into(),
            );
        }
        return Ok(());
    }
    if !domain_permitted(
        &host,
        &policy.allowed_domain_suffixes,
        &policy.blocked_domain_suffixes,
    ) {
        return Err(format!("{host} is blocked by this bot's site rules"));
    }
    let ips = resolver
        .resolve(&host)
        .await
        .map_err(|e| format!("could not look up {host}: {e}"))?;
    if let Some(ip) = ips
        .iter()
        .find(|ip| is_denied_ip(**ip, &policy.host_interface_ips))
    {
        return Err(format!(
            "{host} resolves to a private address ({ip}) and is never opened"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::IpAddr;

    struct Fixed(Vec<IpAddr>);

    #[async_trait::async_trait]
    impl DnsResolver for Fixed {
        async fn resolve(
            &self,
            _host: &str,
        ) -> Result<Vec<IpAddr>, uggla_sandbox::egress::EgressError> {
            Ok(self.0.clone())
        }
    }

    fn public() -> Fixed {
        Fixed(vec!["93.184.216.34".parse().unwrap()])
    }

    async fn check(url: &str, policy: &EgressPolicyConfig) -> Result<(), String> {
        check_navigation(url, policy, &public()).await
    }

    #[tokio::test]
    async fn public_sites_are_open_by_default() {
        let policy = EgressPolicyConfig::default();
        assert!(
            check("https://github.com/simplexai-labs/linger", &policy)
                .await
                .is_ok()
        );
        assert!(
            check("http://example.org:8080/a?b=c#d", &policy)
                .await
                .is_ok()
        );
    }

    #[tokio::test]
    async fn private_destinations_are_never_opened() {
        let policy = EgressPolicyConfig::default();
        for url in [
            "http://localhost:8081/v1/bots",
            "http://127.0.0.1:5173/",
            "http://[::1]/",
            "http://192.168.1.1/",
            "http://10.0.0.5:3000/",
            "http://169.254.169.254/latest/meta-data/",
            "http://printer.local/",
            "http://db.internal/",
        ] {
            assert!(check(url, &policy).await.is_err(), "{url} must be refused");
        }
    }

    #[tokio::test]
    async fn a_name_that_resolves_to_a_private_address_is_refused() {
        let rebinding = Fixed(vec!["127.0.0.1".parse().unwrap()]);
        let err = check_navigation(
            "https://evil.example/",
            &EgressPolicyConfig::default(),
            &rebinding,
        )
        .await
        .unwrap_err();
        assert!(err.contains("private"), "{err}");
    }

    #[tokio::test]
    async fn credentials_in_the_url_cannot_disguise_the_host() {
        let policy = EgressPolicyConfig::default();
        assert!(
            check("http://github.com@127.0.0.1/", &policy)
                .await
                .is_err()
        );
        assert!(
            check("http://github.com:pw@localhost/", &policy)
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn only_http_and_https_are_opened() {
        let policy = EgressPolicyConfig::default();
        for url in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "view-source:https://x.com",
            "ftp://x.com/",
            "github.com",
        ] {
            assert!(check(url, &policy).await.is_err(), "{url}");
        }
    }

    #[tokio::test]
    async fn the_bots_block_list_and_allow_list_apply() {
        let blocked = EgressPolicyConfig {
            blocked_domain_suffixes: vec!["evil.com".into()],
            ..EgressPolicyConfig::default()
        };
        assert!(check("https://cdn.evil.com/", &blocked).await.is_err());
        assert!(check("https://notevil.com/", &blocked).await.is_ok());

        let allow = EgressPolicyConfig {
            allowed_domain_suffixes: vec!["github.com".into()],
            ..EgressPolicyConfig::default()
        };
        assert!(check("https://github.com/", &allow).await.is_ok());
        assert!(check("https://example.org/", &allow).await.is_err());
        assert!(check("http://93.184.216.34/", &allow).await.is_err());
    }

    #[tokio::test]
    async fn the_grant_is_off_until_enabled_and_revocable() {
        let tmp = tempfile::tempdir().unwrap();
        let manager = LocalBrowserManager::new(
            tmp.path().to_path_buf(),
            Some(PathBuf::from("/bin/true")),
            true,
        );
        let bot = Uuid::new_v4();

        let before = manager.status(bot).await;
        assert!(before.available && !before.active);
        let err = manager
            .run(
                bot,
                "browser_open",
                &serde_json::json!({"url": "https://example.org/"}),
                &EgressPolicyConfig::default(),
            )
            .await
            .unwrap_err();
        assert!(err.contains("not enabled"), "{err}");

        let on = manager.enable(bot, Some("Owl"), Some(30)).await.unwrap();
        assert!(on.active && on.expires_at.is_some());
        assert_eq!(
            on.browser.as_deref(),
            Some("true"),
            "only the file name is exposed"
        );
        assert!(manager.is_active(bot).await);

        assert!(manager.revoke(bot).await);
        assert!(!manager.is_active(bot).await);
        assert!(!manager.revoke(bot).await, "revoking twice is harmless");
    }

    fn element_ref_json() -> Value {
        serde_json::json!({
            "page_id": "page-1", "frame_id": "f", "backend_node_id": 7,
            "snapshot_version": 1, "role": "textbox", "name": "Password"
        })
    }

    #[tokio::test]
    async fn saved_secrets_are_never_typed_into_the_local_browser() {
        let tmp = tempfile::tempdir().unwrap();
        let manager = LocalBrowserManager::new(
            tmp.path().to_path_buf(),
            Some(PathBuf::from("/bin/true")),
            true,
        );
        let bot = Uuid::new_v4();
        manager.enable(bot, None, None).await.unwrap();
        let err = manager
            .run(
                bot,
                "browser_type",
                &serde_json::json!({"element_ref": element_ref_json(), "secret_handle": "vault:github"}),
                &EgressPolicyConfig::default(),
            )
            .await
            .unwrap_err();
        assert!(err.contains("sign in yourself"), "{err}");
        manager.revoke(bot).await;
    }

    #[tokio::test]
    async fn the_local_browser_uploads_nothing_and_opens_no_tab_somewhere_private() {
        let tmp = tempfile::tempdir().unwrap();
        let manager = LocalBrowserManager::new(
            tmp.path().to_path_buf(),
            Some(PathBuf::from("/bin/true")),
            true,
        );
        let bot = Uuid::new_v4();
        manager.enable(bot, None, None).await.unwrap();
        let policy = EgressPolicyConfig::default();
        let upload = manager
            .run(
                bot,
                "browser_upload",
                &serde_json::json!({"element_ref": element_ref_json(), "paths": ["cv.pdf"]}),
                &policy,
            )
            .await
            .unwrap_err();
        assert!(upload.contains("bot's own computer"), "{upload}");
        let shot = manager
            .run(bot, "browser_screenshot", &serde_json::json!({}), &policy)
            .await
            .unwrap_err();
        assert!(shot.contains("bot's own computer"), "{shot}");
        let tab = manager
            .run(
                bot,
                "browser_tabs",
                &serde_json::json!({"action": "new", "url": "http://169.254.169.254/"}),
                &policy,
            )
            .await
            .unwrap_err();
        assert!(!tab.is_empty());
        manager.revoke(bot).await;
    }

    #[tokio::test]
    async fn a_page_that_ends_somewhere_private_closes_the_window() {
        let tmp = tempfile::tempdir().unwrap();
        let mut rt = GuestBrowserRuntime::with_engine(
            tmp.path().to_path_buf(),
            String::new(),
            BrowserEngine::Disabled,
        );
        let policy = EgressPolicyConfig::default();
        assert!(
            LocalBrowserManager::verify_page(&mut rt, "https://example.org/", &policy, &public())
                .await
                .is_ok()
        );
        let err = LocalBrowserManager::verify_page(
            &mut rt,
            "http://169.254.169.254/",
            &policy,
            &public(),
        )
        .await
        .unwrap_err();
        assert!(err.contains("window was closed"), "{err}");
        // A redirect to a name that resolves privately is caught the same way.
        let rebinding = Fixed(vec!["10.0.0.9".parse().unwrap()]);
        assert!(
            LocalBrowserManager::verify_page(
                &mut rt,
                "https://sneaky.example/",
                &policy,
                &rebinding
            )
            .await
            .is_err()
        );
    }

    #[tokio::test]
    async fn enabling_without_a_browser_explains_what_to_do() {
        let tmp = tempfile::tempdir().unwrap();
        let manager = LocalBrowserManager::new(tmp.path().to_path_buf(), None, true);
        let err = manager
            .enable(Uuid::new_v4(), None, None)
            .await
            .unwrap_err();
        assert!(err.contains("UGGLA_LOCAL_BROWSER_BIN"), "{err}");
        assert!(!manager.status(Uuid::new_v4()).await.available);
    }

    #[tokio::test]
    async fn the_time_limit_is_clamped() {
        let tmp = tempfile::tempdir().unwrap();
        let manager = LocalBrowserManager::new(
            tmp.path().to_path_buf(),
            Some(PathBuf::from("/bin/true")),
            true,
        );
        let bot = Uuid::new_v4();
        let long = manager.enable(bot, None, Some(100_000)).await.unwrap();
        let minutes = (long.expires_at.unwrap() - Utc::now()).num_minutes();
        assert!(
            (MAX_TTL_MINUTES - 1..=MAX_TTL_MINUTES).contains(&minutes),
            "{minutes}"
        );
        manager.revoke(bot).await;
    }

    #[tokio::test]
    async fn bringing_the_window_forward_needs_a_grant_and_an_open_window() {
        let tmp = tempfile::tempdir().unwrap();
        let manager = LocalBrowserManager::new(
            tmp.path().to_path_buf(),
            Some(PathBuf::from("/bin/true")),
            true,
        );
        let bot = Uuid::new_v4();
        assert!(manager.bring_to_front(bot).await.is_err());
        manager.enable(bot, Some("Owl"), None).await.unwrap();
        // The window opens on the bot's first page, so there is nothing to raise yet.
        assert_eq!(manager.bring_to_front(bot).await, Ok(false));
        manager.revoke(bot).await;
        assert!(manager.bring_to_front(bot).await.is_err());
    }
}
