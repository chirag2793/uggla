// The start-up helpers serve the local edition; a hosted-feature build only reports that.
#![cfg_attr(not(feature = "edition-local"), allow(dead_code))]

#[cfg(all(feature = "edition-hosted", feature = "edition-local"))]
compile_error!(
    "Features `edition-hosted` and `edition-local` are mutually exclusive; enable only one."
);

use std::ffi::OsString;
use std::io::IsTerminal as _;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

#[cfg(test)]
use axum::Router;
#[cfg(test)]
use uggla_agent::build_default_server_router;
use uggla_core::Edition;
use uggla_store::{Store, StoreError};

/// The database a development checkout has always used, kept when it already exists.
const LEGACY_DB: &str = "./uggla-local.db";
/// How long open connections (live views, chat sockets) get to finish after a stop signal.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(10);

const HELP: &str = "\
Runs Uggla on this computer: the API, the web app and your bots.

Usage: uggla-server [--help | --version]

Settings come from the environment (or /etc/uggla/uggla.env under systemd):
  UGGLA_BIND_ADDR        Listen address (default 127.0.0.1:8081)
  UGGLA_DB_PATH          Database file (default: your data folder, see below)
  UGGLA_DB_PASSPHRASE    Unlocks the database where there is no OS keychain (servers, SSH)
  UGGLA_WEB_DIR          Built web app to serve
  UGGLA_LLM_PROVIDER     anthropic, openai, gemini, deepseek, nvidia or openai-compat
                         (or choose it in the app under Settings > Models)
  UGGLA_ORG_RESIDENCY    eu (default) or other
  UGGLA_SANDBOX          docker or podman: give each bot its own computer
  UGGLA_UPDATE_CHECK     on: tell you when a newer release exists (default off)
  UGGLA_LOG_FORMAT       text or json (default: text on a terminal, json otherwise)
  RUST_LOG               Log level, e.g. info or debug (default info)
Any secret can instead be read from a file named by <NAME>_FILE.

Default data folder: $XDG_DATA_HOME/uggla, else ~/.local/share/uggla
(~/Library/Application Support/Uggla on macOS, %LOCALAPPDATA%\\Uggla on Windows).
An existing ./uggla-local.db in the working directory is kept and used.

Docs: docs/running-the-server.md";

fn version_line() -> String {
    let version = env!("CARGO_PKG_VERSION");
    match option_env!("UGGLA_BUILD_SHA").filter(|sha| !sha.is_empty()) {
        Some(sha) => format!("uggla-server {version} ({})", &sha[..sha.len().min(12)]),
        None => format!("uggla-server {version}"),
    }
}

/// `None` to start the server, or the exit code after answering `--help` / `--version`.
fn handle_args(args: impl IntoIterator<Item = String>) -> Option<i32> {
    let mut args = args.into_iter().skip(1);
    let first = args.next()?;
    match first.as_str() {
        "-h" | "--help" => println!("{}\n\n{HELP}", version_line()),
        "-V" | "--version" => println!("{}", version_line()),
        other => {
            eprintln!("uggla-server: unknown argument `{other}`. Try --help.");
            return Some(2);
        }
    }
    Some(0)
}

/// Where the database goes when `UGGLA_DB_PATH` is not set: the per-user data folder, unless
/// the working directory already has the database a checkout has always used.
fn default_db_path(var: impl Fn(&str) -> Option<OsString>, legacy_exists: bool) -> PathBuf {
    if legacy_exists {
        return PathBuf::from(LEGACY_DB);
    }
    let home = || var("HOME").filter(|h| !h.is_empty()).map(PathBuf::from);
    let dir = if cfg!(windows) {
        var("LOCALAPPDATA").map(|p| PathBuf::from(p).join("Uggla"))
    } else if cfg!(target_os = "macos") {
        home().map(|h| h.join("Library").join("Application Support").join("Uggla"))
    } else {
        // The XDG spec says a relative XDG_DATA_HOME is to be ignored.
        var("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| home().map(|h| h.join(".local").join("share")))
            .map(|p| p.join("uggla"))
    };
    dir.map_or_else(|| PathBuf::from(LEGACY_DB), |d| d.join("uggla.db"))
}

/// Creates the database's folder, private to this user when it is new.
fn ensure_data_dir(db_path: &Path) -> std::io::Result<()> {
    let Some(dir) = db_path.parent().filter(|d| !d.as_os_str().is_empty()) else {
        return Ok(());
    };
    if dir.exists() {
        return Ok(());
    }
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)?;
    // Windows has no mode bits: limit the new folder to this user, and what is created in it
    // inherits that. A folder that already existed is left as the person set it up.
    #[cfg(windows)]
    uggla_core::private_fs::restrict_to_owner(dir)?;
    Ok(())
}

/// Turns "wrong key" into what to do about it: on Linux it usually means there is no keychain.
fn explain_key_error(err: StoreError, db_path: &Path, passphrase_in_use: bool) -> String {
    let db = db_path.display();
    match err {
        StoreError::WrongKey if passphrase_in_use => format!(
            "could not open {db}: UGGLA_DB_PASSPHRASE is not the passphrase this database was \
             created with"
        ),
        StoreError::WrongKey => format!(
            "could not unlock {db}. Its key is kept in the OS keychain (on Linux the Secret \
             Service, e.g. GNOME Keyring or KWallet), which is not reachable from here or does \
             not hold the key. On a server, over SSH or in a container there is usually no \
             keychain: set UGGLA_DB_PASSPHRASE (or UGGLA_DB_PASSPHRASE_FILE) and start again. \
             A database created with the keychain must be opened from the same desktop session \
             and user."
        ),
        other => format!("could not open {db}: {other}"),
    }
}

fn init_logging() {
    use tracing_subscriber::EnvFilter;
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let json = match std::env::var("UGGLA_LOG_FORMAT").ok().as_deref() {
        Some("json") => true,
        Some("text") => false,
        // systemd and log collectors get JSON; a person at a terminal gets readable lines.
        _ => !std::io::stdout().is_terminal(),
    };
    let builder = tracing_subscriber::fmt().with_env_filter(filter);
    if json {
        builder.json().init();
    } else {
        builder.compact().init();
    }
}

/// Resolves on Ctrl-C, or on SIGTERM (what systemd and `docker stop` send).
async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut term) => {
                term.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        () = ctrl_c => {}
        () = terminate => {}
    }
}

#[cfg(test)]
#[derive(Clone)]
struct AppState {
    store: Arc<dyn Store>,
    edition: Edition,
}

#[cfg(test)]
fn build_router(state: AppState) -> Router {
    build_default_server_router(state.store, state.edition)
}

#[cfg(feature = "edition-local")]
async fn run() -> Result<(), Box<dyn std::error::Error>> {
    use secrecy::SecretString;
    use uggla_store_sqlite::keying::resolve_db_key;
    use uggla_store_sqlite::{SqliteKeySource, SqliteStore, SqliteStoreConfig};

    let db_path = match std::env::var_os("UGGLA_DB_PATH").filter(|p| !p.is_empty()) {
        Some(path) => PathBuf::from(path),
        None => {
            let path = default_db_path(|k| std::env::var_os(k), Path::new(LEGACY_DB).exists());
            if path == Path::new(LEGACY_DB) {
                tracing::info!("using ./uggla-local.db from the working directory");
            }
            path
        }
    };
    ensure_data_dir(&db_path).map_err(|e| {
        format!(
            "could not create the data folder for {}: {e}",
            db_path.display()
        )
    })?;
    let credentials_file = db_path.with_extension("credentials.json");
    let model_file = db_path.with_extension("model.json");
    let salt_path = db_path.with_extension("salt");
    let db_salt_path = salt_path.clone();
    let tombstone_file = db_path.with_extension("tombstones.json");
    let sandbox_dir = db_path.with_extension("sandboxes");
    let vault_salt_path = db_path.with_extension("vault.salt");
    let passphrase =
        uggla_agent::runtime::secret_env("UGGLA_DB_PASSPHRASE").map(SecretString::from);
    // Mirrors keying: a passphrase is used for a new database or one created with it.
    let passphrase_in_use = passphrase.is_some() && (!db_path.exists() || db_salt_path.exists());
    let passphrase_for_vault = passphrase.clone();
    let store = Arc::new(
        SqliteStore::open(SqliteStoreConfig {
            db_path: db_path.clone(),
            key_source: SqliteKeySource::KeychainOrPassphrase {
                service: "uggla".to_string(),
                account: "local-store".to_string(),
                passphrase,
                salt_path,
            },
            audit_kek: None,
            max_connections: 4,
        })
        .await
        .map_err(|e| explain_key_error(e, &db_path, passphrase_in_use))?,
    );
    store.migrate().await?;
    let _ = store.local_scope().await?;

    let addr: SocketAddr = uggla_agent::bind_addr(Edition::Local)
        .parse()
        .map_err(|e| format!("UGGLA_BIND_ADDR is not an address like 127.0.0.1:8081: {e}"))?;
    let vault_passphrase = passphrase_for_vault.filter(|_| db_salt_path.exists());
    let vault_uses_passphrase = vault_passphrase.is_some();
    // The vault key comes from wherever the database key does, so adding or removing
    // UGGLA_DB_PASSPHRASE later cannot silently change it.
    let vault_kek = resolve_db_key(
        &SqliteKeySource::KeychainOrPassphrase {
            service: "uggla".to_string(),
            account: "vault-kek".to_string(),
            passphrase: vault_passphrase,
            salt_path: vault_salt_path.clone(),
        },
        vault_salt_path.exists(),
    )
    .map_err(|e| explain_key_error(e, &db_path, vault_uses_passphrase))?;
    let mut keys = uggla_agent::runtime::local_keys(vault_kek)?;
    keys.tombstone_file = Some(tombstone_file);
    keys.sandbox_dir = Some(sandbox_dir);
    keys.credentials_file = Some(credentials_file);
    keys.model_file = Some(model_file);
    // Before any coding agent can start.
    uggla_agent::harness::confine::hide_database(&db_path);
    let uggla_agent::Served {
        router: app,
        computers,
        harnesses,
    } = uggla_agent::build_runtime(store, Edition::Local, keys).await?;
    let listener = tokio::net::TcpListener::bind(addr).await.map_err(|e| {
        if e.kind() == std::io::ErrorKind::AddrInUse {
            format!(
                "{addr} is already in use: is Uggla already running? Stop it, or set \
                 UGGLA_BIND_ADDR to another port"
            )
        } else {
            format!("could not listen on {addr}: {e}")
        }
    })?;
    tracing::info!(
        %addr,
        version = env!("CARGO_PKG_VERSION"),
        data = %db_path.display(),
        sandbox = uggla_sandbox::CORE_CRATE,
        "Uggla is running at http://{addr}"
    );

    if let Some(computers) = computers.clone() {
        tokio::spawn(async move { computers.tidy_up().await });
    }

    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    tokio::spawn(async move {
        shutdown_signal().await;
        let _ = stop_tx.send(true);
    });
    let mut graceful = stop_rx.clone();
    // The peer address is what failed sign-ins are counted against.
    let server = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        let _ = graceful.wait_for(|stop| *stop).await;
        tracing::info!("stopping: finishing open requests");
    });
    let mut deadline = stop_rx;
    // Chat and live-view sockets stay open indefinitely, so the drain is bounded. Runs cut
    // off here are picked up from their last checkpoint on the next start.
    tokio::select! {
        served = std::future::IntoFuture::into_future(server) => served?,
        () = async move {
            let _ = deadline.wait_for(|stop| *stop).await;
            tokio::time::sleep(SHUTDOWN_GRACE).await;
        } => tracing::warn!("connections still open after {SHUTDOWN_GRACE:?}; stopping anyway"),
    }
    // A coding agent left behind would go on working, and be paid for, with nobody to stop it.
    if tokio::time::timeout(SHUTDOWN_GRACE, harnesses.stop())
        .await
        .is_err()
    {
        tracing::warn!("some coding agents did not stop in time");
    }
    if let Some(computers) = computers
        && tokio::time::timeout(SHUTDOWN_GRACE, computers.stop_all())
            .await
            .is_err()
    {
        tracing::warn!("some bot computers did not stop in time; the next start removes them");
    }
    tracing::info!("stopped");
    Ok(())
}

#[tokio::main]
async fn main() {
    // nosemgrep: rust.lang.security.args.args -- only --help and --version; argv[0] is unused.
    if let Some(code) = handle_args(std::env::args()) {
        std::process::exit(code);
    }
    init_logging();

    #[cfg(feature = "edition-local")]
    if let Err(err) = run().await {
        tracing::error!(%err, "uggla-server could not start");
        eprintln!("uggla-server: {err}");
        std::process::exit(1);
    }
    #[cfg(not(feature = "edition-local"))]
    {
        let _ = Edition::Local;
        eprintln!("server-local requires --features edition-local");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::future::Future;
    use core::pin::Pin;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use uggla_core::{OrgId, OrgResidency};
    use uggla_store::{OrgScope, OrganizationRecord, StoreError};

    struct MockStore {
        healthy: bool,
    }

    impl Store for MockStore {
        fn scope<'life0, 'async_trait>(
            &'life0 self,
            _org: OrgId,
        ) -> Pin<
            Box<dyn Future<Output = Result<Box<dyn OrgScope>, StoreError>> + Send + 'async_trait>,
        >
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async { Err(StoreError::Backend("mock".into())) })
        }

        fn migrate<'life0, 'async_trait>(
            &'life0 self,
        ) -> Pin<Box<dyn Future<Output = Result<(), StoreError>> + Send + 'async_trait>>
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async { Ok(()) })
        }

        fn health<'life0, 'async_trait>(
            &'life0 self,
        ) -> Pin<Box<dyn Future<Output = Result<(), StoreError>> + Send + 'async_trait>>
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            let healthy = self.healthy;
            Box::pin(async move {
                if healthy {
                    Ok(())
                } else {
                    Err(StoreError::Backend("sqlite locked".into()))
                }
            })
        }

        fn ensure_org<'life0, 'async_trait>(
            &'life0 self,
            _org: OrgId,
            _residency: OrgResidency,
        ) -> Pin<
            Box<dyn Future<Output = Result<OrganizationRecord, StoreError>> + Send + 'async_trait>,
        >
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async { Err(StoreError::Backend("mock".into())) })
        }

        fn list_org_ids<'life0, 'async_trait>(
            &'life0 self,
        ) -> Pin<Box<dyn Future<Output = Result<Vec<OrgId>, StoreError>> + Send + 'async_trait>>
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async { Ok(Vec::new()) })
        }
    }

    #[tokio::test]
    async fn healthz_router_reports_200_and_503() {
        for (healthy, expected_status, expected_word) in [
            (true, "200 OK", "\"ok\""),
            (false, "503 Service Unavailable", "\"unhealthy\""),
        ] {
            let app = build_router(AppState {
                store: Arc::new(MockStore { healthy }),
                edition: Edition::Local,
            });
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let srv = tokio::spawn(async move {
                let _ = axum::serve(listener, app).await;
            });
            let mut client = tokio::net::TcpStream::connect(addr).await.unwrap();
            client
                .write_all(b"GET /healthz HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
                .await
                .unwrap();
            let mut resp = String::new();
            client.read_to_string(&mut resp).await.unwrap();
            assert!(resp.contains(expected_status), "got {resp}");
            assert!(resp.contains(expected_word), "got {resp}");
            assert!(
                resp.contains(&format!("\"version\":\"{}\"", env!("CARGO_PKG_VERSION"))),
                "got {resp}"
            );
            srv.abort();
        }
    }

    fn args(list: &[&str]) -> Vec<String> {
        std::iter::once("uggla-server")
            .chain(list.iter().copied())
            .map(String::from)
            .collect()
    }

    #[test]
    fn help_and_version_answer_without_starting_and_unknown_flags_fail() {
        assert_eq!(handle_args(args(&[])), None);
        assert_eq!(handle_args(args(&["--version"])), Some(0));
        assert_eq!(handle_args(args(&["-h"])), Some(0));
        assert_eq!(handle_args(args(&["--frobnicate"])), Some(2));
        assert!(version_line().starts_with(&format!("uggla-server {}", env!("CARGO_PKG_VERSION"))));
    }

    fn vars(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<OsString> {
        let owned: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        move |key| {
            owned
                .iter()
                .find(|(k, _)| k == key)
                .map(|(_, v)| OsString::from(v))
        }
    }

    #[test]
    fn an_existing_checkout_database_is_kept() {
        let path = default_db_path(
            vars(&[("HOME", "/home/a"), ("LOCALAPPDATA", "C:\\x")]),
            true,
        );
        assert_eq!(path, PathBuf::from(LEGACY_DB));
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn linux_uses_the_xdg_data_folder() {
        let xdg = default_db_path(
            vars(&[("XDG_DATA_HOME", "/data"), ("HOME", "/home/a")]),
            false,
        );
        assert_eq!(xdg, PathBuf::from("/data/uggla/uggla.db"));
        // A relative XDG_DATA_HOME is ignored, as the spec says.
        let rel = default_db_path(
            vars(&[("XDG_DATA_HOME", "rel"), ("HOME", "/home/a")]),
            false,
        );
        assert_eq!(rel, PathBuf::from("/home/a/.local/share/uggla/uggla.db"));
        assert_eq!(default_db_path(vars(&[]), false), PathBuf::from(LEGACY_DB));
    }

    #[cfg(windows)]
    #[test]
    fn windows_uses_local_app_data() {
        let path = default_db_path(
            vars(&[("LOCALAPPDATA", "C:\\Users\\a\\AppData\\Local")]),
            false,
        );
        assert_eq!(
            path,
            PathBuf::from("C:\\Users\\a\\AppData\\Local\\Uggla\\uggla.db")
        );
    }

    #[test]
    fn a_new_data_folder_is_created() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("a").join("b").join("uggla.db");
        ensure_data_dir(&db).unwrap();
        assert!(db.parent().unwrap().is_dir());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(db.parent().unwrap())
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o700);
        }
    }

    #[test]
    fn a_wrong_key_explains_the_missing_keychain_or_the_passphrase() {
        let db = Path::new("/var/lib/uggla/uggla.db");
        let keychain = explain_key_error(StoreError::WrongKey, db, false);
        assert!(keychain.contains("UGGLA_DB_PASSPHRASE"), "{keychain}");
        assert!(keychain.contains("keychain"), "{keychain}");
        let wrong_one = explain_key_error(StoreError::WrongKey, db, true);
        assert!(wrong_one.contains("not the passphrase"), "{wrong_one}");
        let other = explain_key_error(StoreError::NotFound, db, false);
        assert!(other.contains("record not found"), "{other}");
    }
}
