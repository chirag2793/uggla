//! Shared test helpers for contract, security, and integration test targets.

use std::fs;
use std::path::PathBuf;

use sqlx::postgres::{PgConnectOptions, PgPoolOptions, PgSslMode};
use sqlx::{PgPool, Row};
use std::str::FromStr;
use testcontainers::core::{IntoContainerPort, WaitFor};
use testcontainers::runners::AsyncRunner;
use testcontainers::{ContainerAsync, GenericImage, ImageExt};
use uggla_core::OrgId;
use uggla_store::{Store, StoreError};
use uggla_store_pg::{PgStore, PgStoreConfig};

/// Compile-time mutual-exclusion guard helper mirrored in `bins/*/src/main.rs`.
#[macro_export]
macro_rules! forbid_dual_edition {
    (hosted = true, local = true) => {
        compile_error!(
            "Features `edition-hosted` and `edition-local` are mutually exclusive; enable only one."
        );
    };
    (hosted = $h:tt, local = $l:tt) => {};
}

pub struct PgTestHarness {
    pub _container: ContainerAsync<GenericImage>,
    pub host: String,
    pub port: u16,
    pub ca_pem: Vec<u8>,
    pub admin_url: String,
    pub owner_url: String,
    pub app_url: String,
    pub store: PgStore,
    pub admin_pool: PgPool,
}

impl PgTestHarness {
    pub async fn start() -> Self {
        let cert = rcgen::generate_simple_self_signed(vec![
            "localhost".to_string(),
            "127.0.0.1".to_string(),
        ])
        .expect("generate self-signed cert");
        let cert_pem = cert.cert.pem();
        let key_pem = cert.key_pair.serialize_pem();

        let startup_script = "\
            mkdir -p /tmp/pgtls && \
            printf '%s' \"$PG_TLS_CERT\" > /tmp/pgtls/server.crt && \
            printf '%s' \"$PG_TLS_KEY\" > /tmp/pgtls/server.key && \
            chmod 600 /tmp/pgtls/server.key && \
            chown -R postgres:postgres /tmp/pgtls && \
            exec docker-entrypoint.sh postgres \
              -c ssl=on \
              -c ssl_cert_file=/tmp/pgtls/server.crt \
              -c ssl_key_file=/tmp/pgtls/server.key \
              -c ssl_min_protocol_version=TLSv1.3";

        let image = GenericImage::new("postgres", "16")
            .with_entrypoint("sh")
            .with_exposed_port(5432.tcp())
            .with_wait_for(WaitFor::message_on_stderr(
                "database system is ready to accept connections",
            ))
            .with_env_var("POSTGRES_USER", "postgres")
            .with_env_var("POSTGRES_PASSWORD", "postgres")
            .with_env_var("POSTGRES_DB", "uggla")
            .with_env_var("PG_TLS_CERT", cert_pem.clone())
            .with_env_var("PG_TLS_KEY", key_pem)
            .with_cmd(["-c", startup_script]);

        let container = image.start().await.expect("start postgres:16 container");
        let port = container.get_host_port_ipv4(5432).await.expect("pg port");
        let host = "localhost".to_string();

        let admin_url = format!("postgres://postgres:postgres@{host}:{port}/uggla");
        let owner_url = format!("postgres://uggla_owner:owner_test_pw@{host}:{port}/uggla");
        let app_url = format!("postgres://uggla_app:app_test_pw@{host}:{port}/uggla");

        let ca_bytes = cert_pem.into_bytes();
        let admin_opts = PgConnectOptions::from_str(&admin_url)
            .unwrap()
            .ssl_mode(PgSslMode::VerifyFull)
            .ssl_root_cert_from_pem(ca_bytes.clone());

        // Wait briefly if Postgres is finishing initdb restart.
        let mut admin_pool_opt = None;
        for _ in 0..40 {
            if let Ok(pool) = PgPoolOptions::new()
                .max_connections(4)
                .connect_with(admin_opts.clone())
                .await
            {
                admin_pool_opt = Some(pool);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
        let admin_pool = admin_pool_opt.expect("connect admin pg pool");

        let bootstrap_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join("scripts/pg-bootstrap.sql");
        let bootstrap_sql = fs::read_to_string(bootstrap_path).expect("read pg-bootstrap.sql");
        sqlx::raw_sql(&bootstrap_sql)
            .execute(&admin_pool)
            .await
            .expect("run pg-bootstrap.sql");
        sqlx::raw_sql(
            "ALTER ROLE uggla_owner WITH LOGIN PASSWORD 'owner_test_pw';
             ALTER ROLE uggla_app WITH LOGIN PASSWORD 'app_test_pw';",
        )
        .execute(&admin_pool)
        .await
        .expect("configure test role credentials");

        let store = PgStore::connect(PgStoreConfig {
            app_url: app_url.clone(),
            provisioning_url: Some(owner_url.clone()),
            ca_pem: Some(ca_bytes.clone()),
            audit_kek: [0xABu8; 32],
            max_connections: 12,
        })
        .await
        .expect("connect PgStore");

        Self {
            _container: container,
            host,
            port,
            ca_pem: ca_bytes,
            admin_url,
            owner_url,
            app_url,
            store,
            admin_pool,
        }
    }

    pub async fn connect_raw_app_pool(&self) -> PgPool {
        let opts = PgConnectOptions::from_str(&self.app_url)
            .unwrap()
            .ssl_mode(PgSslMode::VerifyFull)
            .ssl_root_cert_from_pem(self.ca_pem.clone());
        PgPoolOptions::new()
            .max_connections(2)
            .connect_with(opts)
            .await
            .expect("raw app pool")
    }
}

pub fn map_pg_raw_error(err: sqlx::Error) -> StoreError {
    if let sqlx::Error::Database(ref db_err) = err {
        let msg = db_err.message().to_string();
        let code = db_err.code().unwrap_or_default();
        if msg.contains("audit is append-only") {
            return StoreError::AuditImmutable(msg);
        }
        return match code.as_ref() {
            "23505" => StoreError::Conflict(msg),
            "23514" | "23502" | "23503" => StoreError::Constraint(msg),
            "P0001" => StoreError::AuditImmutable(msg),
            "42501" => StoreError::TenantMissing,
            _ => StoreError::Backend(msg),
        };
    }
    StoreError::Backend(err.to_string())
}

pub async fn pg_has_table(pool: &PgPool, table: &str) -> bool {
    let row = sqlx::query("SELECT to_regclass($1) IS NOT NULL AS present")
        .bind(format!("public.{table}"))
        .fetch_one(pool)
        .await
        .unwrap();
    row.get("present")
}

pub async fn ensure_migrated_for_security(harness: &PgTestHarness, org: OrgId) {
    harness.store.migrate().await.unwrap();
    harness
        .store
        .ensure_org(org, uggla_core::OrgResidency::Eu)
        .await
        .unwrap();
}

/// Builds the `sandboxd` binary and returns its executable path. It always runs `cargo build`, which
/// is quick when nothing changed: an old binary speaks an older protocol than the host expects.
pub fn ensure_sandboxd_bin() -> PathBuf {
    let workspace_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .to_path_buf();
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
    let status = std::process::Command::new(cargo)
        .current_dir(&workspace_root)
        .args(["build", "-p", "uggla-guest", "--bin", "sandboxd"])
        .status()
        .expect("build sandboxd binary");
    assert!(status.success(), "failed to build sandboxd binary");
    workspace_root.join("target/debug/sandboxd")
}
