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
