//! SQLite persistence for ROI.
//!
//! Kept behind a narrow API so PostgreSQL could replace it later. Callers
//! never see `rusqlite` types.
//!
//! Two invariants this crate enforces:
//!
//! * Writing an event is an upsert on the content-derived id, so collection
//!   is idempotent and can be resumed without producing duplicates.
//! * Cumulative readings such as lifetime downloads go to their own table
//!   with a collection timestamp, so they cannot be queried as period
//!   activity by accident.

pub mod coverage;
pub mod events;
pub mod migrate;
pub mod repositories;

use std::path::Path;

use rusqlite::Connection;

#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    #[error("database error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("serialization error: {0}")]
    Serde(#[from] serde_json::Error),
    #[error("migration failed: {0}")]
    Migration(String),
    /// A caller tried to store data from a private repository. Rejected
    /// rather than stored, because a name that is never written cannot
    /// leak into a public report.
    #[error("refused to store private repository data: {0}")]
    PrivateDataRejected(String),
}

pub type Result<T> = std::result::Result<T, StorageError>;

/// A handle to the ROI database.
pub struct Store {
    conn: Connection,
}

impl Store {
    /// Open or create a database at `path` and bring the schema up to date.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let conn = Connection::open(path)?;
        Self::init(conn)
    }

    /// An in-memory database, for tests.
    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        Self::init(conn)
    }

    fn init(conn: Connection) -> Result<Self> {
        // Foreign keys are off by default in SQLite and the schema relies
        // on them for cascading deletes.
        conn.pragma_update(None, "foreign_keys", "ON")?;
        // WAL lets the web app read while a collection job writes.
        conn.pragma_update(None, "journal_mode", "WAL")?;
        let mut store = Self { conn };
        migrate::run(&mut store.conn)?;
        Ok(store)
    }

    pub(crate) fn conn(&self) -> &Connection {
        &self.conn
    }

    /// Borrow the underlying connection.
    ///
    /// Exposed for `roi-jobs`, which owns the queue schema and needs to
    /// run its own statements in the same database and transaction scope.
    /// Prefer the typed methods on `Store` for everything else.
    pub fn connection(&self) -> &Connection {
        &self.conn
    }

    pub(crate) fn conn_mut(&mut self) -> &mut Connection {
        &mut self.conn
    }

    /// Register a developer, returning their id. Idempotent.
    pub fn upsert_developer(&self, id: &str, display_name: Option<&str>) -> Result<()> {
        self.conn.execute(
            "INSERT INTO developers (id, display_name, created_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(id) DO UPDATE SET
               display_name = COALESCE(excluded.display_name, developers.display_name)",
            rusqlite::params![id, display_name, chrono::Utc::now().to_rfc3339()],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every query against a per-developer table must filter on the
    /// developer.
    ///
    /// Scoping was added table by table, and the cumulative snapshots
    /// pair was missed: the signature took a developer and the SQL
    /// ignored it, so one account's download total appeared on
    /// another's report. A reviewer cannot reliably spot that.
    ///
    /// Works on whole function bodies rather than individual string
    /// literals, because a query and its predicate can sit in different
    /// literals and an earlier version of this check passed with the
    /// real bug reintroduced.
    #[test]
    fn no_function_touches_a_per_developer_table_without_scoping_it() {
        const SCOPED_TABLES: [&str; 4] =
            ["events", "repositories", "packages", "cumulative_snapshots"];

        let sources = [
            ("events.rs", include_str!("events.rs")),
            ("repositories.rs", include_str!("repositories.rs")),
            ("coverage.rs", include_str!("coverage.rs")),
        ];

        let mut unscoped: Vec<String> = Vec::new();

        for (file, src) in sources {
            let body = src.split("#[cfg(test)]").next().unwrap_or(src);

            // Split on function boundaries so a query and its predicate
            // are examined together however they are formatted.
            for chunk in body.split("\n    pub fn ").skip(1) {
                let name = chunk
                    .split(['(', '<'])
                    .next()
                    .unwrap_or("?")
                    .trim()
                    .to_string();
                let upper = chunk.to_ascii_uppercase();

                let touches = SCOPED_TABLES.iter().any(|t| {
                    ["FROM ", "INTO ", "JOIN ", "UPDATE "]
                        .iter()
                        .any(|kw| upper.contains(&format!("{kw}{}", t.to_uppercase())))
                });
                if !touches {
                    continue;
                }

                // Check the SQL, not the function. A signature that
                // takes a developer and then ignores it is exactly the
                // bug that shipped, and looking at the whole body would
                // see the parameter name and pass.
                //
                // The SQL is every string literal in the body joined
                // together, since a query and its predicate can sit in
                // separate literals.
                let sql: String = chunk
                    .split('"')
                    .skip(1)
                    .step_by(2)
                    .collect::<Vec<_>>()
                    .join(" ");

                // A scoped table may also be reached through
                // canonical_id, which identifies the same account, or
                // through repository_id, which is itself scoped.
                let scoped = sql.contains("developer_id")
                    || sql.contains("canonical_id")
                    || sql.contains("repository_id");

                if !scoped {
                    unscoped.push(format!("{file}::{name}"));
                }
            }
        }

        assert!(
            unscoped.is_empty(),
            "these functions touch a per-developer table without scoping it:\n  {}",
            unscoped.join("\n  ")
        );
    }

    #[test]
    fn opening_in_memory_applies_the_schema() {
        let store = Store::open_in_memory().unwrap();
        let tables: i64 = store
            .conn()
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(
            tables > 10,
            "expected the full schema, found {tables} tables"
        );
    }

    #[test]
    fn upsert_developer_is_idempotent() {
        let store = Store::open_in_memory().unwrap();
        store
            .upsert_developer("github:ducks", Some("ducks"))
            .unwrap();
        store
            .upsert_developer("github:ducks", Some("ducks"))
            .unwrap();
        let n: i64 = store
            .conn()
            .query_row("SELECT COUNT(*) FROM developers", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 1);
    }
}
