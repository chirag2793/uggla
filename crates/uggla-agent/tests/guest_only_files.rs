//! Bot computers whose files are not on the server's disk, as with a microVM: the Files page,
//! uploads, downloads and "clear saved logins" then go through the guest. The guest here is the
//! real daemon, in this process, on a folder the server is never told about.
#![cfg(unix)]

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use base64::Engine as _;
use chrono::Utc;
use tokio::net::{TcpListener, UnixStream};
use tokio::sync::Mutex;
use uggla_agent::sandbox::{SandboxManager, SandboxTools};
use uggla_agent::{
    ApiState, AuthPrincipal, GovernanceHandles, StaticTokenVerifier, ToolExecutor as _, WsHub,
    build_governed_api_router,
};
use uggla_core::{Edition, OrgResidency, SandboxId, SubjectId};
use uggla_guest::{GuestConfig, serve_channel};
use uggla_llm::{FakeProvider, PriceTable, ProviderKind};
use uggla_sandbox::computer::ComputerDriver;
use uggla_sandbox::driver::{DriverError, IsolationKind, SandboxDriver, SandboxSpec};
use uggla_sandbox::egress::EgressPolicyConfig;
use uggla_sandbox::host_channel::{HostChannelListener, HostChannelSession};
use uggla_sandbox::protocol::{ExecResult, HealthResult};
use uggla_store::{BotRecord, BotState, Store as _};
use uggla_store_sqlite::{SqliteKeySource, SqliteStore, SqliteStoreConfig};
use uuid::Uuid;
use zeroize::Zeroizing;

/// A computer with its own disk (`root`), reached only over the channel.
struct OwnDisk {
    root: PathBuf,
    sockets: PathBuf,
    specs: Mutex<HashMap<SandboxId, SandboxSpec>>,
    live: Mutex<HashMap<SandboxId, Arc<Mutex<HostChannelSession>>>>,
    forgotten: Arc<Mutex<Vec<Uuid>>>,
}

impl OwnDisk {
    async fn session(&self, id: SandboxId) -> Result<Arc<Mutex<HostChannelSession>>, DriverError> {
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
        assert!(!spec.workspace_dir.exists(), "no host folder is made");
        self.specs.lock().await.insert(spec.sandbox_id, spec);
        Ok(())
    }
    async fn start(&self, id: SandboxId) -> Result<(), DriverError> {
        let spec = self.specs.lock().await[&id].clone();
        let socket = self
            .sockets
            .join(format!("{}.sock", Uuid::new_v4().simple()));
        let listener = HostChannelListener::bind(&socket, id, spec.start_token).await?;
        let workspace_root = self.root.join(spec.bot_id.to_string());
        std::fs::create_dir_all(&workspace_root).unwrap();
        tokio::spawn(async move {
            let stream = UnixStream::connect(&socket).await.unwrap();
            let guest = GuestConfig {
                sandbox_id: id,
                start_token: spec.start_token,
                channel_socket: socket,
                workspace_root,
            };
            let _ = serve_channel(stream, guest).await;
        });
        let session = listener.accept_authenticated().await?;
        self.live
            .lock()
            .await
            .insert(id, Arc::new(Mutex::new(session)));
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
        let session = self.session(id).await?;
        let mut guest = session.lock().await;
        guest.exec(cmd, args, env, cwd, timeout_ms, stdin).await
    }
    async fn put_file(&self, id: SandboxId, path: &str, data: &[u8]) -> Result<(), DriverError> {
        self.session(id)
            .await?
            .lock()
            .await
            .put_file(path, data)
            .await
    }
    async fn get_file(&self, id: SandboxId, path: &str) -> Result<Vec<u8>, DriverError> {
        self.session(id).await?.lock().await.get_file(path).await
    }
    async fn screenshot(&self, id: SandboxId) -> Result<Vec<u8>, DriverError> {
        self.session(id).await?.lock().await.screenshot().await
    }
    async fn health(&self, id: SandboxId) -> Result<HealthResult, DriverError> {
        self.session(id).await?.lock().await.health().await
    }
}

#[async_trait]
impl ComputerDriver for OwnDisk {
    async fn session_for(
        &self,
        id: SandboxId,
    ) -> Result<Arc<Mutex<HostChannelSession>>, DriverError> {
        self.session(id).await
    }
    async fn remove_stale(&self, id: SandboxId) {
        let _ = self.stop(id).await;
    }
    async fn set_egress_policy(&self, _id: SandboxId, _policy: EgressPolicyConfig) -> bool {
        true
    }
    fn bot_can_be_root(&self) -> bool {
        true
    }
    async fn forget_bot(&self, bot_id: Uuid) -> Result<(), DriverError> {
        self.forgotten.lock().await.push(bot_id);
        Ok(())
    }
}

#[tokio::test]
async fn files_are_reached_through_the_guest_when_it_has_its_own_disk() {
    let dir = tempfile::tempdir().unwrap();
    let at = |name: &str| {
        let path = dir.path().join(name);
        std::fs::create_dir_all(&path).unwrap();
        path
    };
    let store = Arc::new(
        SqliteStore::open(SqliteStoreConfig {
            db_path: dir.path().join("t.db"),
            key_source: SqliteKeySource::RawKey(Zeroizing::new([0x31u8; 32])),
            audit_kek: Some([0x71u8; 32]),
            max_connections: 4,
        })
        .await
        .unwrap(),
    );
    store.migrate().await.unwrap();
    let scope = store.local_scope().await.unwrap();
    let (subject, bot_id, now) = (SubjectId::new(), Uuid::new_v4(), Utc::now());
    scope
        .bots()
        .upsert(BotRecord {
            id: bot_id,
            org_id: scope.org_id(),
            name: "vm-bot".into(),
            owner_subject: subject,
            config: serde_json::json!({"model": "fake-eu"}),
            state: BotState::Active,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();

    let guest_disks = at("guest-disks");
    let forgotten = Arc::new(Mutex::new(Vec::new()));
    let driver = OwnDisk {
        root: guest_disks.clone(),
        sockets: at("s"),
        specs: Mutex::default(),
        live: Mutex::default(),
        forgotten: Arc::clone(&forgotten),
    };
    let host_side = dir.path().join("host-workspaces");
    let manager = SandboxManager::new_with_driver(driver, host_side.clone(), at("ch"), 4, 900);

    // The bot is told what it can do here.
    let tools = Arc::new(SandboxTools::new(Arc::clone(&manager), bot_id));
    let defs = tools.definitions();
    let shell = defs.iter().find(|t| t.name == "shell_exec").unwrap();
    assert!(
        shell.description.contains("sudo apk add"),
        "{}",
        shell.description
    );
    assert!(!shell.description.contains("cannot install system"));

    let mut verifier = StaticTokenVerifier::new();
    verifier.insert(
        "tok-vm",
        AuthPrincipal {
            org_id: scope.org_id(),
            subject_id: subject,
            residency: OrgResidency::Eu,
        },
    );
    let app = build_governed_api_router(
        ApiState {
            store: store.clone(),
            edition: Edition::Local,
            provider: Arc::new(FakeProvider::new(None)),
            tools,
            default_provider_kind: ProviderKind::Fake,
            price_table: PriceTable::embedded_v1(),
            auth: Arc::new(verifier),
            allowed_origins: vec!["http://127.0.0.1".into()],
            ws_hub: Arc::new(WsHub::new(64)),
            run_cancels: Arc::new(Mutex::new(HashMap::new())),
        },
        Arc::new(GovernanceHandles::new(true).with_sandboxes(Arc::clone(&manager))),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1/bots/{bot_id}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = uggla_llm::adapters::tls13_http_client().unwrap();
    let get = |path: &str| {
        client
            .get(format!("{base}{path}"))
            .bearer_auth("tok-vm")
            .send()
    };

    // An upload starts the sleeping computer and lands on its disk, not on the server's.
    let up = client
        .post(format!("{base}/files"))
        .bearer_auth("tok-vm")
        .json(&serde_json::json!({
            "filename": "plan.md",
            "content_base64": base64::engine::general_purpose::STANDARD.encode("# Plan"),
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(up.status(), 201);
    let up: serde_json::Value = up.json().await.unwrap();
    let guest = guest_disks.join(bot_id.to_string());
    assert_eq!(std::fs::read(guest.join("plan.md")).unwrap(), b"# Plan");
    assert!(!host_side.join(bot_id.to_string()).exists());
    let file = get(&format!("/files/{}", up["id"].as_str().unwrap()))
        .await
        .unwrap();
    assert_eq!(file.status(), 200);
    assert_eq!(file.bytes().await.unwrap().as_ref(), b"# Plan");

    // The Files page lists what a person would want to see.
    std::fs::create_dir_all(guest.join("out/node_modules")).unwrap();
    std::fs::create_dir_all(guest.join(".chrome-profile")).unwrap();
    std::fs::write(guest.join("out/my report.txt"), "done").unwrap();
    std::fs::write(guest.join("out/node_modules/x.js"), "x").unwrap();
    std::fs::write(guest.join(".chrome-profile/Cookies"), "login").unwrap();
    std::os::unix::fs::symlink("/etc/passwd", guest.join("passwd.txt")).unwrap();
    let list: serde_json::Value = get("/artifacts").await.unwrap().json().await.unwrap();
    let mut paths: Vec<&str> = list
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["path"].as_str().unwrap())
        .collect();
    paths.sort_unstable();
    assert_eq!(paths, ["out/my report.txt", "plan.md"]);

    let shown: serde_json::Value = get("/artifacts/preview?path=out%2Fmy%20report.txt")
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(shown["text"], "done");
    let down = get("/artifacts/file?path=plan.md").await.unwrap();
    assert_eq!(down.status(), 200);
    assert_eq!(down.headers()["x-content-type-options"], "nosniff");
    for (path, status) in [
        ("missing.txt", 404),
        (".chrome-profile%2FCookies", 404),
        ("..%2F..%2Fetc%2Fpasswd", 400),
        ("passwd.txt", 404),
    ] {
        let res = get(&format!("/artifacts/file?path={path}")).await.unwrap();
        assert_eq!(res.status(), status, "{path}");
    }

    // Clearing saved logins removes them from the guest's disk.
    let cleared = client
        .delete(format!("{base}/profile"))
        .bearer_auth("tok-vm")
        .send()
        .await
        .unwrap();
    assert_eq!(cleared.status(), 204);
    assert!(!guest.join(".chrome-profile").exists());
    assert!(guest.join("plan.md").exists());

    manager.delete_bot_computer_state(bot_id).await;
    assert_eq!(*forgotten.lock().await, [bot_id]);
}
