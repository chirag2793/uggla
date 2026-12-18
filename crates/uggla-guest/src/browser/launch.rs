#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChromiumLaunchConfig {
    pub proxy_url: String,
    pub profile_dir: String,
    /// `true` shows the browser on the computer's desktop (`DISPLAY=:99`) instead of running it
    /// headless. Everything else, the process sandbox and the proxy included, is the same.
    pub on_desktop: bool,
}

/// Flags that differ when the browser is shown on the desktop. It fills the screen with no
/// address bar or tabs (kiosk), so the page is the same 1280x800 the headless browser renders,
/// and it keeps rendering when another window covers it, so the bot's tools never stall on a
/// page Chromium decided nobody can see.
const ON_DESKTOP_ARGS: &[&str] = &[
    "--ozone-platform=x11",
    "--kiosk",
    "--window-position=0,0",
    "--disable-backgrounding-occluded-windows",
    "--disable-renderer-backgrounding",
    "--disable-background-timer-throttling",
    // There is no keyring on the desktop. Saying so keeps Chromium from waiting on one and
    // keeps the profile readable in both modes.
    "--password-store=basic",
];

/// Builds Chromium CLI flags with the Chromium process sandbox strictly ENABLED
/// (FR-001: `--no-sandbox` is forbidden).
#[must_use]
pub fn build_chromium_args(cfg: &ChromiumLaunchConfig) -> Vec<String> {
    let mut args: Vec<String> = if cfg.on_desktop {
        ON_DESKTOP_ARGS.iter().map(|a| (*a).to_string()).collect()
    } else {
        vec!["--headless=new".into()]
    };
    args.extend([
        "--disable-gpu".into(),
        "--disable-dev-shm-usage".into(),
        "--no-first-run".into(),
        "--no-default-browser-check".into(),
        // DevTools runs over a private pipe held only by sandboxd, never a TCP port. A port,
        // even on loopback, is reachable from the bot's own shell in the same network
        // namespace, and DevTools has no authentication.
        "--remote-debugging-pipe".into(),
        // Every destination, loopback included, goes through the egress proxy, so page content
        // cannot reach services listening on the computer's loopback.
        "--proxy-bypass-list=<-loopback>".into(),
        // One tab; popups would open targets nobody is watching.
        "--block-new-web-contents".into(),
        "--disable-extensions".into(),
        "--disable-background-networking".into(),
        "--disable-sync".into(),
        "--disable-breakpad".into(),
        // A crash dump holds page memory. Keep it on the volatile tmpfs, never in the
        // persistent workspace or the sealed profile.
        "--crash-dumps-dir=/tmp/crashpad".into(),
        "--mute-audio".into(),
        "--hide-scrollbars".into(),
        "--window-size=1280,800".into(),
        format!("--proxy-server={}", cfg.proxy_url),
        format!("--user-data-dir={}", cfg.profile_dir),
        "about:blank".into(),
    ]);
    args
}

/// A browser the user can see, on their own machine: a dedicated profile, no proxy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalLaunchConfig {
    pub profile_dir: String,
    pub devtools_port: u16,
    /// Headless is for tests and machines without a display.
    pub headless: bool,
    /// Shown in the window's title bar and the task switcher, so the user can tell the bot's
    /// window from their own (spec 016, T009).
    pub window_name: Option<String>,
}

/// Flags for the local, visible browser. The process sandbox stays ON (`--no-sandbox` is never
/// passed) and DevTools listens on loopback only. There is no proxy: the user chose to give
/// this bot a real browser, so navigation limits are applied by the caller, not the network.
#[must_use]
pub fn build_local_chromium_args(cfg: &LocalLaunchConfig) -> Vec<String> {
    let mut args = vec![
        "--no-first-run".to_string(),
        "--no-default-browser-check".to_string(),
        "--remote-debugging-address=127.0.0.1".to_string(),
        // One tab: the driver follows a single page target.
        "--block-new-web-contents".to_string(),
        "--disable-sync".to_string(),
        "--disable-breakpad".to_string(),
        "--window-size=1280,900".to_string(),
        format!("--user-data-dir={}", cfg.profile_dir),
        format!("--remote-debugging-port={}", cfg.devtools_port),
    ];
    if let Some(name) = cfg
        .window_name
        .as_deref()
        .map(window_label)
        .filter(|n| !n.is_empty())
    {
        args.push(format!("--window-name={name}"));
    }
    if cfg.headless {
        args.push("--headless=new".to_string());
    }
    args.push("about:blank".to_string());
    args
}

/// A window name safe to pass as one argument: printable characters only, at most 80.
fn window_label(name: &str) -> String {
    name.chars()
        .filter(|c| !c.is_control())
        .take(80)
        .collect::<String>()
        .trim()
        .to_string()
}

#[cfg(test)]
mod guest_tests {
    use super::*;

    fn cfg(on_desktop: bool) -> ChromiumLaunchConfig {
        ChromiumLaunchConfig {
            proxy_url: "http://127.0.0.1:8888".into(),
            profile_dir: "/workspace/.chrome-profile".into(),
            on_desktop,
        }
    }

    #[test]
    fn headless_is_the_default_and_unchanged() {
        let args = build_chromium_args(&cfg(false));
        assert_eq!(args[0], "--headless=new");
        for flag in ON_DESKTOP_ARGS {
            assert!(!args.iter().any(|a| a == flag), "{flag} in headless args");
        }
    }

    #[test]
    fn on_the_desktop_the_browser_is_shown_full_screen() {
        let args = build_chromium_args(&cfg(true));
        assert!(
            !args.iter().any(|a| a.starts_with("--headless")),
            "{args:?}"
        );
        for flag in ["--kiosk", "--ozone-platform=x11", "--window-size=1280,800"] {
            assert!(args.iter().any(|a| a == flag), "missing {flag}: {args:?}");
        }
        assert_eq!(args.last().map(String::as_str), Some("about:blank"));
    }

    #[test]
    fn both_modes_keep_the_sandbox_proxy_and_a_private_devtools_pipe() {
        for on_desktop in [false, true] {
            let args = build_chromium_args(&cfg(on_desktop));
            let joined = args.join(" ");
            assert!(!joined.contains("no-sandbox"), "{joined}");
            assert!(!joined.contains("remote-allow-origins"), "{joined}");
            // No DevTools port at all: nothing in the computer can connect to the browser.
            assert!(!joined.contains("remote-debugging-port"), "{joined}");
            assert!(!joined.contains("remote-debugging-address"), "{joined}");
            for flag in [
                "--proxy-server=http://127.0.0.1:8888",
                "--proxy-bypass-list=<-loopback>",
                "--remote-debugging-pipe",
                "--block-new-web-contents",
                "--disable-extensions",
                "--crash-dumps-dir=/tmp/crashpad",
                "--user-data-dir=/workspace/.chrome-profile",
            ] {
                assert!(args.iter().any(|a| a == flag), "missing {flag}: {joined}");
            }
        }
    }
}

#[cfg(test)]
mod local_tests {
    use super::*;

    fn cfg(headless: bool) -> LocalLaunchConfig {
        LocalLaunchConfig {
            profile_dir: "/home/u/.local/share/uggla/browser/bot-1".into(),
            devtools_port: 9333,
            headless,
            window_name: None,
        }
    }

    #[test]
    fn the_window_is_named_after_the_bot_without_control_characters() {
        let mut c = cfg(false);
        c.window_name = Some("Uggla: Research\nOwl is using this window".into());
        let args = build_local_chromium_args(&c);
        let named: Vec<_> = args
            .iter()
            .filter(|a| a.starts_with("--window-name="))
            .collect();
        assert_eq!(named.len(), 1);
        assert!(!named[0].contains('\n'), "{named:?}");
        assert!(named[0].contains("ResearchOwl is using this window"));
        assert!(
            !build_local_chromium_args(&cfg(false))
                .iter()
                .any(|a| a.starts_with("--window-name"))
        );
    }

    #[test]
    fn local_flags_use_a_dedicated_profile_and_loopback_devtools() {
        let args = build_local_chromium_args(&cfg(false));
        assert!(
            args.contains(&"--user-data-dir=/home/u/.local/share/uggla/browser/bot-1".to_string())
        );
        assert!(args.contains(&"--remote-debugging-port=9333".to_string()));
        assert!(args.contains(&"--remote-debugging-address=127.0.0.1".to_string()));
    }

    #[test]
    fn local_flags_never_disable_the_process_sandbox_or_add_a_proxy() {
        for headless in [false, true] {
            let joined = build_local_chromium_args(&cfg(headless)).join(" ");
            assert!(!joined.contains("no-sandbox"), "{joined}");
            assert!(!joined.contains("proxy-server"), "{joined}");
        }
    }

    #[test]
    fn headless_only_when_asked() {
        assert!(
            !build_local_chromium_args(&cfg(false))
                .iter()
                .any(|a| a.starts_with("--headless"))
        );
        assert!(
            build_local_chromium_args(&cfg(true))
                .iter()
                .any(|a| a.starts_with("--headless"))
        );
    }
}
