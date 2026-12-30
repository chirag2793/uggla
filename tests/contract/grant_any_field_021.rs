use uggla_store::migrations::{MAX_SCHEMA_VERSION, migration_checksum, migrations};

#[test]
fn grant_any_field_migration_matches_immutable_fixtures() {
    let m = migrations();
    assert_eq!(m[14].version, 15);
    assert_eq!(m[14].name, "021_grant_any_field");
    const { assert!(MAX_SCHEMA_VERSION >= 15) };
    assert_eq!(
        migration_checksum(m[14].pg_sql),
        migration_checksum(include_str!("../fixtures/schema/v021_pg.sql"))
    );
    assert_eq!(
        migration_checksum(m[14].sqlite_sql),
        migration_checksum(include_str!("../fixtures/schema/v021_sqlite.sql"))
    );
}
