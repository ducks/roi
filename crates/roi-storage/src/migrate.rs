//! Forward-only migrations.
//!
//! Migrations are embedded at compile time so a released binary carries its
//! own schema and needs no migration files on disk.

use rusqlite::Connection;

use crate::{Result, StorageError};

struct Migration {
    version: u32,
    name: &'static str,
    sql: &'static str,
}

static MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        name: "initial",
        sql: include_str!("../../../migrations/001_initial.sql"),
    },
    Migration {
        version: 2,
        name: "public_service",
        sql: include_str!("../../../migrations/002_public_service.sql"),
    },
    Migration {
        version: 3,
        name: "package_repo_slug",
        sql: include_str!("../../../migrations/003_package_repo_slug.sql"),
    },
    Migration {
        version: 4,
        name: "metric_notes",
        sql: include_str!("../../../migrations/004_metric_notes.sql"),
    },
    Migration {
        version: 5,
        name: "scope_events_to_developer",
        sql: include_str!("../../../migrations/005_scope_events_to_developer.sql"),
    },
];

/// Apply every migration not yet recorded in `schema_migrations`.
pub fn run(conn: &mut Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_migrations (
             version    INTEGER PRIMARY KEY,
             name       TEXT NOT NULL,
             applied_at TEXT NOT NULL
         )",
    )?;

    let applied: Vec<u32> = {
        let mut stmt = conn.prepare("SELECT version FROM schema_migrations")?;
        let rows = stmt.query_map([], |r| r.get::<_, i64>(0))?;
        rows.collect::<std::result::Result<Vec<_>, _>>()?
            .into_iter()
            .map(|v| v as u32)
            .collect()
    };

    for m in MIGRATIONS {
        if applied.contains(&m.version) {
            continue;
        }
        // Each migration is one transaction: either the whole schema change
        // lands or none of it does, so a failure cannot leave a half-built
        // schema that the next run would skip.
        let tx = conn.transaction()?;
        tx.execute_batch(m.sql)
            .map_err(|e| StorageError::Migration(format!("{} ({}): {e}", m.name, m.version)))?;
        tx.execute(
            "INSERT INTO schema_migrations (version, name, applied_at) VALUES (?1, ?2, ?3)",
            rusqlite::params![m.version as i64, m.name, chrono::Utc::now().to_rfc3339()],
        )?;
        tx.commit()?;
    }
    Ok(())
}

/// The highest applied migration version.
pub fn current_version(conn: &Connection) -> Result<u32> {
    let v: Option<i64> = conn
        .query_row("SELECT MAX(version) FROM schema_migrations", [], |r| {
            r.get(0)
        })
        .unwrap_or(None);
    Ok(v.unwrap_or(0) as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrations_apply_once_and_are_idempotent() {
        let mut conn = Connection::open_in_memory().unwrap();
        run(&mut conn).unwrap();
        let first = current_version(&conn).unwrap();
        run(&mut conn).unwrap();
        run(&mut conn).unwrap();
        assert_eq!(current_version(&conn).unwrap(), first);

        let applied: i64 = conn
            .query_row("SELECT COUNT(*) FROM schema_migrations", [], |r| r.get(0))
            .unwrap();
        assert_eq!(applied, MIGRATIONS.len() as i64);
    }

    #[test]
    fn migration_versions_are_unique_and_ordered() {
        let mut seen = 0;
        for m in MIGRATIONS {
            assert!(m.version > seen, "migration versions must increase");
            seen = m.version;
        }
    }
}
