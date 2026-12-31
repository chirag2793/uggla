use uggla_store::migrations::{MAX_SCHEMA_VERSION, migration_checksum, migrations};

#[test]
fn reported_usage_migration_matches_immutable_fixtures() {
    let m = migrations();
    assert_eq!(m[16].version, 17);
    assert_eq!(m[16].name, "023_reported_usage");
    const { assert!(MAX_SCHEMA_VERSION >= 17) };
    assert_eq!(
        migration_checksum(m[16].pg_sql),
        migration_checksum(include_str!("../fixtures/schema/v023_pg.sql"))
    );
    assert_eq!(
        migration_checksum(m[16].sqlite_sql),
        migration_checksum(include_str!("../fixtures/schema/v023_sqlite.sql"))
    );
}
