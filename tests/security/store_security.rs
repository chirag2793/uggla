use std::fs;
use std::sync::Arc;

use chrono::Utc;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use secrecy::SecretString;
use sqlx::Row;
use tempfile::tempdir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;
use uggla_core::{ActorId, OrgId, OrgResidency, SubjectId, ZdrStatus};
use uggla_store::{
    BotRecord, BotState, BudgetRecord, DekEnvelopeRecord, ErasureRequestRecord,
    MediaArtifactRecord, NewAudit, NewSecretRecord, PolicyRuleRecord, ProviderZdrPolicyRecord,
    RetentionPolicyRecord, RunRecord, RunState, SandboxRecord, SecretGrantRecord, SessionRecord,
    Store, StoreError, SubjectKeyRecord, TokenMapRecord, audit,
};
use uggla_store_pg::{PgStore, PgStoreConfig};
use uggla_store_sqlite::{SqliteKeySource, SqliteStore, SqliteStoreConfig};
use zeroize::Zeroizing;

use uggla_tests::PgTestHarness;

#[tokio::test]
async fn sqlite_wrong_key_rejected_and_raw_file_has_no_plaintext_marker() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("vault.db");
    let salt_path = dir.path().join("vault.salt");
    let marker = "UGGLA_PLAINTEXT_MARKER_8842_DO_NOT_LEAK";

    {
        let store = SqliteStore::open(SqliteStoreConfig {
            db_path: db_path.clone(),
            key_source: SqliteKeySource::Passphrase {
                passphrase: SecretString::from("correct-horse-battery-staple".to_string()),
                salt_path: salt_path.clone(),
            },
            audit_kek: None,
            max_connections: 2,
        })
        .await
        .expect("open sqlcipher with passphrase");

        store.migrate().await.unwrap();
        let scope = store.local_scope().await.unwrap();
        scope
            .subject_keys()
            .upsert(SubjectKeyRecord {
                subject_id: SubjectId::new(),
                org_id: scope.org_id(),
                kms_key_ref: marker.to_string(),
                audit_salt_enc: vec![1, 2, 3, 4],
                rotated_at: audit::normalize_timestamp(Utc::now()),
            })
            .await
            .unwrap();
        store.close().await;
    }

    // Raw-file scan of both .db and any -wal file must find zero occurrences of the marker.
    for path in [db_path.clone(), dir.path().join("vault.db-wal")] {
        if path.exists() {
            let bytes = fs::read(&path).unwrap();
            assert!(
                !bytes.windows(marker.len()).any(|w| w == marker.as_bytes()),
                "plaintext marker found in raw SQLite file {}",
                path.display()
            );
        }
    }

    // Reopen with wrong passphrase -> StoreError::WrongKey.
    let err = match SqliteStore::open(SqliteStoreConfig {
        db_path: db_path.clone(),
        key_source: SqliteKeySource::Passphrase {
            passphrase: SecretString::from("wrong-passphrase".to_string()),
            salt_path: salt_path.clone(),
        },
        audit_kek: None,
        max_connections: 2,
    })
    .await
    {
        Ok(_) => panic!("wrong passphrase must be rejected"),
        Err(e) => e,
    };
    assert_eq!(err, StoreError::WrongKey);

    // Reopen with wrong raw key -> StoreError::WrongKey.
    let err_raw = match SqliteStore::open(SqliteStoreConfig {
        db_path: db_path.clone(),
        key_source: SqliteKeySource::RawKey(Zeroizing::new([0xFFu8; 32])),
        audit_kek: None,
        max_connections: 2,
    })
    .await
    {
        Ok(_) => panic!("wrong raw key must be rejected"),
        Err(e) => e,
    };
    assert_eq!(err_raw, StoreError::WrongKey);

    // Reopen with correct passphrase succeeds and preserves data.
    let reopened = SqliteStore::open(SqliteStoreConfig {
        db_path,
        key_source: SqliteKeySource::Passphrase {
            passphrase: SecretString::from("correct-horse-battery-staple".to_string()),
            salt_path,
        },
        audit_kek: None,
        max_connections: 2,
    })
    .await
    .expect("reopen with correct passphrase");
    let rows = reopened
        .local_scope()
        .await
        .unwrap()
        .subject_keys()
        .list()
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].kms_key_ref, marker);
}

#[tokio::test]
async fn postgres_rls_force_no_bypassrls_and_two_tenant_isolation() {
    let harness = PgTestHarness::start().await;
    harness.store.migrate().await.unwrap();

    let org_a = OrgId::new();
    let org_b = OrgId::new();
    harness
        .store
        .ensure_org(org_a, OrgResidency::Eu)
        .await
        .unwrap();
    harness
        .store
        .ensure_org(org_b, OrgResidency::Eu)
        .await
        .unwrap();

    // Populate every tenant-scoped table for org_a and org_b.
    let sub_a = SubjectId::new();
    let sub_b = SubjectId::new();
    let scope_a = harness.store.scope(org_a).await.unwrap();
    let scope_b = harness.store.scope(org_b).await.unwrap();

    scope_a
        .subject_keys()
        .upsert(SubjectKeyRecord {
            subject_id: sub_a,
            org_id: org_a,
            kms_key_ref: "kms-a".into(),
            audit_salt_enc: vec![1, 2],
            rotated_at: audit::normalize_timestamp(Utc::now()),
        })
        .await
        .unwrap();
    scope_b
        .subject_keys()
        .upsert(SubjectKeyRecord {
            subject_id: sub_b,
            org_id: org_b,
            kms_key_ref: "kms-b".into(),
            audit_salt_enc: vec![3, 4],
            rotated_at: audit::normalize_timestamp(Utc::now()),
        })
        .await
        .unwrap();

    scope_a
        .provider_policies()
        .upsert(ProviderZdrPolicyRecord {
            org_id: org_a,
            provider_id: "p1".into(),
            region: "eu-central-1".into(),
            zdr_status: ZdrStatus::PlatformManagedZdr,
            waiver: None,
        })
        .await
        .unwrap();
    scope_b
        .provider_policies()
        .upsert(ProviderZdrPolicyRecord {
            org_id: org_b,
            provider_id: "p2".into(),
            region: "us-east-1".into(),
            zdr_status: ZdrStatus::ByoKeyUnverified,
            waiver: None,
        })
        .await
        .unwrap();

    scope_a
        .retention()
        .upsert(RetentionPolicyRecord {
            org_id: org_a,
            resource_kind: "audio".into(),
            ttl_days: 7,
        })
        .await
        .unwrap();
    scope_b
        .retention()
        .upsert(RetentionPolicyRecord {
            org_id: org_b,
            resource_kind: "video".into(),
            ttl_days: 14,
        })
        .await
        .unwrap();

    scope_a
        .audit()
        .append(NewAudit {
            id: None,
            actor_uuid: ActorId::new(),
            action_class: "a.action".into(),
            payload_hmac: [0x11u8; 32],
            created_at: None,
        })
        .await
        .unwrap();
    scope_b
        .audit()
        .append(NewAudit {
            id: None,
            actor_uuid: ActorId::new(),
            action_class: "b.action".into(),
            payload_hmac: [0x22u8; 32],
            created_at: None,
        })
        .await
        .unwrap();

    // 1. Verify uggla_app has NOBYPASSRLS and NOSUPERUSER.
    let role_row =
        sqlx::query("SELECT rolsuper, rolbypassrls FROM pg_roles WHERE rolname = 'uggla_app'")
            .fetch_one(&harness.admin_pool)
            .await
            .unwrap();
    assert!(!role_row.get::<bool, _>("rolsuper"));
    assert!(!role_row.get::<bool, _>("rolbypassrls"));

    // 2. Verify FORCE ROW LEVEL SECURITY on all tenant-scoped tables.
    for table in [
        "organizations",
        "subject_keys",
        "provider_zdr_policies",
        "retention_policies",
        "org_audit_keys",
        "audit",
    ] {
        let rls_row = sqlx::query(
            "SELECT relrowsecurity, relforcerowsecurity FROM pg_class WHERE relname = $1",
        )
        .bind(table)
        .fetch_one(&harness.admin_pool)
        .await
        .unwrap();
        assert!(
            rls_row.get::<bool, _>("relrowsecurity"),
            "{table} missing ENABLE ROW LEVEL SECURITY"
        );
        assert!(
            rls_row.get::<bool, _>("relforcerowsecurity"),
            "{table} missing FORCE ROW LEVEL SECURITY"
        );
    }

    // 3. Raw connection as uggla_app WITHOUT app.org_id returns 0 rows on every table and rejects INSERT.
    let raw_app = harness.connect_raw_app_pool().await;
    for table in [
        "organizations",
        "subject_keys",
        "provider_zdr_policies",
        "retention_policies",
        "org_audit_keys",
        "audit",
    ] {
        let count: i64 = sqlx::query_scalar(&format!("SELECT count(*) FROM {table}"))
            .fetch_one(&raw_app)
            .await
            .unwrap();
        assert_eq!(count, 0, "table {table} leaked rows without app.org_id");
    }

    let insert_no_ctx = sqlx::query(
        "INSERT INTO retention_policies (org_id, resource_kind, ttl_days) VALUES ($1, 'x', 1)",
    )
    .bind(org_a.as_uuid())
    .execute(&raw_app)
    .await;
    assert!(
        insert_no_ctx.is_err(),
        "insert without app.org_id must fail RLS check"
    );

    // 4. Two-tenant isolation on every table via raw app connection with app.org_id = org_a.
    let mut tx = raw_app.begin().await.unwrap();
    sqlx::query("SELECT set_config('app.org_id', $1, true)")
        .bind(org_a.to_string())
        .execute(&mut *tx)
        .await
        .unwrap();
    for table in [
        "subject_keys",
        "provider_zdr_policies",
        "retention_policies",
        "org_audit_keys",
        "audit",
    ] {
        let foreign_count: i64 =
            sqlx::query_scalar(&format!("SELECT count(*) FROM {table} WHERE org_id = $1"))
                .bind(org_b.as_uuid())
                .fetch_one(&mut *tx)
                .await
                .unwrap();
        assert_eq!(foreign_count, 0, "tenant A saw tenant B rows in {table}");
    }
    let org_b_count: i64 = sqlx::query_scalar("SELECT count(*) FROM organizations WHERE id = $1")
        .bind(org_b.as_uuid())
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(org_b_count, 0);
    tx.commit().await.unwrap();

    // 5. TRUNCATE on audit rejected by trigger.
    let trunc_err = sqlx::query("TRUNCATE audit")
        .execute(&harness.admin_pool)
        .await
        .expect_err("TRUNCATE on audit must be blocked");
    assert!(trunc_err.to_string().contains("audit is append-only"));
}

#[tokio::test]
async fn postgres_refuses_tls_older_than_1_3() {
    let cert = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
    let cert_pem = cert.cert.pem();
    let cert_der = CertificateDer::from(cert.cert.der().to_vec());
    let key_der = PrivateKeyDer::try_from(cert.key_pair.serialize_der()).unwrap();

    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let server_cfg = rustls::ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS12])
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert_der], key_der)
        .unwrap();
    let acceptor = TlsAcceptor::from(Arc::new(server_cfg));

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();

    tokio::spawn(async move {
        if let Ok((mut stream, _)) = listener.accept().await {
            let mut req = [0u8; 8];
            if stream.read_exact(&mut req).await.is_ok() {
                let _ = stream.write_all(b"S").await;
                let _ = acceptor.accept(stream).await;
            }
        }
    });

    let url = format!("postgres://uggla_app:pw@localhost:{port}/uggla");
    let res = PgStore::connect(PgStoreConfig {
        app_url: url,
        provisioning_url: None,
        ca_pem: Some(cert_pem.into_bytes()),
        audit_kek: [0x11u8; 32],
        max_connections: 2,
    })
    .await;

    assert!(
        res.is_err(),
        "PgStore::connect must refuse TLS 1.2-only server"
    );
}

#[tokio::test]
async fn postgres_rls_enforces_isolation_and_unset_org_denial_on_002_tables() {
    let harness = PgTestHarness::start().await;
    let store = &harness.store;
    store.migrate().await.unwrap();

    let org_a = OrgId::new();
    let org_b = OrgId::new();
    store
        .ensure_org(org_a, uggla_core::OrgResidency::Eu)
        .await
        .unwrap();
    store
        .ensure_org(org_b, uggla_core::OrgResidency::Eu)
        .await
        .unwrap();

    // Seed tenant B data across all 002 tables via contract helper
    uggla_store::contract::run_all_002(store, org_b, org_a).await;

    let tables_002 = [
        "bots",
        "sandboxes",
        "sessions",
        "messages",
        "runs",
        "run_steps",
        "provider_connections",
        "usage_records",
        "control_leases",
    ];

    // 1. Query with unset app.org_id as uggla_app -> fail closed (0 rows visible or error)
    for table in tables_002 {
        let rows_res = sqlx::query(&format!("SELECT org_id FROM {table}"))
            .fetch_all(store.app_pool())
            .await;
        if let Ok(rows) = rows_res {
            assert!(rows.is_empty(), "unset org saw rows in {table}");
        }
    }

    // 2. Query with app.org_id = org_a -> 0 rows belonging to org_b visible
    let mut tx = store.app_pool().begin().await.unwrap();
    sqlx::query("SELECT set_config('app.org_id', $1, true)")
        .bind(org_a.to_string())
        .execute(&mut *tx)
        .await
        .unwrap();
    for table in tables_002 {
        let foreign_count: i64 =
            sqlx::query_scalar(&format!("SELECT count(*) FROM {table} WHERE org_id = $1"))
                .bind(org_b.as_uuid())
                .fetch_one(&mut *tx)
                .await
                .unwrap();
        assert_eq!(foreign_count, 0, "tenant A saw tenant B rows in {table}");
    }
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn provider_connection_api_key_canary_never_leaks_in_db_debug_or_logs() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("canary_r7.db");
    let canary_api_key = "sk-uggla-r7-canary-key-DO-NOT-LEAK-7719";

    let rec_id = uuid::Uuid::new_v4();
    {
        let store = SqliteStore::open(SqliteStoreConfig {
            db_path: db_path.clone(),
            key_source: SqliteKeySource::RawKey(Zeroizing::new([0x44u8; 32])),
            audit_kek: Some([0x77u8; 32]),
            max_connections: 2,
        })
        .await
        .unwrap();
        store.migrate().await.unwrap();
        let scope = store.local_scope().await.unwrap();
        let rec = scope
            .provider_connections()
            .upsert_encrypted(
                rec_id,
                "anthropic",
                Some("https://api.anthropic.com"),
                Some(&SecretString::from(canary_api_key.to_string())),
                "org_interim_kek_v1",
                Some("canary"),
            )
            .await
            .unwrap();
        let dbg = format!("{rec:?}");
        assert!(!dbg.contains(canary_api_key));
        assert!(dbg.contains("[REDACTED]"));

        // Ciphertext stored in DB must not contain plaintext bytes
        assert!(
            !rec.key_enc
                .as_ref()
                .unwrap()
                .windows(canary_api_key.len())
                .any(|w| w == canary_api_key.as_bytes())
        );

        let (_, dec) = scope
            .provider_connections()
            .get_decrypted(rec_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(dec.unwrap().as_str(), canary_api_key);
        store.close().await;
    }

    for path in [db_path.clone(), dir.path().join("canary_r7.db-wal")] {
        if path.exists() {
            let bytes = fs::read(&path).unwrap();
            assert!(
                !bytes
                    .windows(canary_api_key.len())
                    .any(|w| w == canary_api_key.as_bytes()),
                "plaintext API key canary leaked into {}",
                path.display()
            );
        }
    }
}

#[tokio::test]
async fn postgres_rls_isolates_all_003_tables_and_secrets_ciphertext_never_exposed_without_grant() {
    let harness = PgTestHarness::start().await;
    harness.store.migrate().await.unwrap();

    let org_a = OrgId::new();
    let org_b = OrgId::new();
    harness
        .store
        .ensure_org(org_a, OrgResidency::Eu)
        .await
        .unwrap();
    harness
        .store
        .ensure_org(org_b, OrgResidency::Eu)
        .await
        .unwrap();

    let scope_a = harness.store.scope(org_a).await.unwrap();
    let scope_b = harness.store.scope(org_b).await.unwrap();
    let now = audit::normalize_timestamp(Utc::now());

    for (org, sc) in [(org_a, &scope_a), (org_b, &scope_b)] {
        let sub = SubjectId::new();
        let bot_id = uuid::Uuid::new_v4();
        sc.bots()
            .upsert(BotRecord {
                id: bot_id,
                org_id: org,
                name: "rls-bot".into(),
                owner_subject: sub,
                config: serde_json::json!({}),
                state: BotState::Active,
                created_at: now,
                updated_at: now,
            })
            .await
            .unwrap();
        let sbx = SandboxRecord {
            id: uggla_core::SandboxId::new(),
            org_id: org,
            bot_id,
            driver: "container".into(),
            state: "running".into(),
            host_ref: None,
            created_at: now,
        };
        sc.sandboxes().upsert(sbx).await.unwrap();
        let sess_id = uuid::Uuid::new_v4();
        sc.sessions()
            .create(SessionRecord {
                id: sess_id,
                org_id: org,
                bot_id,
                subject_id: sub,
                title: None,
                created_at: now,
            })
            .await
            .unwrap();
        let run_id = uuid::Uuid::new_v4();
        sc.runs()
            .create(RunRecord {
                id: run_id,
                org_id: org,
                session_id: sess_id,
                bot_id,
                state: RunState::Running,
                claimed_by: None,
                claim_expires_at: None,
                tainted: false,
                created_at: now,
                finished_at: None,
            })
            .await
            .unwrap();
        let dek_id = uuid::Uuid::new_v4();
        sc.dek_envelopes()
            .upsert(DekEnvelopeRecord {
                key_id: dek_id,
                org_id: org,
                scope: "subject".into(),
                subject_id: Some(sub),
                wrapped_dek: vec![1, 2, 3],
                kek_ref: "kms://test".into(),
                state: "active".into(),
                created_at: now,
                shredded_at: None,
            })
            .await
            .unwrap();
        let sec_id = uuid::Uuid::new_v4();
        let meta = sc
            .secrets()
            .put_sealed(NewSecretRecord {
                id: sec_id,
                org_id: org,
                handle: format!("secret://{org}/login"),
                kind: "password".into(),
                value_enc: b"SEALED_CIPHERTEXT_CANARY".to_vec(),
                key_id: dek_id,
                origin_pattern: "https://example.com".into(),
                created_at: now,
            })
            .await
            .unwrap();
        // Metadata APIs structurally omit value_enc and never serialize it
        assert!(!format!("{meta:?}").contains("SEALED_CIPHERTEXT_CANARY"));
        assert!(
            sc.secrets()
                .release_for_fill_ciphertext(&meta.handle, bot_id)
                .await
                .unwrap()
                .is_none(),
            "ciphertext must not be returned without active grant"
        );
        sc.secret_grants()
            .grant(SecretGrantRecord {
                any_field: false,
                id: uuid::Uuid::new_v4(),
                org_id: org,
                secret_id: sec_id,
                bot_id,
                granted_by: sub,
                revoked_at: None,
                created_at: now,
            })
            .await
            .unwrap();
        sc.policy_rules()
            .upsert(PolicyRuleRecord {
                id: uuid::Uuid::new_v4(),
                org_id: org,
                bot_id: Some(bot_id),
                tool_glob: "web_*".into(),
                risk_class: "read".into(),
                origin_matcher: None,
                taint_condition: "any".into(),
                effect: "allow".into(),
                taint_safe: false,
                scope: "always".into(),
                expires_at: None,
                created_by: sub,
                version: 1,
            })
            .await
            .unwrap();
        sc.approvals()
            .create(uggla_store::ApprovalRecord {
                id: uuid::Uuid::new_v4(),
                org_id: org,
                run_id,
                step_no: 1,
                request_hash: [0x22u8; 32],
                tool_name: Some("fill_secret".into()),
                summary: "fill".into(),
                risk_class: "secret_use".into(),
                origin: Some("https://example.com".into()),
                tainted: false,
                state: "pending".into(),
                expires_at: now + chrono::Duration::minutes(5),
                decided_by: None,
                decided_at: None,
                decision_scope: None,
                decision_sig: None,
                created_at: now,
            })
            .await
            .unwrap();
        sc.token_maps()
            .upsert(TokenMapRecord {
                run_id,
                org_id: org,
                map_enc: vec![9, 9],
                key_id: dek_id,
                expires_at: now + chrono::Duration::hours(24),
            })
            .await
            .unwrap();
        let b_id = uuid::Uuid::new_v4();
        sc.budgets()
            .upsert(BudgetRecord {
                id: b_id,
                org_id: org,
                scope: "org".into(),
                scope_id: None,
                period: "monthly".into(),
                cap_micro_eur: 5000,
                spent_micro_eur: 0,
                reserved_micro_eur: 0,
                on_cap: "stop".into(),
            })
            .await
            .unwrap();
        sc.budgets()
            .reserve(b_id, run_id, uuid::Uuid::new_v4(), 100, now)
            .await
            .unwrap();
        sc.erasures()
            .create(ErasureRequestRecord {
                id: uuid::Uuid::new_v4(),
                org_id: org,
                subject_id: sub,
                requested_by: sub,
                state: "tombstoned".into(),
                tombstone_key: Some("subject/test".into()),
                created_at: now,
                completed_at: None,
            })
            .await
            .unwrap();
        sc.media_artifacts()
            .insert(MediaArtifactRecord {
                id: uuid::Uuid::new_v4(),
                org_id: org,
                subject_id: sub,
                session_id: Some(sess_id),
                s3_key: "media/x.png".into(),
                resource_kind: "media".into(),
                created_at: now,
                tombstoned: false,
            })
            .await
            .unwrap();
    }

    let tables_003 = [
        "dek_envelopes",
        "secrets",
        "secret_grants",
        "policy_rules",
        "approvals",
        "token_maps",
        "budgets",
        "budget_reservations",
        "erasure_requests",
        "media_artifacts",
    ];

    for table in tables_003 {
        let rls_row = sqlx::query(
            "SELECT relrowsecurity, relforcerowsecurity FROM pg_class WHERE relname = $1",
        )
        .bind(table)
        .fetch_one(&harness.admin_pool)
        .await
        .unwrap();
        assert!(
            rls_row.get::<bool, _>("relrowsecurity"),
            "{table} missing RLS"
        );
        assert!(
            rls_row.get::<bool, _>("relforcerowsecurity"),
            "{table} missing FORCE RLS"
        );
    }

    // Without app.org_id -> 0 rows visible on every 003 table
    let raw_app = harness.connect_raw_app_pool().await;
    for table in tables_003 {
        let count: i64 = sqlx::query_scalar(&format!("SELECT count(*) FROM {table}"))
            .fetch_one(&raw_app)
            .await
            .unwrap();
        assert_eq!(count, 0, "table {table} leaked rows without app.org_id");
    }

    // With app.org_id = org_a -> 0 rows belonging to org_b visible
    let mut tx = raw_app.begin().await.unwrap();
    sqlx::query("SELECT set_config('app.org_id', $1, true)")
        .bind(org_a.to_string())
        .execute(&mut *tx)
        .await
        .unwrap();
    for table in [
        "dek_envelopes",
        "secrets",
        "secret_grants",
        "policy_rules",
        "approvals",
        "token_maps",
        "budgets",
        "erasure_requests",
        "media_artifacts",
    ] {
        let foreign_count: i64 =
            sqlx::query_scalar(&format!("SELECT count(*) FROM {table} WHERE org_id = $1"))
                .bind(org_b.as_uuid())
                .fetch_one(&mut *tx)
                .await
                .unwrap();
        assert_eq!(foreign_count, 0, "tenant A saw tenant B rows in {table}");
    }
    let foreign_res: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM budget_reservations r
         INNER JOIN budgets b ON b.id = r.budget_id
         WHERE b.org_id = $1",
    )
    .bind(org_b.as_uuid())
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(foreign_res, 0, "tenant A saw tenant B budget_reservations");
    tx.commit().await.unwrap();
}
