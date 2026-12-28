//! Persistence, migrations, and audit log boundaries for `rusted-storage`.
//!
//! **Target milestone:** M2/M5 — SQLite persistence and audit log.
//! **Owns:** SQLite schema, migrations, pure-Rust repository traits, in-memory reference store,
//! and audit/artifact metadata persistence.
//! **Must not own:** Agent policy decisions or raw screenshot/artifact binary blobs.

pub mod error;
pub mod memory;
pub mod models;
pub mod projects;
pub use projects::ProjectRepository;
pub mod sqlite;
#[cfg(feature = "sqlite-sqlx")]
pub mod sqlite_sqlx;
pub mod traits;

pub use error::StorageError;
pub use memory::InMemoryTaskStore;
pub use models::{
    ArtifactId, ArtifactKind, ArtifactMetadata, MAX_ARTIFACT_ID_LEN, PersistedApproval,
    PersistedTask, RecoveryRecord, RuntimeFingerprint, Sha256Hex, TaskListFilter,
    ToolInvocationRecord, contains_potential_secret, redact_secrets, validate_audit_event,
    validate_no_secrets,
};
use rusted_types::ScaffoldDescriptor;
#[cfg(not(feature = "sqlite-sqlx"))]
pub use sqlite::SqliteTaskStore;
pub use sqlite::{MIGRATION_0001_INITIAL, SqliteStorageConfig};
#[cfg(feature = "sqlite-sqlx")]
pub use sqlite_sqlx::SqliteTaskStore;
pub use traits::{
    ApprovalRepository, ArtifactRepository, AuditRepository, HierarchyAndLearningRepository,
    StorageFuture, TaskRepository,
};

/// M0 scaffolding metadata for `rusted-storage` (preserved for workspace diagnostics).
pub const SCAFFOLD: ScaffoldDescriptor = ScaffoldDescriptor {
    crate_name: "rusted-storage",
    target_milestone: "M2/M5",
    responsibility: "SQLite schema, migrations, task repositories, and audit persistence",
};

/// Returns the M0 scaffolding descriptor for `rusted-storage`.
#[must_use]
pub const fn scaffold_info() -> ScaffoldDescriptor {
    SCAFFOLD
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scaffold_identifies_m2_m5_target() {
        let info = scaffold_info();
        assert_eq!(info.crate_name, "rusted-storage");
        assert_eq!(info.target_milestone, "M2/M5");
    }

    #[test]
    fn initial_migration_enables_foreign_keys_and_declares_core_tables() {
        assert!(MIGRATION_0001_INITIAL.contains("PRAGMA foreign_keys = ON;"));
        for table in [
            "tasks",
            "task_plans",
            "plan_steps",
            "task_audit_events",
            "approvals",
            "tool_invocations",
            "artifacts",
            "recovery_records",
        ] {
            assert!(
                MIGRATION_0001_INITIAL.contains(table),
                "missing table {table} in 0001_initial.sql"
            );
        }
    }
}
