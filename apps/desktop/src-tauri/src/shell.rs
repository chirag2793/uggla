//! The desktop window: Tauri around the local server. Compiled only with `tauri-native`.
//!
//! Start-up, in order: check that WebView2 is present, make sure only one copy runs, start the
//! server on a free loopback port with a fresh token, wait until it answers, then open a window
//! on it that signs itself in. Closing the window hides it to the tray; "Quit" in the tray stops
//! the server and exits.

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager as _, RunEvent, WebviewUrl, WebviewWindowBuilder, WindowEvent};
use tauri_plugin_dialog::{DialogExt as _, MessageDialogKind};

use crate::self_update;
use crate::server_proc::{self, DockerState, ServerLaunch};
use crate::tray::{TrayController, TrayStatus};

const WINDOW: &str = "main";
const WEBVIEW2_URL: &str = "https://developer.microsoft.com/microsoft-edge/webview2/";

/// The running server, so it can be stopped on exit.
struct ServerChild(Mutex<Option<std::process::Child>>);

impl ServerChild {
    fn stop(&self) {
        if let Ok(mut guard) = self.0.lock()
            && let Some(mut child) = guard.take()
        {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// `%LOCALAPPDATA%\Uggla` (Windows), the same folder the server keeps its data in.
fn data_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("LOCALAPPDATA") {
        return Some(PathBuf::from(dir).join("Uggla"));
    }
    // No shared temp folder fallback: a predictable name there could be taken over by another user.
    std::env::var_os("HOME").map(|home| {
        PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("uggla")
    })
}

fn show_main(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(WINDOW) {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

/// A plain message the person can act on, then the app ends.
fn fail(app: &AppHandle, message: &str) -> ! {
    app.dialog()
        .message(message)
        .title("Uggla")
        .kind(MessageDialogKind::Error)
        .blocking_show();
    std::process::exit(1);
}

/// Label of the loading window shown while the server starts.
const SPLASH: &str = "splash";

/// Shows the logo and a moving bar right away, so the person sees Uggla is starting.
fn open_splash(app: &AppHandle) {
    let built = WebviewWindowBuilder::new(app, SPLASH, WebviewUrl::App("index.html".into()))
        .title("Uggla")
        .inner_size(1100.0, 760.0)
        .min_inner_size(640.0, 480.0)
        .build();
    match built {
        Ok(_) => update_log("loading window shown"),
        Err(e) => update_log(&format!("loading window could not open: {e}")),
    }
}

/// Opens the window on the running server.
fn open_window(app: &AppHandle, origin: &str, token: &str) -> tauri::Result<()> {
    let url = origin
        .parse()
        .map_err(|_| tauri::Error::InvalidWebviewUrl("the server address is not a URL"))?;
    let window = WebviewWindowBuilder::new(app, WINDOW, WebviewUrl::External(url))
        .title("Uggla")
        .inner_size(1100.0, 760.0)
        .min_inner_size(640.0, 480.0)
        .initialization_script(server_proc::sign_in_script(origin, token))
        .build()?;
    if let Some(splash) = app.get_webview_window(SPLASH) {
        let _ = splash.destroy();
    }
    let hide = window.clone();
    window.on_window_event(move |event| {
        // Closing the window keeps Uggla (and its bots) running in the tray.
        if let WindowEvent::CloseRequested { api, .. } = event {
            api.prevent_close();
            let _ = hide.hide();
        }
    });
    Ok(())
}

const DOCKER_DOWNLOAD: &str = "https://www.docker.com/products/docker-desktop/";

/// Bot computers need Docker Desktop. When it is missing, say so once and, only if the person
/// agrees, open Docker's own download page. Uggla never installs Docker by itself: Docker
/// Desktop needs administrator rights, a licence acceptance and sometimes a restart.
fn offer_docker(app: &AppHandle, dir: &std::path::Path) {
    if server_proc::docker_state() != DockerState::Missing {
        return;
    }
    let marker = dir.join("docker-offer-shown");
    if marker.exists() {
        return;
    }
    let _ = std::fs::create_dir_all(dir);
    let _ = std::fs::write(&marker, b"1");
    let yes = app
        .dialog()
        .message(
            "Docker Desktop was not found. Uggla uses it to give each bot its own safe \
             computer; without it, bots cannot run commands or open a browser.\n\n\
             Open the Docker Desktop download page now? Installing it needs administrator \
             rights, and Docker may ask you to restart Windows. Uggla works without it, and \
             you can install Docker later and restart Uggla.",
        )
        .title("Uggla")
        .kind(MessageDialogKind::Info)
        .buttons(tauri_plugin_dialog::MessageDialogButtons::OkCancelCustom(
            "Open download page".into(),
            "Not now".into(),
        ))
        .blocking_show();
    if yes {
        let _ = std::process::Command::new("cmd")
            .args(["/C", "start", "", DOCKER_DOWNLOAD])
            .spawn();
    }
}

/// Starts the server, waits for it, and opens the window. Runs off the main thread.
fn start_server_and_window(app: AppHandle, tray: TrayIconHandle) {
    let splash_app = app.clone();
    let _ = app.run_on_main_thread(move || open_splash(&splash_app));
    // nosemgrep: rust.lang.security.current-exe.current-exe -- only finds the install folder's sibling files; no trust decision rests on it.
    let own_exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(e) => fail(&app, &format!("Uggla could not find itself: {e}")),
    };
    let Some(exe) = server_proc::find_server_exe(&own_exe) else {
        fail(
            &app,
            "The Uggla server program (server-local) is missing from the install folder. \
             Reinstall Uggla.",
        );
    };
    let web_dir = server_proc::find_web_dir(
        &own_exe,
        std::env::var_os("UGGLA_WEB_DIR").map(PathBuf::from),
    );
    let Some(web_dir) = web_dir else {
        fail(
            &app,
            "The Uggla web app files are missing from the install folder. Reinstall Uggla.",
        );
    };
    let port = match server_proc::free_loopback_port() {
        Ok(p) => p,
        Err(e) => fail(&app, &format!("Uggla could not open a local port: {e}")),
    };
    let addr: std::net::SocketAddr = ([127, 0, 0, 1], port).into();
    let token = server_proc::new_launch_token();
    let Some(dir) = data_dir() else {
        fail(&app, "Uggla could not find a folder to keep its data in.");
    };
    let log_file = dir.join("logs").join("desktop-server.log");
    let pid_file = dir.join("desktop-server.pid");
    server_proc::stop_leftover_server(&pid_file);

    offer_docker(&app, &dir);
    let launch = ServerLaunch {
        exe,
        web_dir,
        addr,
        token: token.clone(),
        log_file: Some(log_file.clone()),
        sandbox: (server_proc::docker_state() == DockerState::Running).then_some("docker"),
    };
    let child = match server_proc::spawn_server(&launch) {
        Ok(c) => c,
        Err(e) => fail(&app, &format!("Uggla could not start its server: {e}")),
    };
    server_proc::remember_server(&pid_file, child.id());
    let state = app.state::<ServerChild>();
    if let Ok(mut slot) = state.0.lock() {
        *slot = Some(child);
    }

    let alive = || {
        app.state::<ServerChild>()
            .0
            .lock()
            .ok()
            .and_then(|mut g| g.as_mut().map(|c| c.try_wait().ok().flatten().is_none()))
            .unwrap_or(false)
    };
    if let Err(e) = server_proc::wait_until_healthy(addr, Duration::from_secs(60), alive) {
        let tail = server_proc::log_tail(&log_file, 8);
        fail(
            &app,
            &format!(
                "{e}.\n\nThe server's log is {}.\n\n{tail}",
                log_file.display()
            ),
        );
    }

    let origin = format!("http://{addr}");
    let app2 = app.clone();
    let result = app.run_on_main_thread(move || {
        if let Err(e) = open_window(&app2, &origin, &token) {
            fail(&app2, &format!("Uggla could not open its window: {e}"));
        }
        let mut status = TrayController::default();
        status.set_status(TrayStatus::Running);
        let _ = tray.set_tooltip(Some(status.tooltip()));
    });
    start_updater(app.clone());
    if let Err(e) = result {
        fail(&app, &format!("Uggla could not open its window: {e}"));
    }
}

/// Appends a line to `logs/desktop-update.log` (private to the person).
fn update_log(message: &str) {
    let Some(dir) = data_dir().map(|d| d.join("logs")) else {
        return;
    };
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("desktop-update.log");
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        use std::io::Write as _;
        let _ = writeln!(file, "{} {message}", chrono::Utc::now().to_rfc3339());
        let _ = uggla_core::private_fs::restrict_to_owner(&path);
    }
}

/// Updating is mandatory: the app looks for a signed newer release at start and every few
/// hours, downloads it, checks it, tells the person, runs the installer and ends itself so the
/// installer can replace the program files. Their data is kept.
fn start_updater(app: AppHandle) {
    std::thread::spawn(move || {
        let Some(engine) = self_update::engine(env!("CARGO_PKG_VERSION")) else {
            update_log("updates are off: this build has no update key");
            return;
        };
        let Some(dir) = data_dir().map(|d| d.join("updates")) else {
            return;
        };
        // nosemgrep: rust.lang.security.current-exe.current-exe -- only tells the per-user install from the per-machine one; the installer that runs is checked by signature and SHA-256.
        let exe = std::env::current_exe().unwrap_or_default();
        let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
        let flavor = self_update::Flavor::of(&exe, local.as_deref());
        loop {
            match self_update::check_and_stage(
                &engine,
                &self_update::CurlFetcher,
                &self_update::feed_url(),
                flavor,
                &dir,
            ) {
                Ok(None) => update_log("up to date"),
                Ok(Some(staged)) => {
                    update_log(&format!("update {} downloaded and checked", staged.version));
                    app.dialog()
                        .message(format!(
                            "Uggla {} is ready. Uggla will update and restart now. Your bots \
                             and chats are kept.",
                            staged.version
                        ))
                        .title("Uggla update")
                        .kind(MessageDialogKind::Info)
                        .blocking_show();
                    app.state::<ServerChild>().stop();
                    // nosemgrep: rust.lang.security.current-exe.current-exe -- only names the program to start again after the update; the update itself was verified before this point.
                    let own_exe = std::env::current_exe().unwrap_or_default();
                    match self_update::launch_installer(&staged, flavor, &own_exe) {
                        Ok(()) => {
                            update_log("installer started; closing");
                            app.exit(0);
                            return;
                        }
                        Err(e) => update_log(&format!("could not start the installer: {e}")),
                    }
                }
                Err(e) => update_log(&format!("update check failed: {e}")),
            }
            std::thread::sleep(std::time::Duration::from_secs(6 * 60 * 60));
        }
    });
}

type TrayIconHandle = tauri::tray::TrayIcon;

fn build_tray(app: &AppHandle) -> tauri::Result<TrayIconHandle> {
    let open = MenuItem::with_id(app, "open", "Open Uggla", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Quit Uggla", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open, &quit])?;
    let mut idle = TrayController::default();
    idle.set_status(TrayStatus::Idle);
    let mut builder = TrayIconBuilder::new()
        .tooltip("Uggla: starting")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "open" => show_main(app),
            "quit" => {
                app.state::<ServerChild>().stop();
                app.exit(0);
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    builder.build(app)
}

/// Runs the desktop app until the person quits it.
pub fn run() {
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            // A second launch brings the first window forward instead of starting another server.
            show_main(app);
        }))
        .plugin(tauri_plugin_dialog::init())
        .manage(ServerChild(Mutex::new(None)))
        .setup(|app| {
            let handle = app.handle().clone();
            // A test build can pretend WebView2 is missing, to see the message without removing it.
            #[cfg(feature = "test-hooks")]
            let pretend_missing = std::env::var_os("UGGLA_TEST_NO_WEBVIEW2").is_some();
            #[cfg(not(feature = "test-hooks"))]
            let pretend_missing = false;
            if pretend_missing || tauri::webview_version().is_err() {
                fail(
                    &handle,
                    &format!(
                        "Uggla needs the Microsoft Edge WebView2 Runtime, which is not \
                         installed on this computer.\n\nInstall it from\n{WEBVIEW2_URL}\nand \
                         start Uggla again."
                    ),
                );
            }
            let tray = build_tray(&handle)?;
            std::thread::spawn(move || start_server_and_window(handle, tray));
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("build the Uggla desktop app");

    app.run(|app, event| match event {
        // Hiding the window must not end the app: it lives on in the tray.
        RunEvent::ExitRequested { api, code, .. } if code.is_none() => api.prevent_exit(),
        RunEvent::Exit => {
            app.state::<ServerChild>().stop();
            if let Some(dir) = data_dir() {
                let _ = std::fs::remove_file(dir.join("desktop-server.pid"));
            }
        }
        _ => {}
    });
}
