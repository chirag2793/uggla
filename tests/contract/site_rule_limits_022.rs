use std::str::FromStr as _;

use sqlx::sqlite::SqliteConnectOptions;
use sqlx::{Connection as _, Executor as _, SqliteConnection};
use uggla_store::migrations::{MAX_SCHEMA_VERSION, migration_checksum, migrations};

#[test]
fn site_rule_limits_migration_matches_immutable_fixtures() {
    let m = migrations();
    assert_eq!(m[15].version, 16);
    assert_eq!(m[15].name, "022_site_rule_limits");
    const { assert!(MAX_SCHEMA_VERSION >= 16) };
    assert_eq!(
        migration_checksum(m[15].pg_sql),
        migration_checksum(include_str!("../fixtures/schema/v022_pg.sql"))
    );
    assert_eq!(
        migration_checksum(m[15].sqlite_sql),
        migration_checksum(include_str!("../fixtures/schema/v022_sqlite.sql"))
    );
}

/// An allow rule from before the upgrade limited its bot. If the upgrade changed that, the bot
/// could suddenly reach every public site.
#[tokio::test]
async fn an_allow_rule_from_before_the_upgrade_still_limits_its_bot() {
    let options = SqliteConnectOptions::from_str("sqlite::memory:")
        .unwrap()
        .foreign_keys(false);
    let mut db = SqliteConnection::connect_with(&options).await.unwrap();
    let (before, upgrade) = migrations().split_at(15);
    for m in before {
        db.execute(m.sqlite_sql).await.unwrap();
    }
    sqlx::query(
        "INSERT INTO bot_egress_rules (bot_id, org_id, suffix, effect)
         VALUES (?1, ?1, 'example.com', 'allow')",
    )
    .bind([7u8; 16].as_slice())
    .execute(&mut db)
    .await
    .unwrap();
    db.execute(upgrade[0].sqlite_sql).await.unwrap();
    let limits: bool = sqlx::query_scalar("SELECT limits_bot FROM bot_egress_rules")
        .fetch_one(&mut db)
        .await
        .unwrap();
    assert!(limits);
}
