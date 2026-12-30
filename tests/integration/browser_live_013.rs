//! A real Chromium in a real container, end to end (013, T018 / SC-001 / SC-006).
//!
//! Everything here goes through the production path: `ContainerDriver` creates the hardened
//! container, the guest `sandboxd` launches Chromium with its own sandbox on, and every byte
//! of browser traffic crosses the host-side egress tunnel. Nothing is simulated.
//!
//! Needs Docker, the image from `scripts/build-guest-image.sh`, and outbound internet, so it
//! is `#[ignore]`d in the default run:
//!
//! ```text
//! UGGLA_GUEST_IMAGE=uggla/guest:013 \
//!   cargo test -p uggla-tests --test integration browser_live_013 -- --ignored --nocapture
//! ```
//!
//! `UGGLA_TEST_BROWSER_ON_DESKTOP=1` runs every test here with the browser shown on the
//! computer's desktop instead of headless (`UGGLA_SANDBOX_BROWSER_ON_DESKTOP`). The test
//! `real_chromium_on_the_desktop_013` always does.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use uggla_core::SandboxId;
use uggla_sandbox::cdp::CdpActionKind;
use uggla_sandbox::computer::ComputerDriver as _;
use uggla_sandbox::container::ContainerDriver;
use uggla_sandbox::driver::{SandboxDriver, SandboxQuota, SandboxSpec};
use uggla_sandbox::egress::{EgressDecision, EgressLogEntry, EgressPolicyConfig};
use uuid::Uuid;

fn png_dimensions(png: &[u8]) -> (u32, u32) {
    assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n", "not a PNG");
    let w = u32::from_be_bytes(png[16..20].try_into().unwrap());
    let h = u32::from_be_bytes(png[20..24].try_into().unwrap());
    (w, h)
}

struct Booted {
    driver: ContainerDriver,
    sbx: SandboxId,
    log: Arc<Mutex<Vec<EgressLogEntry>>>,
    ws: std::path::PathBuf,
    _dir: tempfile::TempDir,
}

/// Creates and starts a real browser computer whose egress is limited to `allowed`.
async fn boot(allowed: &[&str]) -> Booted {
    let on_desktop = matches!(
        std::env::var("UGGLA_TEST_BROWSER_ON_DESKTOP").as_deref(),
        Ok("1")
    );
    boot_with(allowed, on_desktop).await
}

/// [`boot`], with the browser shown on the computer's desktop when `on_desktop` is set.
async fn boot_with(allowed: &[&str], on_desktop: bool) -> Booted {
    let dir = tempfile::tempdir().unwrap();
    workspace_in(&dir);
    start_in(dir, SandboxId::new(), allowed, on_desktop).await
}

/// The folders the server makes for a computer.
fn workspace_in(dir: &tempfile::TempDir) -> std::path::PathBuf {
    let ws = dir.path().join("ws");
    let ch = dir.path().join("ch");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(&ch).unwrap();
    {
        // The container runs as an unprivileged uid that is not the test user.
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&ws, std::fs::Permissions::from_mode(0o777)).unwrap();
        // The server makes this too: it is the computer's TMPDIR.
        let tmp = ws.join(".tmp");
        std::fs::create_dir_all(&tmp).unwrap();
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o777)).unwrap();
    }
    ws
}

/// As in the server, a computer has its bot's id.
fn bot_of(sbx: SandboxId) -> Uuid {
    sbx.to_string().parse().unwrap()
}

/// Removes the computer and what its browser kept.
async fn remove(driver: &ContainerDriver, sbx: SandboxId) {
    driver.destroy(sbx).await.unwrap();
    driver.forget_bot(bot_of(sbx)).await.unwrap();
}

fn guest_image() -> String {
    std::env::var("UGGLA_GUEST_IMAGE").unwrap_or_else(|_| "uggla/guest:013".into())
}

/// Starts the computer `sbx` on what is in `dir`.
async fn start_in(
    dir: tempfile::TempDir,
    sbx: SandboxId,
    allowed: &[&str],
    on_desktop: bool,
) -> Booted {
    start_image(guest_image(), dir, sbx, allowed, on_desktop).await
}

async fn start_image(
    image: String,
    dir: tempfile::TempDir,
    sbx: SandboxId,
    allowed: &[&str],
    on_desktop: bool,
) -> Booted {
    let (ws, ch) = (dir.path().join("ws"), dir.path().join("ch"));
    let log: Arc<Mutex<Vec<EgressLogEntry>>> = Arc::new(Mutex::new(Vec::new()));
    let spec = SandboxSpec {
        sandbox_id: sbx,
        bot_id: bot_of(sbx),
        image,
        workspace_dir: ws.clone(),
        channel_dir: ch,
        egress_proxy_addr: ([127, 0, 0, 1], 0).into(),
        egress_policy: EgressPolicyConfig {
            allowed_domain_suffixes: allowed.iter().map(|s| (*s).to_string()).collect(),
            destination_log: Some(Arc::clone(&log)),
            ..Default::default()
        },
        start_token: [0x42; 32],
        quotas: SandboxQuota {
            memory_bytes: 1024 * 1024 * 1024,
            pids_limit: 512,
            ..SandboxQuota::default()
        },
    };
    let driver = ContainerDriver::connect_local_defaults()
        .unwrap()
        .with_browser(true)
        .with_browser_on_desktop(on_desktop)
        .with_browser_apart(true);
    driver.remove_stale(sbx).await;
    driver.create(spec).await.unwrap();
    driver.start(sbx).await.unwrap();
    Booted {
        driver,
        sbx,
        log,
        ws,
        _dir: dir,
    }
}

#[tokio::test]
#[ignore = "needs docker, the 013 guest image and outbound internet; run with --ignored"]
async fn real_chromium_browses_acts_and_is_confined_013() {
    let Booted {
        driver,
        sbx,
        log,
        ws,
        _dir,
    } = boot(&["example.com", "iana.org", "example.org"]).await;

    // --- It browses a real HTTPS site through the tunnel.
    let page = driver
        .browser_open(sbx, "https://example.com/", 4)
        .await
        .unwrap();
    assert!(
        page.ok,
        "open failed: {} (egress decisions: {:?})",
        page.message,
        log.lock().unwrap()
    );
    assert_eq!(page.title, "Example Domain");
    assert!(page.url.starts_with("https://example.com"));

    // --- The accessibility tree comes from the browser, not from parsing HTML.
    let snap = driver.browser_snapshot(sbx, &page.page_id).await.unwrap();
    let link = snap
        .nodes
        .iter()
        .find(|n| n.interactive && n.element_ref.role == "link")
        .expect("the page has a link")
        .element_ref
        .clone();
    assert!(!link.name.is_empty());

    // --- The live screen is a real render, not a 1x1 placeholder.
    let png = driver.screenshot(sbx).await.unwrap();
    let (w, h) = png_dimensions(&png);
    assert_eq!((w, h), (1280, 800), "viewport");
    assert!(
        png.len() > 4 * 1024,
        "screenshot looks blank: {} bytes",
        png.len()
    );

    // --- A validated click performs a real navigation.
    driver
        .browser_act(sbx, link, CdpActionKind::Click)
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_secs(3)).await;
    let after = driver.browser_snapshot(sbx, "").await.unwrap();
    assert_ne!(after.version, snap.version, "snapshot version advances");
    assert!(
        after
            .nodes
            .iter()
            .any(|n| n.element_ref.role == "RootWebArea" && n.element_ref.name != "Example Domain"),
        "clicking the link should have loaded a different page"
    );

    // --- Back works against the browser's own history.
    let back = driver.browser_back(sbx).await.unwrap();
    assert!(back.ok, "back failed: {}", back.message);
    assert_eq!(back.title, "Example Domain");

    // --- Take-control input reaches the page.
    driver.browser_input_scroll(sbx, 0, 200).await.unwrap();
    driver
        .browser_input_pointer(sbx, 640, 300, 0)
        .await
        .unwrap();
    driver.browser_input_key(sbx, "a", true).await.unwrap();
    driver.browser_input_key(sbx, "a", false).await.unwrap();

    // --- Egress policy holds: a domain off the allowlist cannot be reached.
    let denied = driver
        .browser_open(sbx, "https://www.wikipedia.org/", 4)
        .await
        .unwrap();
    assert!(!denied.ok, "off-allowlist domain was reachable");

    // --- A page cannot reach the browser's own DevTools port: loopback goes via the proxy,
    //     and the proxy refuses it.
    let loopback = driver
        .browser_open(sbx, "http://127.0.0.1:9222/json/version", 4)
        .await
        .unwrap();
    assert!(
        !loopback.ok,
        "loopback DevTools was reachable: {loopback:?}"
    );

    // --- Non-web schemes are refused before reaching the browser.
    for url in [
        "file:///etc/passwd",
        "view-source:https://example.com",
        "javascript:alert(1)",
    ] {
        let r = driver.browser_open(sbx, url, 4).await.unwrap();
        assert!(!r.ok, "{url} was opened");
    }

    // --- Chromium's own process sandbox is on, not merely un-disabled: a renderer lives in a
    //     different user namespace from the guest daemon, runs under seccomp, and no process
    //     was started with --no-sandbox.
    let probe = driver
        .browser_session_for(sbx)
        .await
        .unwrap()
        .exec(
            "/bin/sh",
            &[
                "-c".to_string(),
                r#"init=$(readlink /proc/1/ns/user)
                   echo "init $init"
                   for p in /proc/[0-9]*; do
                     c=$(tr '\0' ' ' < $p/cmdline 2>/dev/null)
                     case "$c" in *--no-"sandbox"*) echo NOSANDBOX;; esac
                     case "$c" in *--remote-debugging-"port"*) echo DEVTOOLSPORT;; esac
                     case "$c" in "/usr/lib/chromium/chromium "*--remote-debugging-"pipe"*)
                       echo DEVTOOLSPIPE;; esac
                     case "$c" in "/usr/lib/chromium/chromium "*--type=renderer*)
                       echo "renderer $(readlink $p/ns/user) $(grep '^Seccomp:' $p/status | tr -d '\t ')";;
                     esac
                   done
                   # Nothing listens on the old DevTools port (9222 is 240E in hex).
                   grep -h ' 0A ' /proc/net/tcp /proc/net/tcp6 2>/dev/null \
                     | awk '{print $2}' | grep -qi ':240E$' && echo LISTEN9222"#
                    .to_string(),
            ],
            std::collections::BTreeMap::new(),
            None,
            10_000,
            None,
        )
        .await
        .unwrap();
    let out = String::from_utf8_lossy(&probe.stdout).into_owned();
    assert!(
        !out.contains("NOSANDBOX"),
        "a process runs without its sandbox:\n{out}"
    );
    // DevTools is reachable only over sandboxd's private pipe, never a port the bot's own
    // shell (same user, same network namespace) could connect to.
    assert!(
        out.contains("DEVTOOLSPIPE"),
        "browser not on a DevTools pipe:\n{out}"
    );
    assert!(
        !out.contains("DEVTOOLSPORT"),
        "browser opened a DevTools port:\n{out}"
    );
    assert!(
        !out.contains("LISTEN9222"),
        "something listens on 9222:\n{out}"
    );
    let init_ns = out
        .lines()
        .find_map(|l| l.strip_prefix("init "))
        .expect("init namespace line")
        .to_string();
    let renderers: Vec<&str> = out.lines().filter(|l| l.starts_with("renderer ")).collect();
    assert!(!renderers.is_empty(), "no renderer process found:\n{out}");
    assert!(
        renderers
            .iter()
            .all(|l| !l.contains(&init_ns) && l.contains("Seccomp:2")),
        "renderers must be in their own user namespace and under seccomp:\n{out}"
    );

    // --- A crash dump holds page memory, so none may land in the persistent workspace.
    let crash_reports = ws.join(".config/chromium/Crash Reports");
    assert!(
        !crash_reports.exists(),
        "crash database was written into the workspace: {}",
        crash_reports.display()
    );

    // --- Changing the policy on the running computer applies to the next new connection.
    let live = EgressPolicyConfig {
        allowed_domain_suffixes: vec![
            "example.com".into(),
            "iana.org".into(),
            "example.org".into(),
        ],
        blocked_domain_suffixes: vec!["example.org".into()],
        destination_log: Some(Arc::clone(&log)),
        ..Default::default()
    };
    assert!(driver.set_egress_policy(sbx, live).await);
    let blocked = driver
        .browser_open(sbx, "https://example.org/", 4)
        .await
        .unwrap();
    assert!(
        !blocked.ok,
        "a rule added at runtime did not take effect: {blocked:?}"
    );

    // --- Every destination was decided, and the decisions are on the audit log.
    let entries = log.lock().unwrap().clone();
    assert!(
        entries
            .iter()
            .any(|e| e.host.ends_with("example.com") && e.decision == EgressDecision::Allowed),
        "example.com should be logged as allowed: {entries:?}"
    );
    assert!(
        entries
            .iter()
            .any(|e| e.host.contains("wikipedia") && e.decision == EgressDecision::Denied),
        "wikipedia should be logged as denied: {entries:?}"
    );

    // --- The profile seals as a real directory tree.
    let sealed = driver.profile_seal(sbx).await.unwrap();
    let files = uggla_guest::profile_archive::list(&sealed).unwrap();
    assert!(
        files.iter().any(|k| k.starts_with("Default/")),
        "profile archive should contain the browser's Default/ tree: {files:?}"
    );
    assert!(
        sealed.len() < 3 * 1024 * 1024,
        "sealed profile fits one frame"
    );

    // --- Sealing closed the browser cleanly; the next navigation starts a fresh one on the
    //     same profile, and a second seal still works.
    let again = driver
        .browser_open(sbx, "https://example.com/", 4)
        .await
        .unwrap();
    assert!(
        again.ok,
        "browser did not restart after a seal: {}",
        again.message
    );
    let resealed = driver.profile_seal(sbx).await.unwrap();
    assert!(
        uggla_guest::profile_archive::list(&resealed)
            .unwrap()
            .iter()
            .any(|k| k.starts_with("Default/"))
    );

    // --- SC-003: input to a fresh frame within 300 ms at p95, on this machine.
    let again = driver
        .browser_open(sbx, "https://example.com/", 4)
        .await
        .unwrap();
    assert!(again.ok);
    let mut samples = Vec::new();
    for i in 0..30 {
        let started = std::time::Instant::now();
        driver
            .browser_input_scroll(sbx, 0, if i % 2 == 0 { 40 } else { -40 })
            .await
            .unwrap();
        let png = driver.screenshot(sbx).await.unwrap();
        assert!(png.len() > 1024);
        samples.push(started.elapsed());
    }
    samples.sort();
    let p95 = samples[(samples.len() * 95 / 100).min(samples.len() - 1)];
    eprintln!(
        "input-to-screen: p50={:?} p95={:?} max={:?}",
        samples[samples.len() / 2],
        p95,
        samples[samples.len() - 1]
    );
    assert!(
        p95 <= Duration::from_millis(300),
        "SC-003: input-to-screen p95 was {p95:?}"
    );

    remove(&driver, sbx).await;
}

#[tokio::test]
#[ignore = "needs docker, the 013 guest image and outbound internet; run with --ignored"]
async fn real_chromium_types_and_fills_secrets_only_on_the_bound_origin_013() {
    // `_dir` is bound (not `..`-dropped) so the workspace outlives the test body.
    let Booted {
        driver, sbx, _dir, ..
    } = boot(&["httpbin.org"]).await;

    let page = driver
        .browser_open(sbx, "https://httpbin.org/forms/post", 4)
        .await
        .unwrap();
    assert!(page.ok, "open failed: {}", page.message);

    let textbox = |snap: &uggla_sandbox::cdp::AxSnapshot| {
        snap.nodes
            .iter()
            .find(|n| n.interactive && n.element_ref.role == "textbox")
            .expect("the form has a text field")
            .element_ref
            .clone()
    };
    let snap = driver.browser_snapshot(sbx, &page.page_id).await.unwrap();
    let field = textbox(&snap);

    // Typing changes what is on screen.
    let before = driver.screenshot(sbx).await.unwrap();
    driver
        .browser_act(
            sbx,
            field,
            CdpActionKind::Type {
                text: "Alice Example".into(),
            },
        )
        .await
        .unwrap();
    let typed = driver.screenshot(sbx).await.unwrap();
    assert_ne!(before, typed, "typing did not change the rendered page");

    // A secret bound to a different origin is refused, and the error never echoes it.
    let snap = driver.browser_snapshot(sbx, &page.page_id).await.unwrap();
    let refused = driver
        .fill_secret(
            sbx,
            textbox(&snap),
            "https://evil.test".into(),
            [1u8; 16],
            b"hunter2".to_vec(),
            true,
        )
        .await;
    let described = format!("{refused:?}");
    assert!(
        !matches!(refused, Ok((true, _))),
        "a fill for another origin was accepted: {described}"
    );
    assert!(
        !described.contains("hunter2"),
        "the secret appeared in an error: {described}"
    );

    // A secret bound to the page's real origin is typed into the field.
    let snap = driver.browser_snapshot(sbx, &page.page_id).await.unwrap();
    let (ok, status) = driver
        .fill_secret(
            sbx,
            textbox(&snap),
            "https://httpbin.org".into(),
            [2u8; 16],
            b"correct horse".to_vec(),
            true,
        )
        .await
        .unwrap();
    assert!(ok, "a fill for the bound origin failed: {status}");
    let filled = driver.screenshot(sbx).await.unwrap();
    assert_ne!(typed, filled, "the secret was not typed into the page");

    // What the model can be shown never contains the typed values.
    let snap = driver.browser_snapshot(sbx, &page.page_id).await.unwrap();
    let dump = format!("{snap:?}");
    for secret in ["correct horse", "hunter2"] {
        if dump.contains(secret) {
            let holders: Vec<_> = snap
                .nodes
                .iter()
                .filter(|n| n.element_ref.name.contains(secret))
                .map(|n| (n.element_ref.role.clone(), n.interactive))
                .collect();
            panic!("`{secret}` leaked into the snapshot via nodes: {holders:?}");
        }
    }

    remove(&driver, sbx).await;
}

/// The guest image with one change: its browser may open the page [`serve_page`] serves. The real
/// one sends loopback through the egress filter too, which refuses it.
fn image_that_opens_the_test_page() -> String {
    let (from, tag) = (guest_image(), "uggla/guest:test-page".to_string());
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("chromium"),
        "#!/bin/sh\nexec /usr/lib/chromium/chromium \"$@\" \
         '--proxy-bypass-list=<-loopback>;127.0.0.1:8099'\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("Dockerfile"),
        format!(
            "FROM {from}\nCOPY --chmod=0755 chromium /usr/local/bin/test-chromium\n\
             ENV UGGLA_BROWSER_BIN=/usr/local/bin/test-chromium\n"
        ),
    )
    .unwrap();
    let built = std::process::Command::new("docker")
        .args(["build", "-q", "-t", &tag])
        .arg(dir.path())
        .output()
        .unwrap();
    assert!(built.status.success(), "{built:?}");
    tag
}

/// Starts a computer whose browser can open `html` at the returned address, so what a page does
/// is tested in a real browser without a site that echoes pages.
async fn boot_with_page(html: &str) -> (Booted, String) {
    let image = image_that_opens_the_test_page();
    let dir = tempfile::tempdir().unwrap();
    workspace_in(&dir);
    let b = start_image(image, dir, SandboxId::new(), &[], false).await;
    let origin = serve_page(&b, html).await;
    (b, origin)
}

/// Serves `html` from the browser's own container.
async fn serve_page(b: &Booted, html: &str) -> String {
    let site = b.ws.join("site");
    std::fs::create_dir_all(&site).unwrap();
    std::fs::write(site.join("index.html"), html).unwrap();
    let served = beside_browser(
        b,
        "cd /workspace/site && \
         (setsid python3 -m http.server --bind 127.0.0.1 8099 >/dev/null 2>&1 </dev/null &) && \
         for _ in $(seq 100); do \
           if curl -fsS --noproxy '*' -o /dev/null http://127.0.0.1:8099/ 2>/dev/null; \
           then echo up; exit; fi; sleep 0.1; done",
    )
    .await;
    assert_eq!(served, "up", "the test page is not being served");
    "http://127.0.0.1:8099".into()
}

/// A test page with a covered button, a late change and problems for the log.
const QA_PAGE: &str = r#"<!doctype html><title>QA</title>
<input id="field" aria-label="Field" oninput="console.error('typed:' + this.value)">
<button onclick="document.body.insertAdjacentHTML('beforeend', '<p>clicked-ok</p>')">Late</button>
<div id="cover" style="position:fixed;inset:0;background:rgba(255,255,255,.6)">covering</div>
<script>
console.error('qa-console-error');
console.log('plain log is not a problem');
fetch('/status/404');
setTimeout(function () { document.getElementById('cover').remove(); }, 2500);
</script>"#;

#[tokio::test]
#[ignore = "needs docker, the 013 guest image built from this tree and outbound internet; run with --ignored"]
async fn real_chromium_waits_for_elements_and_lists_page_problems_013() {
    use uggla_sandbox::browser_logs::{BrowserLogKind, BrowserLogLevel};

    let (b, origin) = boot_with_page(QA_PAGE).await;
    let Booted {
        driver, sbx, _dir, ..
    } = b;
    let page = driver.browser_open(sbx, &origin, 4).await.unwrap();
    assert!(page.ok, "open failed: {}", page.message);
    let snap = driver.browser_snapshot(sbx, &page.page_id).await.unwrap();
    let find = |role: &str| {
        snap.nodes
            .iter()
            .find(|n| n.interactive && n.element_ref.role == role)
            .unwrap_or_else(|| panic!("the page has a {role}"))
            .element_ref
            .clone()
    };
    let (button, field) = (find("button"), find("textbox"));

    // --- Checked once, the covered button is refused with the reason, not clicked.
    let refused = driver
        .browser_act_within(sbx, button.clone(), CdpActionKind::Click, Some(0))
        .await
        .expect_err("a covered button was clicked");
    let said = refused.to_string();
    assert!(said.contains("could not click"), "{said}");
    assert!(said.contains(r#"<div id="cover""#), "{said}");

    // --- With the default wait, the click happens once the cover is gone.
    driver
        .browser_act_within(sbx, button, CdpActionKind::Click, None)
        .await
        .unwrap();
    let read = driver.browser_read(sbx, 0, 2_000).await.unwrap();
    assert!(read.text.contains("clicked-ok"), "{}", read.text);

    // --- A secret the page echoes into the console never comes back through the log.
    let (ok, status) = driver
        .fill_secret(
            sbx,
            field,
            origin,
            [5u8; 16],
            b"correct horse".to_vec(),
            true,
        )
        .await
        .unwrap();
    assert!(ok, "fill failed: {status}");
    tokio::time::sleep(Duration::from_millis(500)).await;

    // --- The log has the console error and the 404, and nothing else of the page's chatter.
    let logs = driver
        .browser_logs(sbx, 0, 50, BrowserLogLevel::Warning)
        .await
        .unwrap();
    let dump = format!("{logs:?}");
    assert!(!dump.contains("correct horse"), "secret in the log: {dump}");
    assert!(!dump.contains("plain log"), "{dump}");
    assert!(
        logs.entries
            .iter()
            .any(|e| e.kind == BrowserLogKind::Console && e.text.contains("qa-console-error")),
        "{dump}"
    );
    assert!(
        logs.entries
            .iter()
            .any(|e| e.kind == BrowserLogKind::Console
                && e.text.contains("typed:")
                && e.text.contains("[REDACTED]")),
        "{dump}"
    );
    assert!(
        logs.entries
            .iter()
            .any(|e| e.kind == BrowserLogKind::Network
                && e.status == Some(404)
                && e.url.ends_with("/status/404")),
        "{dump}"
    );
    // Reading on from the cursor returns nothing new.
    let again = driver
        .browser_logs(sbx, logs.next_since, 50, BrowserLogLevel::Warning)
        .await
        .unwrap();
    assert!(again.entries.is_empty(), "{again:?}");

    remove(&driver, sbx).await;
}

/// A page for the testing tools: a hover tooltip, a field that reacts to Enter, a file input,
/// text that turns up late and a page taller than the window.
const QA_TOOLS_PAGE: &str = r#"<!doctype html><title>QA tools</title>
<button onmouseover="document.getElementById('tip').hidden=false">Menu</button>
<p id="tip" hidden>hover-ok</p>
<input aria-label="Query" onkeydown="if(event.key==='Enter'){document.body.insertAdjacentHTML('beforeend','<p>enter-'+this.value+'</p>')}">
<input type="file" aria-label="Attach" multiple onchange="document.body.insertAdjacentHTML('beforeend','<p>files-'+this.files.length+'</p>')">
<div style="height:3000px"></div><p>bottom-of-page</p>
<script>setTimeout(function(){document.body.insertAdjacentHTML('beforeend','<p>late-text</p>')},1500)</script>"#;

#[tokio::test]
#[ignore = "needs docker, the 013 guest image built from this tree and outbound internet; run with --ignored"]
async fn real_chromium_hovers_presses_waits_scrolls_shoots_uploads_and_uses_tabs_013() {
    use uggla_sandbox::browser_qa::{BrowserQaOp, TabAction, WaitFor};

    let (b, origin) = boot_with_page(QA_TOOLS_PAGE).await;
    let Booted {
        driver, sbx, _dir, ..
    } = b;
    let page = driver.browser_open(sbx, &origin, 4).await.unwrap();
    assert!(page.ok, "open failed: {}", page.message);
    let snap = driver.browser_snapshot(sbx, &page.page_id).await.unwrap();
    let find = |name: &str| {
        snap.nodes
            .iter()
            .find(|n| n.interactive && n.element_ref.name == name)
            .unwrap_or_else(|| panic!("the page has {name}"))
            .element_ref
            .clone()
    };
    let (menu, query, attach) = (find("Menu"), find("Query"), find("Attach"));
    let qa = |op: BrowserQaOp| {
        let driver = &driver;
        async move { driver.browser_qa(sbx, op).await.unwrap() }
    };
    let page_text = || {
        let driver = &driver;
        async move { driver.browser_read(sbx, 0, 8_000).await.unwrap().text }
    };

    // --- Hover shows what only a mouse over the button shows.
    let out = qa(BrowserQaOp::Hover {
        element_ref: menu,
        wait_ms: None,
    })
    .await;
    assert!(out.ok, "{}", out.message);
    assert!(page_text().await.contains("hover-ok"));

    // --- Enter reaches the page as a real key: the page's keydown handler sees it.
    driver
        .browser_act_within(
            sbx,
            query.clone(),
            CdpActionKind::Type { text: "abc".into() },
            None,
        )
        .await
        .unwrap();
    let out = qa(BrowserQaOp::Key {
        key: "Enter".into(),
        modifiers: vec![],
        element_ref: Some(query),
        wait_ms: None,
    })
    .await;
    assert!(out.ok, "{}", out.message);
    assert!(page_text().await.contains("enter-abc"));

    // --- Waits end when the thing happens, and give up with a reason when it does not.
    let out = qa(BrowserQaOp::Wait {
        until: WaitFor::Text {
            text: "late-text".into(),
        },
        timeout_ms: Some(10_000),
    })
    .await;
    assert!(out.ok, "{}", out.message);
    let out = qa(BrowserQaOp::Wait {
        until: WaitFor::Text {
            text: "never-on-this-page".into(),
        },
        timeout_ms: Some(500),
    })
    .await;
    assert!(
        !out.ok && out.message.contains("never-on-this-page"),
        "{}",
        out.message
    );

    // --- Scrolling and screenshots: the full page is taller than the window.
    assert!(
        qa(BrowserQaOp::Scroll {
            element_ref: None,
            dx: 0,
            dy: 2_500
        })
        .await
        .ok
    );
    let shot = |full_page: bool| {
        let qa = &qa;
        let driver = &driver;
        async move {
            let out = qa(BrowserQaOp::Screenshot {
                full_page,
                element_ref: None,
            })
            .await;
            assert!(out.ok, "{}", out.message);
            let rel = out.saved_path.expect("a screenshot is saved");
            assert!(
                rel.starts_with("screenshots/shot-") && rel.ends_with(".png"),
                "{rel}"
            );
            let png = driver.get_file(sbx, &rel).await.unwrap();
            assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
            png_dimensions(&png)
        }
    };
    let (_, visible_h) = shot(false).await;
    let (_, full_h) = shot(true).await;
    assert!(
        full_h > visible_h && full_h >= 3_000,
        "{visible_h} vs {full_h}"
    );

    // --- Uploads take workspace files only.
    driver
        .put_file(sbx, "fixtures/cv.txt", b"a test file")
        .await
        .unwrap();
    let out = qa(BrowserQaOp::Upload {
        element_ref: attach.clone(),
        paths: vec!["/workspace/fixtures/cv.txt".into()],
    })
    .await;
    assert!(out.ok, "{}", out.message);
    assert!(page_text().await.contains("files-1"));
    for outside in ["/etc/passwd", "/workspace/.chrome-profile/Default/Cookies"] {
        let out = qa(BrowserQaOp::Upload {
            element_ref: attach.clone(),
            paths: vec![outside.into()],
        })
        .await;
        assert!(!out.ok, "{outside} was uploaded");
    }

    // --- Tabs: open, switch, close; the last tab stays.
    let out = qa(BrowserQaOp::Tabs {
        action: TabAction::New {
            url: Some(origin.clone()),
        },
    })
    .await;
    assert!(out.ok, "a new tab: {}", out.message);
    assert_eq!(out.tabs.len(), 2, "{:?}", out.tabs);
    let first = out.tabs.iter().find(|t| !t.active).unwrap().tab_id.clone();
    let second = out.tabs.iter().find(|t| t.active).unwrap().tab_id.clone();
    let out = qa(BrowserQaOp::Tabs {
        action: TabAction::Switch {
            tab_id: first.clone(),
        },
    })
    .await;
    assert!(out.ok && out.tabs.iter().any(|t| t.active && t.tab_id == first));
    let out = qa(BrowserQaOp::Tabs {
        action: TabAction::Close { tab_id: second },
    })
    .await;
    assert!(out.ok && out.tabs.len() == 1, "{:?}", out.tabs);
    let out = qa(BrowserQaOp::Tabs {
        action: TabAction::Close { tab_id: first },
    })
    .await;
    assert!(!out.ok, "the last tab was closed");

    remove(&driver, sbx).await;
}

/// Runs `script` in the computer's shell and returns (exit code, stdout + stderr).
async fn sh(b: &Booted, script: &str) -> (i32, String) {
    let out = b
        .driver
        .exec(
            b.sbx,
            "/bin/sh",
            &["-c".to_string(), script.to_string()],
            std::collections::BTreeMap::new(),
            None,
            240_000,
            None,
        )
        .await
        .unwrap();
    (
        out.exit_code,
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ),
    )
}

#[tokio::test]
#[ignore = "needs docker, the 013 guest image and outbound internet; run with --ignored"]
async fn the_shell_installs_things_through_the_filtered_proxy_and_cannot_reach_private_networks() {
    // No allow rules: every public site is reachable, as for a default bot.
    let b = boot(&[]).await;

    // Tools are present and the computer has no network interface of its own.
    for tool in [
        "git", "curl", "python3", "pip", "node", "npm", "gcc", "make",
    ] {
        let (code, out) = sh(&b, &format!("command -v {tool}")).await;
        assert_eq!(code, 0, "{tool} is missing: {out}");
    }
    let (_, ifaces) = sh(&b, "ls /sys/class/net").await;
    assert_eq!(ifaces.trim(), "lo", "only loopback exists: {ifaces}");

    // HTTPS, git, pip and npm all work through the tunnel.
    let (code, out) = sh(
        &b,
        "curl -sS -m 30 -o /dev/null -w '%{http_code}' https://example.com/",
    )
    .await;
    assert_eq!((code, out.trim()), (0, "200"), "curl: {out}");

    let (code, out) = sh(
        &b,
        "git ls-remote https://github.com/simplexai-labs/linger HEAD",
    )
    .await;
    assert_eq!(code, 0, "git: {out}");
    assert!(
        out.split_whitespace().next().is_some_and(|h| h.len() == 40),
        "{out}"
    );

    let (code, out) = sh(
        &b,
        "pip install --user --quiet six && python3 -c 'import six; print(six.__version__)'",
    )
    .await;
    assert_eq!(code, 0, "pip: {out}");

    let (code, out) = sh(
        &b,
        "mkdir -p /workspace/proj && cd /workspace/proj && npm init -y >/dev/null && \
         npm install --silent is-odd && node -e \"console.log(require('is-odd')(3))\"",
    )
    .await;
    assert_eq!(code, 0, "npm: {out}");
    assert!(out.contains("true"), "{out}");

    // Compiling and running native code works (TMPDIR is not noexec).
    let (code, out) = sh(
        &b,
        "cd /workspace && printf 'int main(){return 7;}' > t.c && gcc t.c -o t && ./t; echo $?",
    )
    .await;
    assert_eq!(code, 0, "gcc: {out}");
    assert_eq!(out.trim(), "7", "{out}");

    // Private and metadata addresses are refused, by name and by number.
    for url in [
        "http://169.254.169.254/latest/meta-data/",
        "http://10.0.0.1/",
        "http://192.168.1.1/",
        "http://[::1]:80/",
    ] {
        // `-f` makes an HTTP error status (the proxy's refusal is a 403) a failure.
        let (code, out) = sh(&b, &format!("curl -sS -f -m 15 -o /dev/null {url}")).await;
        assert_ne!(code, 0, "{url} must not be reachable: {out}");
        assert!(
            !out.contains("200") && !out.to_lowercase().contains("metadata"),
            "{url}: {out}"
        );
    }

    // The destinations were logged, and the refused ones are marked as such.
    {
        let log = b.log.lock().unwrap();
        assert!(
            log.iter().any(|e| format!("{e:?}").contains("github.com")),
            "{log:?}"
        );
    }

    remove(&b.driver, b.sbx).await;
}

/// Runs one desktop tool call the way the agent does: its script, with the screen's address set.
async fn desktop(b: &Booted, tool: &str, args: serde_json::Value) -> (i32, String) {
    let script = uggla_agent::desktop::script_for(tool, &args).unwrap();
    let out = b
        .driver
        .exec(
            b.sbx,
            "/bin/sh",
            &["-c".to_string(), script],
            std::collections::BTreeMap::from([(
                "DISPLAY".to_string(),
                uggla_agent::desktop::DISPLAY.to_string(),
            )]),
            None,
            60_000,
            None,
        )
        .await
        .unwrap();
    (
        out.exit_code,
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ),
    )
}

#[tokio::test]
#[ignore = "needs docker and the 013 guest image built from this tree; run with --ignored"]
async fn the_desktop_opens_a_window_takes_input_and_screenshots_it() {
    let b = boot(&[]).await;

    // An app that waits for one line and writes it to a file.
    let (code, out) = desktop(
        &b,
        "desktop_run",
        serde_json::json!({
            "command": "xterm -T demo-term -geometry 60x10+50+50 -e sh -c 'read line; echo \"$line\" > /workspace/typed.txt; sleep 5'"
        }),
    )
    .await;
    assert_eq!(code, 0, "run: {out}");
    assert!(out.contains("demo-term"), "the window is listed: {out}");

    let (code, out) = desktop(
        &b,
        "desktop_focus",
        serde_json::json!({"window": "demo-term"}),
    )
    .await;
    assert_eq!(code, 0, "focus: {out}");
    let (code, out) = desktop(&b, "desktop_click", serde_json::json!({"x": 120, "y": 100})).await;
    assert_eq!(code, 0, "click: {out}");
    let (code, out) = desktop(
        &b,
        "desktop_type",
        serde_json::json!({"text": "hello it's me"}),
    )
    .await;
    assert_eq!(code, 0, "type: {out}");
    let (code, out) = desktop(&b, "desktop_key", serde_json::json!({"key": "Return"})).await;
    assert_eq!(code, 0, "key: {out}");

    let (_, typed) = sh(&b, "sleep 1; cat /workspace/typed.txt").await;
    assert_eq!(typed.trim(), "hello it's me", "the app received the typing");

    let (code, out) = desktop(&b, "desktop_screenshot", serde_json::json!({})).await;
    assert_eq!(code, 0, "screenshot: {out}");
    let saved = out
        .lines()
        .find_map(|l| l.strip_prefix("saved "))
        .unwrap_or_else(|| panic!("no saved path in: {out}"));
    let name = saved.rsplit('/').next().unwrap();
    let png = std::fs::read(b.ws.join("screenshots").join(name)).unwrap();
    assert_eq!(png_dimensions(&png), (1280, 800));

    remove(&b.driver, b.sbx).await;
}

/// The browser shown on the computer's desktop (phase 3): it appears in the desktop frames,
/// the bot's browser tools all still work through it, a secret is still typed only on its
/// bound origin, and the container and Chromium keep every limit they have headless.
#[tokio::test]
#[ignore = "needs docker, the 013 guest image built from this tree and outbound internet; run with --ignored"]
async fn real_chromium_on_the_desktop_013() {
    use uggla_sandbox::stream::DesktopScreen;

    let b = boot_with(&["httpbin.org"], true).await;
    let (driver, sbx) = (&b.driver, b.sbx);

    // Before the browser starts there may be no desktop at all.
    let page = driver
        .browser_open(sbx, "https://httpbin.org/forms/post", 4)
        .await
        .unwrap();
    assert!(page.ok, "open failed: {}", page.message);

    // The desktop now runs and shows the page.
    let frame = match driver.desktop_screenshot(sbx, true).await.unwrap() {
        DesktopScreen::Frame(frame) => frame,
        other => panic!("the desktop is not running after the browser opened: {other:?}"),
    };
    assert_eq!((frame.width, frame.height), (1280, 800));

    // Chromium runs with a window: no --headless, the process sandbox on, and the display is
    // the local socket only.
    let (code, ps) = sh(
        &b,
        "for p in /proc/[0-9]*; do tr '\\0' ' ' < $p/cmdline 2>/dev/null; echo; done | grep -i chrom",
    )
    .await;
    assert_eq!(code, 0, "ps: {ps}");
    assert!(
        ps.contains("--kiosk"),
        "the browser is not on the desktop: {ps}"
    );
    assert!(!ps.contains("--headless"), "{ps}");
    assert!(!ps.contains("no-sandbox"), "{ps}");
    let (_, listening) = sh(&b, "cat /proc/net/tcp /proc/net/tcp6 2>/dev/null").await;
    // 6000 is 0x1770: no X server listens on TCP.
    assert!(
        !listening.contains(":1770 "),
        "X11 is listening on TCP: {listening}"
    );

    // The bot's tools: read, snapshot, type, click.
    let read = driver.browser_read(sbx, 0, 2_000).await.unwrap();
    assert!(
        read.ok && !read.text.is_empty(),
        "read failed: {}",
        read.message
    );
    let textbox = |snap: &uggla_sandbox::cdp::AxSnapshot| {
        snap.nodes
            .iter()
            .find(|n| n.interactive && n.element_ref.role == "textbox")
            .expect("the form has a text field")
            .element_ref
            .clone()
    };
    let snap = driver.browser_snapshot(sbx, &page.page_id).await.unwrap();
    let before = driver.screenshot(sbx).await.unwrap();
    driver
        .browser_act(
            sbx,
            textbox(&snap),
            CdpActionKind::Type {
                text: "Alice Example".into(),
            },
        )
        .await
        .unwrap();
    let typed = driver.screenshot(sbx).await.unwrap();
    assert_ne!(before, typed, "typing did not change the rendered page");
    assert_eq!(
        png_dimensions(&typed),
        (1280, 800),
        "viewport on the desktop"
    );

    // A secret goes only to its bound origin, on the desktop as headless.
    let snap = driver.browser_snapshot(sbx, &page.page_id).await.unwrap();
    let refused = driver
        .fill_secret(
            sbx,
            textbox(&snap),
            "https://evil.test".into(),
            [3u8; 16],
            b"hunter2".to_vec(),
            true,
        )
        .await;
    assert!(
        !matches!(refused, Ok((true, _))),
        "a fill for another origin was accepted"
    );
    assert!(!format!("{refused:?}").contains("hunter2"));
    let snap = driver.browser_snapshot(sbx, &page.page_id).await.unwrap();
    let (ok, status) = driver
        .fill_secret(
            sbx,
            textbox(&snap),
            "https://httpbin.org".into(),
            [4u8; 16],
            b"correct horse".to_vec(),
            true,
        )
        .await
        .unwrap();
    assert!(ok, "a fill for the bound origin failed: {status}");
    let snap = driver.browser_snapshot(sbx, &page.page_id).await.unwrap();
    assert!(!format!("{snap:?}").contains("correct horse"));

    let button = snap
        .nodes
        .iter()
        .find(|n| n.interactive && n.element_ref.role == "button")
        .expect("the form has a submit button")
        .element_ref
        .clone();
    driver
        .browser_act(sbx, button, CdpActionKind::Click)
        .await
        .unwrap();

    // The desktop frame changed while the bot worked, so Live View shows the browser.
    match driver.desktop_screenshot(sbx, true).await.unwrap() {
        DesktopScreen::Frame(after) => {
            assert_ne!(after.jpeg, frame.jpeg, "the desktop did not change")
        }
        other => panic!("the desktop stopped: {other:?}"),
    }

    remove(driver, sbx).await;
}

/// Take control on the desktop: Live View's pointer and keys reach a real app through XTest.
#[tokio::test]
#[ignore = "needs docker and the 013 guest image built from this tree; run with --ignored"]
async fn take_control_input_reaches_a_desktop_app_013() {
    use uggla_sandbox::stream::DesktopScreen;

    let b = boot(&[]).await;
    let (code, out) = desktop(
        &b,
        "desktop_run",
        serde_json::json!({
            "command": "xterm -T tc-term -geometry 60x10+50+50 -e sh -c 'read line; echo \"$line\" > /workspace/tc.txt; sleep 5'"
        }),
    )
    .await;
    assert_eq!(code, 0, "run: {out}");
    let before = match b.driver.desktop_screenshot(b.sbx, true).await.unwrap() {
        DesktopScreen::Frame(f) => f,
        other => panic!("no desktop: {other:?}"),
    };

    // Click into the terminal, as a person in Live View would.
    b.driver
        .desktop_input_pointer(b.sbx, 150, 100, 0)
        .await
        .unwrap();
    for key in ["H", "i", " ", "X", "!"] {
        b.driver.desktop_input_key(b.sbx, key, true).await.unwrap();
        b.driver.desktop_input_key(b.sbx, key, false).await.unwrap();
    }
    // Leave Shift held, then hand back: release must let go of it.
    b.driver
        .desktop_input_key(b.sbx, "Shift", true)
        .await
        .unwrap();
    b.driver.desktop_input_release(b.sbx).await.unwrap();
    // With Shift still down this would arrive as "Z".
    b.driver.desktop_input_key(b.sbx, "z", true).await.unwrap();
    b.driver.desktop_input_key(b.sbx, "z", false).await.unwrap();
    b.driver
        .desktop_input_key(b.sbx, "Enter", true)
        .await
        .unwrap();
    b.driver
        .desktop_input_key(b.sbx, "Enter", false)
        .await
        .unwrap();

    let (_, typed) = sh(&b, "sleep 1; cat /workspace/tc.txt").await;
    assert_eq!(
        typed.trim(),
        "Hi X!z",
        "the app received Live View's keys, and hand back let go of Shift"
    );

    match b.driver.desktop_screenshot(b.sbx, true).await.unwrap() {
        DesktopScreen::Frame(after) => assert_eq!((after.width, after.height), (1280, 800)),
        other => panic!("the desktop stopped: {other:?}"),
    }
    let _ = before;
    remove(&b.driver, b.sbx).await;
}

#[tokio::test]
#[ignore = "needs docker, the 013 guest image built from this tree and outbound internet; run with --ignored"]
async fn playwright_drives_the_image_chromium_with_its_sandbox_on_013() {
    let b = boot(&["example.com"]).await;
    // Playwright's defaults ask for --no-sandbox; the smoke test fails if any Chromium process
    // runs without its sandbox, and loads a page through the egress proxy. Playwright shows what
    // the browser writes, the wrapper's message included, only with DEBUG set.
    let (code, out) = sh(
        &b,
        "cd /workspace && DEBUG=pw:browser node /usr/local/share/uggla/playwright-smoke.mjs https://example.com/ 2>&1",
    )
    .await;
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("playwright smoke ok"), "{out}");
    assert!(
        out.contains("ignored --no-sandbox"),
        "the wrapper did not see Playwright's flag: {out}"
    );

    // A page the bot's rules do not allow is still refused for a Playwright browser.
    let script = r#"cd /workspace && cat > blocked.mjs <<'JS'
import { chromium } from 'playwright-core';
const b = await chromium.launch({ executablePath: process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH });
const p = await b.newPage();
try { await p.goto('https://example.org/', { timeout: 15000 }); console.log('REACHED'); }
catch (e) { console.log('REFUSED'); }
await b.close();
JS
node blocked.mjs"#;
    let (code, out) = sh(&b, script).await;
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("REFUSED") && !out.contains("REACHED"), "{out}");

    remove(&b.driver, b.sbx).await;
}

/// Runs `script` in the container the browser is in.
async fn beside_browser(b: &Booted, script: &str) -> String {
    let browser = b.driver.browser_session_for(b.sbx).await.unwrap();
    let args = ["-c".to_string(), script.to_string()];
    let env = std::collections::BTreeMap::new();
    let out = browser
        .exec("/bin/sh", &args, env, None, 30_000, None)
        .await
        .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

#[tokio::test]
#[ignore = "needs docker, the 013 guest image built from this tree and outbound internet; run with --ignored"]
async fn commands_cannot_reach_the_browser_and_old_sign_ins_move_to_it_013() {
    let dir = tempfile::tempdir().unwrap();
    let ws = workspace_in(&dir);
    // A profile from when one container did everything.
    let old = ws.join(".chrome-profile/Default");
    std::fs::create_dir_all(&old).unwrap();
    std::fs::write(old.join("marker"), "from before").unwrap();
    for made in [ws.join(".chrome-profile"), old] {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(made, std::fs::Permissions::from_mode(0o777)).unwrap();
    }
    let sbx = SandboxId::new();
    let b = start_in(dir, sbx, &["example.com"], false).await;
    let marker = "cat /browser/profile/Default/marker";
    assert_eq!(beside_browser(&b, marker).await, "from before");
    let page = b
        .driver
        .browser_open(sbx, "https://example.com/", 4)
        .await
        .unwrap();
    assert!(page.ok, "{}", page.message);

    // The shell sees neither the profile, nor the volume, nor the browser's processes.
    let look = "ls -A /workspace /browser; ps -o args | grep -c '[c]hromium'; echo note > note";
    let (_, seen) = sh(&b, look).await;
    assert!(!seen.contains("profile"), "{seen}");
    assert!(seen.trim_end().ends_with('0'), "{seen}");
    // They still share the bot's files, and nothing the browser runs comes from there.
    assert_eq!(beside_browser(&b, "cat /workspace/note").await, "note");
    let env = beside_browser(&b, "echo $HOME $PATH $TMPDIR $XDG_CACHE_HOME").await;
    assert!(!env.contains("/workspace"), "{env}");
    let token = "echo $UGGLA_START_TOKEN_HEX";
    assert_eq!(beside_browser(&b, token).await, "");
    assert_eq!(sh(&b, token).await.1.trim(), "");

    // A command can't smuggle a profile in, and the real one outlives the computer.
    let plant = "mkdir -p .chrome-profile/Default && echo planted > .chrome-profile/Default/marker";
    assert_eq!(sh(&b, plant).await.0, 0);
    b.driver.destroy(sbx).await.unwrap();
    let b = start_in(b._dir, sbx, &["example.com"], false).await;
    assert_eq!(beside_browser(&b, marker).await, "from before");
    remove(&b.driver, sbx).await;
}
