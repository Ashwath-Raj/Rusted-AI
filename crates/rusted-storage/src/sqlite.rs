//! SQLx-ready SQLite repository module boundary.
//!
//! Per ADR-0007, production persistence uses SQLite accessed through SQLx, with
//! `PRAGMA foreign_keys = ON` and versioned migrations owned by `rusted-storage`.
//! The `sqlx` crate dependency is deferred until the online/disk resource gate clears,
//! so [`SqliteTaskStore`] currently exposes the configuration, embedded migration SQL,
//! and connection boundary returning [`StorageError::NotImplemented`].

#[cfg(not(feature = "sqlite-sqlx"))]
use crate::error::StorageError;
use std::path::PathBuf;

/// Embedded initial SQLite migration (`migrations/0001_initial.sql`).
pub const MIGRATION_0001_INITIAL: &str = include_str!("../migrations/0001_initial.sql");

/// Configuration for connecting to the local SQLite database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SqliteStorageConfig {
    /// Filesystem path to the SQLite database file (or `:memory:` for ephemeral tests).
    pub database_path: PathBuf,
    /// Controlled local directory where large artifact bytes (screenshots, logs) are stored.
    pub artifact_dir: PathBuf,
    /// Maximum connection pool size.
    pub max_connections: u32,
}

impl SqliteStorageConfig {
    /// Creates a configuration with safe defaults (`max_connections = 4`).
    #[must_use]
    pub fn new(database_path: impl Into<PathBuf>, artifact_dir: impl Into<PathBuf>) -> Self {
        Self {
            database_path: database_path.into(),
            artifact_dir: artifact_dir.into(),
            max_connections: 4,
        }
    }
}

/// SQLite-backed repository implementation boundary (SQLx integration deferred
/// unless the `sqlite-sqlx` feature is enabled).
#[cfg(not(feature = "sqlite-sqlx"))]
#[derive(Debug, Clone)]
pub struct SqliteTaskStore {
    config: SqliteStorageConfig,
}

#[cfg(not(feature = "sqlite-sqlx"))]
impl SqliteTaskStore {
    /// Connects to SQLite and applies versioned migrations.
    ///
    /// Currently returns [`StorageError::NotImplemented`] because `sqlx` is deferred
    /// until the workspace online/disk resource gate clears.
    pub async fn connect(config: SqliteStorageConfig) -> Result<Self, StorageError> {
        let _ = config;
        Err(StorageError::NotImplemented {
            feature: "sqlx sqlite backend deferred until online/disk gate",
        })
    }

    /// Returns the store configuration.
    #[must_use]
    pub const fn config(&self) -> &SqliteStorageConfig {
        &self.config
    }
}
