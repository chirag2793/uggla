use uggla_store::migrations::{MAX_SCHEMA_VERSION, migration_checksum, migrations};

#[test]
fn run_recoveries_migration_matches_immutable_fixtures() {
    let m = migrations();
    assert_eq!(m[13].version, 14);
    assert_eq!(m[13].name, "020_run_recoveries");
    const { assert!(MAX_SCHEMA_VERSION >= 14) };
    assert_eq!(
        migration_checksum(m[13].pg_sql),
        migration_checksum(include_str!("../fixtures/schema/v020_pg.sql"))
    );
    assert_eq!(
        migration_checksum(m[13].sqlite_sql),
        migration_checksum(include_str!("../fixtures/schema/v020_sqlite.sql"))
    );
}
