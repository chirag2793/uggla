use uggla_store::migrations::{MAX_SCHEMA_VERSION, migration_checksum, migrations};

#[test]
fn approval_tool_migration_matches_immutable_fixtures() {
    let m = migrations();
    assert_eq!(m[12].version, 13);
    assert_eq!(m[12].name, "019_approval_tool");
    const { assert!(MAX_SCHEMA_VERSION >= 13) };
    assert_eq!(
        migration_checksum(m[12].pg_sql),
        migration_checksum(include_str!("../fixtures/schema/v019_pg.sql"))
    );
    assert_eq!(
        migration_checksum(m[12].sqlite_sql),
        migration_checksum(include_str!("../fixtures/schema/v019_sqlite.sql"))
    );
}
