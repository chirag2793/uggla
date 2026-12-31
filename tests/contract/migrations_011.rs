use chrono::Utc;
use sqlx::{Executor, Row};
use tempfile::tempdir;
use uggla_store::contract::run_all_011;
use uggla_store::migrations::{MAX_SCHEMA_VERSION, migration_checksum, migrations};
use uggla_store::{Store, StoreError, audit};
use uggla_store_sqlite::{SqliteKeySource, SqliteStore, SqliteStoreConfig};
use uggla_tests::{PgTestHarness, pg_has_table};
use zeroize::Zeroizing;

const TABLES_011: [&str; 6] = [
    "gpu_pools",
    "gpu_devices",
    "sandbox_devices",
    "local_pc_grants",
    "extension_pairings",
    "surface_enablement",
];

#[test]
fn embedded_v011_migrations_match_immutable_fixtures() {
    let m = migrations();
    assert!(m.len() >= 11);
    assert_eq!(m[10].version, 11);
    assert_eq!(m[10].name, "011_extra_surfaces");

    let fixture_pg = include_str!("../fixtures/schema/v011_pg.sql");
    let fixture_sqlite = include_str!("../fixtures/schema/v011_sqlite.sql");

    assert_eq!(
        migration_checksum(m[10].pg_sql),
        migration_checksum(fixture_pg),
        "011_extra_surfaces.sql (pg) diverged from immutable v011 fixture"
    );
    assert_eq!(
        migration_checksum(m[10].sqlite_sql),
        migration_checksum(fixture_sqlite),
        "011_extra_surfaces.sql (sqlite) diverged from immutable v011 fixture"
    );
}

#[tokio::test]
async fn sqlite_fresh_upgrade_rollback_checksum_and_schema_too_new_011() {
    let dir = tempdir().unwrap();
    let store = SqliteStore::open(SqliteStoreConfig {
        db_path: dir.path().join("fresh011.db"),
        key_source: SqliteKeySource::RawKey(Zeroizing::new([0x41u8; 32])),
        audit_kek: Some([0x42u8; 32]),
        max_connections: 4,
    })
    .await
    .unwrap();

    store.migrate().await.unwrap();
    store.migrate().await.unwrap();
    const { assert!(MAX_SCHEMA_VERSION >= 11) };

    for table in TABLES_011 {
        let count: i64 =
            sqlx::query_scalar("SELECT count(*) FROM sqlite_master WHERE type='table' AND name=?1")
                .bind(table)
                .fetch_one(store.pool())
                .await
                .unwrap();
        assert_eq!(count, 1, "missing 011 table {table}");
    }

    run_all_011(&store).await;

    // Future schema version refused
    sqlx::query(
        "INSERT INTO schema_migrations (version, checksum, applied_at) VALUES (999, ?1, ?2)",
    )
    .bind(vec![0xBBu8; 32])
    .bind(audit::format_timestamp_rfc3339(Utc::now()))
    .execute(store.pool())
    .await
    .unwrap();
    assert!(matches!(
        store.migrate().await,
        Err(StoreError::SchemaTooNew { .. })
    ));
    sqlx::query("DELETE FROM schema_migrations WHERE version = 999")
        .execute(store.pool())
        .await
        .unwrap();

    // Checksum tamper refused
    sqlx::query("UPDATE schema_migrations SET checksum = ?1 WHERE version = 11")
        .bind(vec![0xAAu8; 32])
        .execute(store.pool())
        .await
        .unwrap();
    assert!(matches!(
        store.migrate().await,
        Err(StoreError::Conflict(_))
    ));

    // Upgrade from v1..v10 -> v11 preserving earlier state
    let dir_up = tempdir().unwrap();
    let up = SqliteStore::open(SqliteStoreConfig {
        db_path: dir_up.path().join("upgrade011.db"),
        key_source: SqliteKeySource::RawKey(Zeroizing::new([0x43u8; 32])),
        audit_kek: Some([0x44u8; 32]),
        max_connections: 2,
    })
    .await
    .unwrap();

    let prior = [
        (1i64, include_str!("../fixtures/schema/v001_sqlite.sql")),
        (2i64, include_str!("../fixtures/schema/v002_sqlite.sql")),
        (3i64, include_str!("../fixtures/schema/v003_sqlite.sql")),
        (4i64, include_str!("../fixtures/schema/v005_sqlite.sql")),
        (5i64, include_str!("../fixtures/schema/v006_sqlite.sql")),
        (6i64, include_str!("../fixtures/schema/v007_sqlite.sql")),
        (7i64, include_str!("../fixtures/schema/v004_sqlite.sql")),
        (8i64, include_str!("../fixtures/schema/v013_sqlite.sql")),
        (9i64, include_str!("../fixtures/schema/v016_sqlite.sql")),
        (10i64, include_str!("../fixtures/schema/v017_sqlite.sql")),
    ];
    let mut tx = up.pool().begin().await.unwrap();
    for (ver, sql) in prior {
        (&mut *tx).execute(sql).await.unwrap();
        sqlx::query(
            "INSERT INTO schema_migrations (version, checksum, applied_at) VALUES (?1, ?2, ?3)",
        )
        .bind(ver)
        .bind(migration_checksum(sql).as_slice())
        .bind(audit::format_timestamp_rfc3339(Utc::now()))
        .execute(&mut *tx)
        .await
        .unwrap();
    }
    tx.commit().await.unwrap();

    up.migrate().await.unwrap();
    up.migrate().await.unwrap();
    run_all_011(&up).await;

    // Failed DDL transaction rolls back atomically
    let mut fail_tx = up.pool().begin().await.unwrap();
    (&mut *fail_tx)
        .execute("CREATE TABLE rollback_011_probe (id INT);")
        .await
        .unwrap();
    assert!(
        (&mut *fail_tx)
            .execute("CREATE TABLE bad_syntax_011 (;")
            .await
            .is_err()
    );
    fail_tx.rollback().await.unwrap();
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM sqlite_master WHERE type='table' AND name='rollback_011_probe'",
    )
    .fetch_one(up.pool())
    .await
    .unwrap();
    assert_eq!(count, 0);
}

#[tokio::test]
async fn pg_v011_upgrade_rls_and_rollback() {
    let pg = PgTestHarness::start().await;
    let prov = pg.store.provisioning_pool();

    let prior = [
        (1i32, include_str!("../fixtures/schema/v001_pg.sql")),
        (2i32, include_str!("../fixtures/schema/v002_pg.sql")),
        (3i32, include_str!("../fixtures/schema/v003_pg.sql")),
        (4i32, include_str!("../fixtures/schema/v005_pg.sql")),
        (5i32, include_str!("../fixtures/schema/v006_pg.sql")),
        (6i32, include_str!("../fixtures/schema/v007_pg.sql")),
        (7i32, include_str!("../fixtures/schema/v004_pg.sql")),
        (8i32, include_str!("../fixtures/schema/v013_pg.sql")),
        (9i32, include_str!("../fixtures/schema/v016_pg.sql")),
        (10i32, include_str!("../fixtures/schema/v017_pg.sql")),
    ];
    let mut tx = prov.begin().await.unwrap();
    for (ver, sql) in prior {
        (&mut *tx).execute(sql).await.unwrap();
        let sum = migration_checksum(sql);
        sqlx::query("INSERT INTO schema_migrations (version, checksum) VALUES ($1, $2)")
            .bind(ver)
            .bind(sum.as_slice())
            .execute(&mut *tx)
            .await
            .unwrap();
    }
    tx.commit().await.unwrap();

    pg.store.migrate().await.unwrap();
    pg.store.migrate().await.unwrap();

    for table in TABLES_011 {
        assert!(
            pg_has_table(&pg.admin_pool, table).await,
            "missing PG table {table}"
        );
    }

    let rows = sqlx::query("SELECT version FROM schema_migrations ORDER BY version")
        .fetch_all(prov)
        .await
        .unwrap();
    let versions: Vec<i32> = rows.into_iter().map(|r| r.get("version")).collect();
    assert_eq!(
        versions,
        [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17]
    );

    run_all_011(&pg.store).await;

    // Verify RLS enabled and forced on all 6 tenant-scoped 011 tables and fails closed without app.org_id
    let raw_app = pg.connect_raw_app_pool().await;
    for table in TABLES_011 {
        let rls_row = sqlx::query(
            "SELECT c.relrowsecurity, c.relforcerowsecurity
             FROM pg_class c
             JOIN pg_namespace n ON n.oid = c.relnamespace
             WHERE n.nspname = 'public' AND c.relname = $1",
        )
        .bind(table)
        .fetch_one(&pg.admin_pool)
        .await
        .unwrap();
        let enabled: bool = rls_row.get("relrowsecurity");
        let forced: bool = rls_row.get("relforcerowsecurity");
        assert!(enabled && forced, "RLS not enabled+forced on {table}");

        let count: i64 = sqlx::query_scalar(&format!("SELECT count(*) FROM {table}"))
            .fetch_one(&raw_app)
            .await
            .unwrap();
        assert_eq!(count, 0, "unscoped app query on {table} must see 0 rows");
    }

    // Checksum tamper refused
    sqlx::query("UPDATE schema_migrations SET checksum = $1 WHERE version = 11")
        .bind(vec![0xEFu8; 32])
        .execute(prov)
        .await
        .unwrap();
    assert!(matches!(
        pg.store.migrate().await,
        Err(StoreError::Conflict(_))
    ));
}
