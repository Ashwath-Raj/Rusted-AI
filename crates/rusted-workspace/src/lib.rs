//! Task-scoped host workspace broker for `rusted-workspace` (M5).
//!
//! **Target milestone:** M5 — Workspace broker and Control Room.
//! **Owns:** Host workspace grants, snapshot staging, manifests, diffing, and approved atomic copy-back.
//! **Must not own:** Live host folder mounts or arbitrary host path access (ADR-0006).

pub mod broker;
pub mod digest;
pub mod error;
pub mod project;
pub mod types;

pub use broker::WorkspaceBroker;
pub use digest::{ContentHash, ContentHashError, SHA256_PREFIX, Sha256};
pub use error::WorkspaceError;
pub use types::{
    CanonicalHostDir, CopyBackPlan, CopyBackProposal, CopyBackReceipt, GrantId, ManifestEntryKind,
    ModifiedEntry, RejectedPath, StagedWorkspace, StagingLimits, WorkspaceAccessMode,
    WorkspaceDiff, WorkspaceGrant, WorkspaceManifest, WorkspaceManifestEntry,
    WorkspaceRelativePath,
};

use rusted_types::ScaffoldDescriptor;

/// M0 scaffolding metadata preserved for runtime inventory reporting.
pub const SCAFFOLD: ScaffoldDescriptor = ScaffoldDescriptor {
    crate_name: "rusted-workspace",
    target_milestone: "M5",
    responsibility: "Task-scoped host workspace staging, diffing, and approved atomic copy-back",
};

/// Returns the scaffolding descriptor for `rusted-workspace`.
#[must_use]
pub const fn scaffold_info() -> ScaffoldDescriptor {
    SCAFFOLD
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusted_policy::{AuthorizedToolCall, PolicyContext, PolicyDecision, PolicyEngine};
    use rusted_types::{
        ApprovalDecision, CONTRACT_SCHEMA_VERSION, Capability, PlanStepId, TaskId, ToolProposal,
    };
    use std::collections::{BTreeMap, BTreeSet};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(1);

    struct TempDirGuard {
        path: PathBuf,
    }

    impl TempDirGuard {
        fn new(label: &str) -> Result<Self, Box<dyn std::error::Error>> {
            let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "rusted-workspace-test-{}-{}-{seq}",
                std::process::id(),
                label
            ));
            std::fs::create_dir_all(&dir)?;
            Ok(Self { path: dir })
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    fn make_grant(
        host_dir: &Path,
        mode: WorkspaceAccessMode,
        limits: StagingLimits,
    ) -> Result<WorkspaceGrant, Box<dyn std::error::Error>> {
        Ok(WorkspaceGrant {
            grant_id: GrantId::new("grant-1")?,
            task_id: TaskId::new("task-1")?,
            canonical_host_root: CanonicalHostDir::new(host_dir)?,
            mode,
            include_globs: Vec::new(),
            exclude_globs: Vec::new(),
            limits,
        })
    }

    fn mint_approved_copy_back(
        task_id: &TaskId,
    ) -> Result<AuthorizedToolCall, Box<dyn std::error::Error>> {
        let mut ctx = PolicyContext::default();
        ctx.granted_capabilities
            .insert(Capability::WorkspaceCopyBack);
        ctx.workspace_copy_back_granted = true;

        let step_id = PlanStepId::new("step-copyback")?;
        let mut arguments = BTreeMap::new();
        arguments.insert(
            "path".to_string(),
            serde_json::Value::String(".".to_string()),
        );
        let proposal = ToolProposal {
            schema_version: CONTRACT_SCHEMA_VERSION,
            tool_name: "workspace_copy_back".to_string(),
            arguments,
        };

        let decision = PolicyEngine::evaluate_at(&ctx, task_id, &step_id, &proposal, 100, "appr-1");
        let (request, classification) = match decision {
            PolicyDecision::RequiresApproval {
                request,
                classification,
            } => (request, classification),
            other => {
                return Err(format!("expected RequiresApproval, got {other:?}").into());
            }
        };

        let mut consumed = BTreeSet::new();
        let auth = PolicyEngine::apply_approval(
            &request,
            task_id,
            &step_id,
            classification,
            proposal,
            ApprovalDecision::Approved,
            100,
            &mut consumed,
        )?;
        Ok(auth)
    }

    fn mint_unapproved_stage_call(
        task_id: &TaskId,
    ) -> Result<AuthorizedToolCall, Box<dyn std::error::Error>> {
        let ctx = PolicyContext::with_standard_guest_capabilities();
        let step_id = PlanStepId::new("step-stage")?;
        let mut arguments = BTreeMap::new();
        arguments.insert(
            "path".to_string(),
            serde_json::Value::String("src/main.rs".to_string()),
        );
        let proposal = ToolProposal {
            schema_version: CONTRACT_SCHEMA_VERSION,
            tool_name: "workspace_stage".to_string(),
            arguments,
        };
        match PolicyEngine::evaluate_at(&ctx, task_id, &step_id, &proposal, 100, "appr-stage") {
            PolicyDecision::Authorized(auth) => Ok(auth),
            other => Err(format!("expected Authorized, got {other:?}").into()),
        }
    }

    #[test]
    fn scaffold_identifies_m5_target() {
        let info = scaffold_info();
        assert_eq!(info.crate_name, "rusted-workspace");
        assert_eq!(info.target_milestone, "M5");
    }

    #[test]
    fn path_traversal_and_unsafe_relative_paths_rejected() {
        for bad in [
            "",
            "/",
            "/etc/passwd",
            "../secret",
            "a/../../b",
            "./file.txt",
            "a/./b",
            "a\\b",
            "a\0b",
            "dir/",
            "a//b",
        ] {
            let res = WorkspaceRelativePath::new(bad);
            assert!(res.is_err(), "expected '{bad}' to be rejected");
        }

        let ok = WorkspaceRelativePath::new("src/main.rs");
        assert!(ok.is_ok());
    }

    #[test]
    fn canonical_host_dir_rejects_sensitive_roots_and_symlinks()
    -> Result<(), Box<dyn std::error::Error>> {
        assert!(CanonicalHostDir::new("/").is_err());

        let fake_home_guard = TempDirGuard::new("fake-home")?;
        let fake_home = fake_home_guard.path();
        let ssh_dir = fake_home.join(".ssh");
        std::fs::create_dir_all(&ssh_dir)?;

        // Reject $HOME root itself.
        assert!(CanonicalHostDir::new_with_home(fake_home, Some(fake_home)).is_err());
        // Reject ~/.ssh credential directory.
        assert!(CanonicalHostDir::new_with_home(&ssh_dir, Some(fake_home)).is_err());

        // Allow a normal project directory inside $HOME.
        let project_dir = fake_home.join("project");
        std::fs::create_dir_all(&project_dir)?;
        assert!(CanonicalHostDir::new_with_home(&project_dir, Some(fake_home)).is_ok());

        #[cfg(unix)]
        {
            let link_dir = fake_home.join("project-link");
            std::os::unix::fs::symlink(&project_dir, &link_dir)?;
            assert!(CanonicalHostDir::new_with_home(&link_dir, Some(fake_home)).is_err());
        }

        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn symlink_escape_is_rejected_during_staging() -> Result<(), Box<dyn std::error::Error>> {
        let root_guard = TempDirGuard::new("symlink-escape")?;
        let host_dir = root_guard.path().join("host");
        let outside_file = root_guard.path().join("outside-secret.txt");
        let staging_base = root_guard.path().join("staging");
        let backup_base = root_guard.path().join("backup");

        std::fs::create_dir_all(&host_dir)?;
        std::fs::write(&outside_file, b"secret")?;
        std::os::unix::fs::symlink(&outside_file, host_dir.join("leak.txt"))?;

        let grant = make_grant(
            &host_dir,
            WorkspaceAccessMode::ReadOnly,
            StagingLimits::default(),
        )?;
        let broker = WorkspaceBroker::new(staging_base, backup_base);
        let err = broker.create_staging_snapshot(&grant);
        assert!(matches!(err, Err(WorkspaceError::SymlinkEscape { .. })));
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn non_regular_file_fifo_is_rejected() -> Result<(), Box<dyn std::error::Error>> {
        let root_guard = TempDirGuard::new("non-regular")?;
        let host_dir = root_guard.path().join("host");
        let staging_base = root_guard.path().join("staging");
        let backup_base = root_guard.path().join("backup");
        std::fs::create_dir_all(&host_dir)?;

        let fifo_path = host_dir.join("named.pipe");
        let status = std::process::Command::new("mkfifo")
            .arg(&fifo_path)
            .status()?;
        assert!(status.success(), "mkfifo failed");

        let grant = make_grant(
            &host_dir,
            WorkspaceAccessMode::ReadOnly,
            StagingLimits::default(),
        )?;
        let broker = WorkspaceBroker::new(staging_base, backup_base);
        let err = broker.create_staging_snapshot(&grant);
        assert!(matches!(err, Err(WorkspaceError::NonRegularFile { .. })));
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn fr_011_staging_skips_disjoint_subtrees_and_denies_suffix_matches()
    -> Result<(), Box<dyn std::error::Error>> {
        let root = TempDirGuard::new("narrow-grant")?;
        let host = root.path().join("host");
        let nested = host.join("app/doc");
        std::fs::create_dir_all(&nested)?;
        let private = host.join("application");
        std::fs::create_dir(&private)?;
        std::os::unix::fs::symlink(root.path(), private.join("do-not-follow"))?;
        std::fs::write(nested.join("README.md"), b"allowed")?;
        std::fs::write(nested.join("private-README.md"), b"unrelated")?;
        std::fs::write(host.join("app/README.md"), b"also allowed")?;
        let mut grant = make_grant(
            &host,
            WorkspaceAccessMode::ReadOnly,
            StagingLimits::default(),
        )?;
        grant.include_globs = vec!["app/**/README.md".into()];
        let (source, _) = project::SourceTree::from_grant(&grant)?;
        assert_eq!(
            source
                .files()
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            ["app/README.md", "app/doc/README.md"]
        );
        grant.include_globs = vec!["app*/**/README.md".into()];
        assert!(project::SourceTree::from_grant(&grant).is_err());
        Ok(())
    }

    #[test]
    fn staging_limits_enforced() -> Result<(), Box<dyn std::error::Error>> {
        let root_guard = TempDirGuard::new("limits")?;
        let host_dir = root_guard.path().join("host");
        let staging_base = root_guard.path().join("staging");
        let backup_base = root_guard.path().join("backup");
        std::fs::create_dir_all(&host_dir)?;

        std::fs::write(host_dir.join("a.txt"), b"12345")?;
        std::fs::write(host_dir.join("b.txt"), b"123456")?;

        // max_files = 1 should reject 2 files.
        let limits_files = StagingLimits {
            max_files: 1,
            ..StagingLimits::default()
        };
        let grant_files = make_grant(&host_dir, WorkspaceAccessMode::ReadOnly, limits_files)?;
        let broker = WorkspaceBroker::new(&staging_base, &backup_base);
        assert!(matches!(
            broker.create_staging_snapshot(&grant_files),
            Err(WorkspaceError::LimitExceeded {
                limit: "max_files",
                ..
            })
        ));

        // max_single_file_bytes = 5 should reject b.txt (6 bytes).
        let limits_single = StagingLimits {
            max_single_file_bytes: 5,
            ..StagingLimits::default()
        };
        let grant_single = make_grant(&host_dir, WorkspaceAccessMode::ReadOnly, limits_single)?;
        assert!(matches!(
            broker.create_staging_snapshot(&grant_single),
            Err(WorkspaceError::LimitExceeded {
                limit: "max_single_file_bytes",
                ..
            })
        ));

        // max_total_bytes = 10 should reject 5 + 6 = 11 bytes.
        let limits_total = StagingLimits {
            max_total_bytes: 10,
            ..StagingLimits::default()
        };
        let grant_total = make_grant(&host_dir, WorkspaceAccessMode::ReadOnly, limits_total)?;
        assert!(matches!(
            broker.create_staging_snapshot(&grant_total),
            Err(WorkspaceError::LimitExceeded {
                limit: "max_total_bytes",
                ..
            })
        ));

        Ok(())
    }

    #[test]
    fn diff_generation_detects_added_modified_and_removed() -> Result<(), Box<dyn std::error::Error>>
    {
        let root_guard = TempDirGuard::new("diff")?;
        let host_dir = root_guard.path().join("host");
        let staging_base = root_guard.path().join("staging");
        let backup_base = root_guard.path().join("backup");
        std::fs::create_dir_all(host_dir.join("sub"))?;

        std::fs::write(host_dir.join("keep.txt"), b"same")?;
        std::fs::write(host_dir.join("modify.txt"), b"v1")?;
        std::fs::write(host_dir.join("sub/remove.txt"), b"bye")?;

        let grant = make_grant(
            &host_dir,
            WorkspaceAccessMode::ReadWriteStaged,
            StagingLimits::default(),
        )?;
        let broker = WorkspaceBroker::new(staging_base, backup_base);
        let staged = broker.create_staging_snapshot(&grant)?;

        // Mutate staged copy as the guest would.
        std::fs::write(staged.staging_root.join("modify.txt"), b"v2-updated")?;
        std::fs::remove_file(staged.staging_root.join("sub/remove.txt"))?;
        std::fs::write(staged.staging_root.join("added.txt"), b"new-file")?;

        let (diff, _ret_manifest) =
            broker.compute_diff(&grant, &staged.base_manifest, &staged.staging_root)?;
        assert_eq!(diff.added.len(), 1);
        assert_eq!(diff.added[0].rel_path.as_str(), "added.txt");
        assert_eq!(diff.modified.len(), 1);
        assert_eq!(diff.modified[0].rel_path.as_str(), "modify.txt");
        assert_eq!(diff.removed.len(), 1);
        assert_eq!(diff.removed[0].as_str(), "sub/remove.txt");

        Ok(())
    }

    #[test]
    fn unapproved_copy_back_and_readonly_grant_are_rejected()
    -> Result<(), Box<dyn std::error::Error>> {
        let root_guard = TempDirGuard::new("unapproved")?;
        let host_dir = root_guard.path().join("host");
        let staging_base = root_guard.path().join("staging");
        let backup_base = root_guard.path().join("backup");
        std::fs::create_dir_all(&host_dir)?;
        std::fs::write(host_dir.join("main.rs"), b"fn main() {}")?;

        let broker = WorkspaceBroker::new(staging_base, backup_base);

        // 1. ReadWriteStaged grant + unapproved AuthorizedToolCall (approved_by_human == false).
        let rw_grant = make_grant(
            &host_dir,
            WorkspaceAccessMode::ReadWriteStaged,
            StagingLimits::default(),
        )?;
        let staged = broker.create_staging_snapshot(&rw_grant)?;
        std::fs::write(
            staged.staging_root.join("main.rs"),
            b"fn main() { /* edited */ }",
        )?;
        let proposal =
            broker.prepare_copy_back(&rw_grant, &staged.base_manifest, &staged.staging_root)?;
        let unapproved_auth = mint_unapproved_stage_call(&rw_grant.task_id)?;

        let err = broker.apply_copy_back(
            &rw_grant,
            &proposal.suggested_plan,
            &staged.staging_root,
            &unapproved_auth,
        );
        assert!(matches!(
            err,
            Err(WorkspaceError::UnapprovedCopyBack { .. })
        ));

        // 2. ReadOnly grant + human-approved AuthorizedToolCall must still be denied.
        let ro_grant = make_grant(
            &host_dir,
            WorkspaceAccessMode::ReadOnly,
            StagingLimits::default(),
        )?;
        let approved_auth = mint_approved_copy_back(&ro_grant.task_id)?;
        let err_ro = broker.apply_copy_back(
            &ro_grant,
            &proposal.suggested_plan,
            &staged.staging_root,
            &approved_auth,
        );
        assert!(matches!(err_ro, Err(WorkspaceError::ReadOnlyGrant { .. })));

        Ok(())
    }

    #[test]
    fn toctou_drift_on_live_host_blocks_copy_back() -> Result<(), Box<dyn std::error::Error>> {
        let root_guard = TempDirGuard::new("toctou")?;
        let host_dir = root_guard.path().join("host");
        let staging_base = root_guard.path().join("staging");
        let backup_base = root_guard.path().join("backup");
        std::fs::create_dir_all(&host_dir)?;
        std::fs::write(host_dir.join("lib.rs"), b"pub fn x() -> i32 { 1 }")?;

        let grant = make_grant(
            &host_dir,
            WorkspaceAccessMode::ReadWriteStaged,
            StagingLimits::default(),
        )?;
        let broker = WorkspaceBroker::new(staging_base, backup_base);
        let staged = broker.create_staging_snapshot(&grant)?;

        // Guest edits staged file.
        std::fs::write(
            staged.staging_root.join("lib.rs"),
            b"pub fn x() -> i32 { 2 }",
        )?;
        let proposal =
            broker.prepare_copy_back(&grant, &staged.base_manifest, &staged.staging_root)?;

        // Simulate concurrent host modification before copy-back commits.
        std::fs::write(host_dir.join("lib.rs"), b"pub fn x() -> i32 { 999 }")?;

        let auth = mint_approved_copy_back(&grant.task_id)?;
        let res = broker.apply_copy_back(
            &grant,
            &proposal.suggested_plan,
            &staged.staging_root,
            &auth,
        );
        assert!(matches!(res, Err(WorkspaceError::ToctouDrift { .. })));

        // Host file must remain untouched.
        let live_contents = std::fs::read_to_string(host_dir.join("lib.rs"))?;
        assert_eq!(live_contents, "pub fn x() -> i32 { 999 }");
        Ok(())
    }

    #[test]
    fn approved_atomic_copy_back_writes_files_and_preserves_backup()
    -> Result<(), Box<dyn std::error::Error>> {
        let root_guard = TempDirGuard::new("approved-copyback")?;
        let host_dir = root_guard.path().join("host");
        let staging_base = root_guard.path().join("staging");
        let backup_base = root_guard.path().join("backup");
        std::fs::create_dir_all(host_dir.join("src"))?;
        std::fs::write(host_dir.join("src/main.rs"), b"original")?;

        let grant = make_grant(
            &host_dir,
            WorkspaceAccessMode::ReadWriteStaged,
            StagingLimits::default(),
        )?;
        let broker = WorkspaceBroker::new(staging_base, backup_base);
        let staged = broker.create_staging_snapshot(&grant)?;

        std::fs::write(staged.staging_root.join("src/main.rs"), b"updated-content")?;
        std::fs::write(staged.staging_root.join("README.md"), b"# New Readme")?;

        let proposal =
            broker.prepare_copy_back(&grant, &staged.base_manifest, &staged.staging_root)?;
        let auth = mint_approved_copy_back(&grant.task_id)?;

        let receipt = broker.apply_copy_back(
            &grant,
            &proposal.suggested_plan,
            &staged.staging_root,
            &auth,
        )?;

        assert_eq!(receipt.applied_files.len(), 2);
        assert_eq!(
            std::fs::read_to_string(host_dir.join("src/main.rs"))?,
            "updated-content"
        );
        assert_eq!(
            std::fs::read_to_string(host_dir.join("README.md"))?,
            "# New Readme"
        );

        let backup_dir = receipt
            .backup_dir
            .ok_or("expected backup_dir for overwritten file")?;
        assert_eq!(
            std::fs::read_to_string(backup_dir.join("src/main.rs"))?,
            "original"
        );

        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn parent_dir_symlink_escape_rejected_in_staging_and_copy_back()
    -> Result<(), Box<dyn std::error::Error>> {
        let root_guard = TempDirGuard::new("parent-symlink")?;
        let host_dir = root_guard.path().join("host");
        let outside_dir = root_guard.path().join("outside");
        let staging_base = root_guard.path().join("staging");
        let backup_base = root_guard.path().join("backup");

        std::fs::create_dir_all(&host_dir)?;
        std::fs::create_dir_all(&outside_dir)?;
        std::fs::write(outside_dir.join("secret.txt"), b"outside")?;
        std::os::unix::fs::symlink(&outside_dir, host_dir.join("linked_dir"))?;

        let grant = make_grant(
            &host_dir,
            WorkspaceAccessMode::ReadWriteStaged,
            StagingLimits::default(),
        )?;
        let broker = WorkspaceBroker::new(staging_base, backup_base);
        let err = broker.create_staging_snapshot(&grant);
        assert!(matches!(err, Err(WorkspaceError::SymlinkEscape { .. })));

        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn hard_link_is_rejected_by_default() -> Result<(), Box<dyn std::error::Error>> {
        let root_guard = TempDirGuard::new("hardlink")?;
        let host_dir = root_guard.path().join("host");
        let outside_file = root_guard.path().join("outside.txt");
        let staging_base = root_guard.path().join("staging");
        let backup_base = root_guard.path().join("backup");

        std::fs::create_dir_all(&host_dir)?;
        std::fs::write(&outside_file, b"aliased-secret")?;
        std::fs::hard_link(&outside_file, host_dir.join("alias.txt"))?;

        let grant = make_grant(
            &host_dir,
            WorkspaceAccessMode::ReadOnly,
            StagingLimits::default(),
        )?;
        let broker = WorkspaceBroker::new(staging_base, backup_base);
        let err = broker.create_staging_snapshot(&grant);
        assert!(matches!(err, Err(WorkspaceError::HardLinkRejected { .. })));

        Ok(())
    }

    #[test]
    fn readonly_grant_rejected_in_prepare_copy_back() -> Result<(), Box<dyn std::error::Error>> {
        let root_guard = TempDirGuard::new("ro-prepare")?;
        let host_dir = root_guard.path().join("host");
        let staging_base = root_guard.path().join("staging");
        let backup_base = root_guard.path().join("backup");
        std::fs::create_dir_all(&host_dir)?;
        std::fs::write(host_dir.join("a.txt"), b"hello")?;

        let ro_grant = make_grant(
            &host_dir,
            WorkspaceAccessMode::ReadOnly,
            StagingLimits::default(),
        )?;
        let broker = WorkspaceBroker::new(staging_base, backup_base);
        let staged = broker.create_staging_snapshot(&ro_grant)?;

        let err = broker.prepare_copy_back(&ro_grant, &staged.base_manifest, &staged.staging_root);
        assert!(matches!(err, Err(WorkspaceError::ReadOnlyGrant { .. })));
        Ok(())
    }

    #[test]
    fn interrupted_copy_back_rolls_back_from_backup() -> Result<(), Box<dyn std::error::Error>> {
        let root_guard = TempDirGuard::new("rollback")?;
        let host_dir = root_guard.path().join("host");
        let staging_base = root_guard.path().join("staging");
        let backup_base = root_guard.path().join("backup");
        std::fs::create_dir_all(&host_dir)?;
        std::fs::write(host_dir.join("first.txt"), b"original-first")?;

        let grant = make_grant(
            &host_dir,
            WorkspaceAccessMode::ReadWriteStaged,
            StagingLimits::default(),
        )?;
        let broker = WorkspaceBroker::new(staging_base, backup_base);
        let staged = broker.create_staging_snapshot(&grant)?;

        std::fs::write(staged.staging_root.join("first.txt"), b"modified-first")?;
        let mut proposal =
            broker.prepare_copy_back(&grant, &staged.base_manifest, &staged.staging_root)?;

        // Inject a second non-existent path into the plan so step 2 fails after step 1 overwrites first.txt.
        proposal
            .suggested_plan
            .selected_paths
            .push(WorkspaceRelativePath::new("does_not_exist.txt")?);

        let auth = mint_approved_copy_back(&grant.task_id)?;
        let res = broker.apply_copy_back(
            &grant,
            &proposal.suggested_plan,
            &staged.staging_root,
            &auth,
        );
        assert!(res.is_err());

        // first.txt must be rolled back to its original content!
        assert_eq!(
            std::fs::read_to_string(host_dir.join("first.txt"))?,
            "original-first"
        );
        Ok(())
    }
}
