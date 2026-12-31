use sha2::{Digest, Sha256};

use crate::error::StoreError;

/// Highest schema migration version understood by this binary.
pub const MAX_SCHEMA_VERSION: u32 = 17;

/// Embedded forward-only SQL migration for both Postgres and SQLite.
#[derive(Debug, Clone, Copy)]
pub struct Migration {
    pub version: u32,
    pub name: &'static str,
    pub pg_sql: &'static str,
    pub sqlite_sql: &'static str,
}

static MIGRATIONS: [Migration; 17] = [
    Migration {
        version: 1,
        name: "001_privacy_audit",
        pg_sql: include_str!("schema/pg/001_privacy_audit.sql"),
        sqlite_sql: include_str!("schema/sqlite/001_privacy_audit.sql"),
    },
    Migration {
        version: 2,
        name: "002_agent_core",
        pg_sql: include_str!("schema/pg/002_agent_core.sql"),
        sqlite_sql: include_str!("schema/sqlite/002_agent_core.sql"),
    },
    Migration {
        version: 3,
        name: "003_vault_policy_approvals",
        pg_sql: include_str!("schema/pg/003_vault_policy_approvals.sql"),
        sqlite_sql: include_str!("schema/sqlite/003_vault_policy_approvals.sql"),
    },
    Migration {
        version: 4,
        name: "005_connectors",
        pg_sql: include_str!("schema/pg/005_connectors.sql"),
        sqlite_sql: include_str!("schema/sqlite/005_connectors.sql"),
    },
    Migration {
        version: 5,
        name: "006_routines_memory_skills",
        pg_sql: include_str!("schema/pg/006_routines_memory_skills.sql"),
        sqlite_sql: include_str!("schema/sqlite/006_routines_memory_skills.sql"),
    },
    Migration {
        version: 6,
        name: "007_desktop",
        pg_sql: include_str!("schema/pg/007_desktop.sql"),
        sqlite_sql: include_str!("schema/sqlite/007_desktop.sql"),
    },
    Migration {
        version: 7,
        name: "004_background_tasks",
        pg_sql: include_str!("schema/pg/004_background_tasks.sql"),
        sqlite_sql: include_str!("schema/sqlite/004_background_tasks.sql"),
    },
    Migration {
        version: 8,
        name: "013_bot_computer",
        pg_sql: include_str!("schema/pg/013_bot_computer.sql"),
        sqlite_sql: include_str!("schema/sqlite/013_bot_computer.sql"),
    },
    Migration {
        version: 9,
        name: "016_pages",
        pg_sql: include_str!("schema/pg/016_pages.sql"),
        sqlite_sql: include_str!("schema/sqlite/016_pages.sql"),
    },
    Migration {
        version: 10,
        name: "017_long_running",
        pg_sql: include_str!("schema/pg/017_long_running.sql"),
        sqlite_sql: include_str!("schema/sqlite/017_long_running.sql"),
    },
    Migration {
        version: 11,
        name: "011_extra_surfaces",
        pg_sql: include_str!("schema/pg/011_extra_surfaces.sql"),
        sqlite_sql: include_str!("schema/sqlite/011_extra_surfaces.sql"),
    },
    Migration {
        version: 12,
        name: "018_loop_docs",
        pg_sql: include_str!("schema/pg/018_loop_docs.sql"),
        sqlite_sql: include_str!("schema/sqlite/018_loop_docs.sql"),
    },
    Migration {
        version: 13,
        name: "019_approval_tool",
        pg_sql: include_str!("schema/pg/019_approval_tool.sql"),
        sqlite_sql: include_str!("schema/sqlite/019_approval_tool.sql"),
    },
    Migration {
        version: 14,
        name: "020_run_recoveries",
        pg_sql: include_str!("schema/pg/020_run_recoveries.sql"),
        sqlite_sql: include_str!("schema/sqlite/020_run_recoveries.sql"),
    },
    Migration {
        version: 15,
        name: "021_grant_any_field",
        pg_sql: include_str!("schema/pg/021_grant_any_field.sql"),
        sqlite_sql: include_str!("schema/sqlite/021_grant_any_field.sql"),
    },
    Migration {
        version: 16,
        name: "022_site_rule_limits",
        pg_sql: include_str!("schema/pg/022_site_rule_limits.sql"),
        sqlite_sql: include_str!("schema/sqlite/022_site_rule_limits.sql"),
    },
    Migration {
        version: 17,
        name: "023_reported_usage",
        pg_sql: include_str!("schema/pg/023_reported_usage.sql"),
        sqlite_sql: include_str!("schema/sqlite/023_reported_usage.sql"),
    },
];

#[must_use]
pub fn migrations() -> &'static [Migration] {
    &MIGRATIONS
}

#[must_use]
pub fn migration_checksum(sql: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(sql.as_bytes());
    hasher.finalize().into()
}

/// Validates existing applied migrations and returns pending migrations in ascending order.
///
/// Fails closed with [`StoreError::SchemaTooNew`] if the database contains any version
/// greater than [`MAX_SCHEMA_VERSION`], or [`StoreError::Conflict`] if an applied checksum
/// diverges from the embedded migration text.
pub fn pending_migrations(
    applied: &[(u32, Vec<u8>)],
    is_postgres: bool,
) -> Result<Vec<&'static Migration>, StoreError> {
    for (version, checksum) in applied {
        if *version > MAX_SCHEMA_VERSION {
            return Err(StoreError::SchemaTooNew {
                found: *version,
                max: MAX_SCHEMA_VERSION,
            });
        }
        let m = MIGRATIONS
            .iter()
            .find(|m| m.version == *version)
            .ok_or_else(|| {
                StoreError::Conflict(format!("unknown applied migration version {version}"))
            })?;
        let sql = if is_postgres { m.pg_sql } else { m.sqlite_sql };
        let expected = migration_checksum(sql);
        if checksum.as_slice() != expected {
            return Err(StoreError::Conflict(format!(
                "checksum mismatch for migration v{version} ({})",
                m.name
            )));
        }
    }

    let pending = MIGRATIONS
        .iter()
        .filter(|m| !applied.iter().any(|(v, _)| *v == m.version))
        .collect();
    Ok(pending)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_migrations_validates_versions_and_checksums() {
        assert_eq!(migrations().len(), 17);
        let p_pg = pending_migrations(&[], true).unwrap();
        assert_eq!(p_pg.len(), 17);
        let p_sq = pending_migrations(&[], false).unwrap();
        assert_eq!(p_sq.len(), 17);

        let sum_pg = migration_checksum(migrations()[0].pg_sql).to_vec();
        let all_pg: Vec<(u32, Vec<u8>)> = migrations()
            .iter()
            .map(|m| (m.version, migration_checksum(m.pg_sql).to_vec()))
            .collect();
        assert_eq!(pending_migrations(&[(1, sum_pg)], true).unwrap().len(), 16);
        assert!(pending_migrations(&all_pg, true).unwrap().is_empty());

        let too_new = pending_migrations(&[(MAX_SCHEMA_VERSION + 1, vec![0; 32])], true);
        assert!(matches!(too_new, Err(StoreError::SchemaTooNew { .. })));

        let unknown = pending_migrations(&[(0, vec![0; 32])], false);
        assert!(matches!(unknown, Err(StoreError::Conflict(_))));

        let mismatch = pending_migrations(&[(1, vec![0xFF; 32])], false);
        assert!(matches!(mismatch, Err(StoreError::Conflict(_))));
    }
}
