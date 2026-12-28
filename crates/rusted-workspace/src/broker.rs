//! Host workspace broker: task-scoped staging, manifest diffing, and approved atomic copy-back.

use crate::digest::ContentHash;
use crate::error::WorkspaceError;
use crate::types::{
    CopyBackPlan, CopyBackProposal, CopyBackReceipt, ManifestEntryKind, ModifiedEntry,
    StagedWorkspace, WorkspaceAccessMode, WorkspaceDiff, WorkspaceGrant, WorkspaceManifest,
    WorkspaceManifestEntry, WorkspaceRelativePath,
};
use rusted_policy::AuthorizedToolCall;
use rusted_types::Capability;
use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use tracing::{debug, info, warn};

static ATOMIC_SEQ: AtomicU64 = AtomicU64::new(1);

/// Linux `O_NOFOLLOW` flag for `open(2)` on common architectures without requiring `libc`.
#[cfg(all(
    target_os = "linux",
    any(
        target_arch = "x86_64",
        target_arch = "aarch64",
        target_arch = "x86",
        target_arch = "riscv64"
    )
))]
const UNIX_O_NOFOLLOW: Option<i32> = Some(0o400_000);

#[cfg(target_os = "macos")]
const UNIX_O_NOFOLLOW: Option<i32> = Some(0x0100);

#[cfg(not(any(
    all(
        target_os = "linux",
        any(
            target_arch = "x86_64",
            target_arch = "aarch64",
            target_arch = "x86",
            target_arch = "riscv64"
        )
    ),
    target_os = "macos"
)))]
const UNIX_O_NOFOLLOW: Option<i32> = None;

/// Task-scoped host workspace broker enforcing ADR-0006 (no live host mount).
#[derive(Debug, Clone)]
pub struct WorkspaceBroker {
    staging_base_dir: PathBuf,
    backup_base_dir: PathBuf,
}

impl WorkspaceBroker {
    /// Creates a new [`WorkspaceBroker`] storing task snapshots under `staging_base_dir`
    /// and pre-overwrite backups under `backup_base_dir`.
    #[must_use]
    pub fn new(staging_base_dir: impl Into<PathBuf>, backup_base_dir: impl Into<PathBuf>) -> Self {
        Self {
            staging_base_dir: staging_base_dir.into(),
            backup_base_dir: backup_base_dir.into(),
        }
    }

    /// Creates a bounded task-scoped staging snapshot from `grant.canonical_host_root`.
    ///
    /// Only regular files passing [`crate::StagingLimits`] and glob filters are copied.
    /// Symlinks (on any path component), hard links (`nlink > 1`), special files
    /// (FIFOs/sockets/devices), and path escapes are rejected.
    pub fn create_staging_snapshot(
        &self,
        grant: &WorkspaceGrant,
    ) -> Result<StagedWorkspace, WorkspaceError> {
        let host_root = grant.canonical_host_root.as_path();
        open_dir_nofollow(host_root)?;

        let base_manifest = scan_workspace_manifest(grant, host_root)?;

        let staging_root = self
            .staging_base_dir
            .join(grant.task_id.as_str())
            .join(grant.grant_id.as_str());

        if staging_root.exists() {
            std::fs::remove_dir_all(&staging_root).map_err(|source| WorkspaceError::Io {
                operation: "clean stale staging dir",
                path: staging_root.clone(),
                source,
            })?;
        }
        std::fs::create_dir_all(&staging_root).map_err(|source| WorkspaceError::Io {
            operation: "create staging root",
            path: staging_root.clone(),
            source,
        })?;

        for (rel_path, entry) in &base_manifest.entries {
            let dst_path = rel_path.join_onto(&staging_root);
            match entry.kind {
                ManifestEntryKind::Directory => {
                    std::fs::create_dir_all(&dst_path).map_err(|source| WorkspaceError::Io {
                        operation: "create staged directory",
                        path: dst_path,
                        source,
                    })?;
                }
                ManifestEntryKind::File => {
                    if let Some(parent) = dst_path.parent() {
                        std::fs::create_dir_all(parent).map_err(|source| WorkspaceError::Io {
                            operation: "create staged parent directory",
                            path: parent.to_path_buf(),
                            source,
                        })?;
                    }
                    let mut src_file = open_regular_file_confined(
                        host_root,
                        rel_path,
                        grant.limits.reject_hard_links,
                    )?;
                    let mut dst_file =
                        File::create(&dst_path).map_err(|source| WorkspaceError::Io {
                            operation: "create staged file",
                            path: dst_path.clone(),
                            source,
                        })?;
                    let copied = io::copy(&mut src_file, &mut dst_file).map_err(|source| {
                        WorkspaceError::Io {
                            operation: "copy file into staging",
                            path: dst_path.clone(),
                            source,
                        }
                    })?;
                    if copied != entry.size_bytes {
                        return Err(WorkspaceError::ToctouDrift {
                            expected: format!("{} bytes", entry.size_bytes),
                            actual: format!("{copied} bytes during staging copy"),
                        });
                    }
                    set_sanitized_permissions(&dst_path, entry.executable)?;
                }
            }
        }

        info!(
            task_id = %grant.task_id,
            grant_id = %grant.grant_id,
            files = base_manifest.entries.len(),
            total_bytes = base_manifest.total_bytes,
            "created task-scoped workspace staging snapshot"
        );

        Ok(StagedWorkspace {
            task_id: grant.task_id.clone(),
            grant_id: grant.grant_id.clone(),
            staging_root,
            base_manifest,
        })
    }

    /// Computes a [`WorkspaceDiff`] comparing `returned_dir` against `base_manifest`.
    ///
    /// Verifies `base_manifest` integrity, enforces path normalization, component-wise
    /// `O_NOFOLLOW`, hard-link/special-file rejection, and [`crate::StagingLimits`] on `returned_dir`.
    pub fn compute_diff(
        &self,
        grant: &WorkspaceGrant,
        base_manifest: &WorkspaceManifest,
        returned_dir: &Path,
    ) -> Result<(WorkspaceDiff, WorkspaceManifest), WorkspaceError> {
        base_manifest.verify_integrity()?;
        open_dir_nofollow(returned_dir)?;
        let returned_manifest = scan_workspace_manifest(grant, returned_dir)?;

        let mut added = Vec::new();
        let mut modified = Vec::new();
        let mut removed = Vec::new();

        for (rel_path, ret_entry) in &returned_manifest.entries {
            match base_manifest.entries.get(rel_path) {
                None => added.push(ret_entry.clone()),
                Some(base_entry) => {
                    if base_entry != ret_entry {
                        modified.push(ModifiedEntry {
                            rel_path: rel_path.clone(),
                            base: base_entry.clone(),
                            staged: ret_entry.clone(),
                        });
                    }
                }
            }
        }

        for rel_path in base_manifest.entries.keys() {
            if !returned_manifest.entries.contains_key(rel_path) {
                removed.push(rel_path.clone());
            }
        }

        debug!(
            task_id = %grant.task_id,
            grant_id = %grant.grant_id,
            added = added.len(),
            modified = modified.len(),
            removed = removed.len(),
            "computed workspace diff"
        );

        let diff = WorkspaceDiff {
            added,
            modified,
            removed,
            rejected_paths: Vec::new(),
        };

        Ok((diff, returned_manifest))
    }

    /// Prepares a [`CopyBackProposal`] containing the diff and a suggested [`CopyBackPlan`].
    ///
    /// Rejects [`WorkspaceAccessMode::ReadOnly`] grants immediately.
    pub fn prepare_copy_back(
        &self,
        grant: &WorkspaceGrant,
        base_manifest: &WorkspaceManifest,
        returned_dir: &Path,
    ) -> Result<CopyBackProposal, WorkspaceError> {
        if grant.mode != WorkspaceAccessMode::ReadWriteStaged {
            return Err(WorkspaceError::ReadOnlyGrant {
                grant_id: grant.grant_id.to_string(),
            });
        }

        let (diff, returned_manifest) = self.compute_diff(grant, base_manifest, returned_dir)?;
        let mut selected_paths = Vec::new();
        for entry in &diff.added {
            if entry.kind == ManifestEntryKind::File {
                selected_paths.push(entry.rel_path.clone());
            }
        }
        for entry in &diff.modified {
            if entry.staged.kind == ManifestEntryKind::File {
                selected_paths.push(entry.rel_path.clone());
            }
        }

        let suggested_plan = CopyBackPlan {
            task_id: grant.task_id.clone(),
            grant_id: grant.grant_id.clone(),
            base_manifest_hash: base_manifest.manifest_hash.clone(),
            returned_manifest_hash: returned_manifest.manifest_hash.clone(),
            selected_paths,
        };

        Ok(CopyBackProposal {
            diff,
            returned_manifest,
            suggested_plan,
        })
    }

    /// Atomically applies an approved [`CopyBackPlan`] from `returned_dir` to `grant.canonical_host_root`.
    ///
    /// Security invariants enforced before and during host writes:
    /// 1. `grant.mode` must be [`WorkspaceAccessMode::ReadWriteStaged`].
    /// 2. `auth` must be human-approved (`auth.approved_by_human() == true`), carry
    ///    [`Capability::WorkspaceCopyBack`], and correspond to `"workspace_copy_back"`.
    /// 3. Live host workspace must match `plan.base_manifest_hash` (TOCTOU drift detection).
    /// 4. `returned_dir` must match `plan.returned_manifest_hash` and pass all component-wise
    ///    `O_NOFOLLOW`, hard-link, and regular-file checks.
    /// 5. Existing host files are backed up before atomic temp-file + `sync_all` + `rename`,
    ///    with automatic rollback from backups if any file in the batch fails.
    pub fn apply_copy_back(
        &self,
        grant: &WorkspaceGrant,
        plan: &CopyBackPlan,
        returned_dir: &Path,
        auth: &AuthorizedToolCall,
    ) -> Result<CopyBackReceipt, WorkspaceError> {
        if grant.mode != WorkspaceAccessMode::ReadWriteStaged {
            return Err(WorkspaceError::ReadOnlyGrant {
                grant_id: grant.grant_id.to_string(),
            });
        }

        if plan.task_id != grant.task_id || plan.grant_id != grant.grant_id {
            return Err(WorkspaceError::InvalidConfig {
                reason: "copy-back plan task_id/grant_id does not match workspace grant"
                    .to_string(),
            });
        }

        validate_copy_back_authorization(auth)?;

        let host_root = grant.canonical_host_root.as_path();
        open_dir_nofollow(host_root)?;
        open_dir_nofollow(returned_dir)?;

        // Re-verify live host state against base_manifest_hash to detect TOCTOU drift.
        let live_host_manifest = scan_workspace_manifest(grant, host_root)?;
        if live_host_manifest.manifest_hash != plan.base_manifest_hash {
            warn!(
                task_id = %grant.task_id,
                grant_id = %grant.grant_id,
                expected = %plan.base_manifest_hash,
                actual = %live_host_manifest.manifest_hash,
                "TOCTOU drift detected during copy-back"
            );
            return Err(WorkspaceError::ToctouDrift {
                expected: plan.base_manifest_hash.to_string(),
                actual: live_host_manifest.manifest_hash.to_string(),
            });
        }

        let returned_manifest = scan_workspace_manifest(grant, returned_dir)?;
        returned_manifest.verify_integrity()?;
        if returned_manifest.manifest_hash != plan.returned_manifest_hash {
            return Err(WorkspaceError::ReturnedManifestMismatch {
                expected: plan.returned_manifest_hash.to_string(),
                actual: returned_manifest.manifest_hash.to_string(),
            });
        }

        let seq = ATOMIC_SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate_backup_dir = self
            .backup_base_dir
            .join(grant.task_id.as_str())
            .join(grant.grant_id.as_str())
            .join(format!("copyback-{seq}"));

        let mut overwritten_backups: Vec<(PathBuf, PathBuf)> = Vec::new();
        let mut newly_created: Vec<PathBuf> = Vec::new();
        let mut applied_files = Vec::with_capacity(plan.selected_paths.len());

        for rel_path in &plan.selected_paths {
            let step_res = apply_single_file_copy_back(
                grant,
                host_root,
                returned_dir,
                &returned_manifest,
                &candidate_backup_dir,
                rel_path,
                &mut overwritten_backups,
                &mut newly_created,
            );
            if let Err(err) = step_res {
                warn!(
                    task_id = %grant.task_id,
                    grant_id = %grant.grant_id,
                    failed_path = %rel_path,
                    error = %err,
                    "copy-back interrupted/failed; rolling back host changes from backup"
                );
                rollback_copy_back(&overwritten_backups, &newly_created);
                return Err(err);
            }
            applied_files.push(rel_path.clone());
        }

        let post_host_manifest = scan_workspace_manifest(grant, host_root)?;
        let backup_dir = (!overwritten_backups.is_empty()).then_some(candidate_backup_dir);

        info!(
            task_id = %grant.task_id,
            grant_id = %grant.grant_id,
            applied_count = applied_files.len(),
            backup = ?backup_dir,
            "applied approved atomic workspace copy-back"
        );

        Ok(CopyBackReceipt {
            task_id: grant.task_id.clone(),
            grant_id: grant.grant_id.clone(),
            applied_files,
            backup_dir,
            new_host_manifest_hash: post_host_manifest.manifest_hash,
        })
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_single_file_copy_back(
    grant: &WorkspaceGrant,
    host_root: &Path,
    returned_dir: &Path,
    returned_manifest: &WorkspaceManifest,
    candidate_backup_dir: &Path,
    rel_path: &WorkspaceRelativePath,
    overwritten_backups: &mut Vec<(PathBuf, PathBuf)>,
    newly_created: &mut Vec<PathBuf>,
) -> Result<(), WorkspaceError> {
    let ret_entry = returned_manifest.entries.get(rel_path).ok_or_else(|| {
        WorkspaceError::InvalidRelativePath {
            path: rel_path.to_string(),
            reason: "selected path is missing from returned manifest".to_string(),
        }
    })?;
    if ret_entry.kind != ManifestEntryKind::File {
        return Err(WorkspaceError::InvalidRelativePath {
            path: rel_path.to_string(),
            reason: "copy-back selected path must be a regular file".to_string(),
        });
    }

    ensure_host_ancestors_safe(host_root, rel_path)?;
    let dst_path = rel_path.join_onto(host_root);

    let mut existed = false;
    match std::fs::symlink_metadata(&dst_path) {
        Ok(existing_meta) => {
            if existing_meta.file_type().is_symlink() {
                return Err(WorkspaceError::SymlinkEscape {
                    path: dst_path,
                    reason: "refusing to overwrite symlink on host".to_string(),
                });
            }
            if !existing_meta.file_type().is_file() {
                return Err(WorkspaceError::NonRegularFile { path: dst_path });
            }

            let backup_file_path = rel_path.join_onto(candidate_backup_dir);
            if let Some(backup_parent) = backup_file_path.parent() {
                std::fs::create_dir_all(backup_parent).map_err(|source| WorkspaceError::Io {
                    operation: "create backup parent directory",
                    path: backup_parent.to_path_buf(),
                    source,
                })?;
            }
            let mut existing_file =
                open_regular_file_confined(host_root, rel_path, grant.limits.reject_hard_links)?;
            let mut backup_file =
                File::create(&backup_file_path).map_err(|source| WorkspaceError::Io {
                    operation: "create backup file",
                    path: backup_file_path.clone(),
                    source,
                })?;
            io::copy(&mut existing_file, &mut backup_file).map_err(|source| {
                WorkspaceError::Io {
                    operation: "write backup file",
                    path: backup_file_path.clone(),
                    source,
                }
            })?;
            backup_file
                .sync_all()
                .map_err(|source| WorkspaceError::Io {
                    operation: "fsync backup file",
                    path: backup_file_path.clone(),
                    source,
                })?;
            overwritten_backups.push((backup_file_path, dst_path.clone()));
            existed = true;
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(source) => {
            return Err(WorkspaceError::Io {
                operation: "stat destination before copy-back",
                path: dst_path,
                source,
            });
        }
    }

    let mut src_file =
        open_regular_file_confined(returned_dir, rel_path, grant.limits.reject_hard_links)?;
    atomic_write_and_rename(
        &mut src_file,
        &dst_path,
        ret_entry.executable,
        ret_entry.size_bytes,
    )?;
    if !existed {
        newly_created.push(dst_path);
    }
    Ok(())
}

fn rollback_copy_back(overwritten_backups: &[(PathBuf, PathBuf)], newly_created: &[PathBuf]) {
    for created_path in newly_created {
        let _ = std::fs::remove_file(created_path);
    }
    for (backup_path, dst_path) in overwritten_backups {
        if let Ok(mut backup_file) = File::open(backup_path) {
            let _ = atomic_write_and_rename(&mut backup_file, dst_path, false, u64::MAX);
        }
    }
}

fn validate_copy_back_authorization(auth: &AuthorizedToolCall) -> Result<(), WorkspaceError> {
    if !auth.approved_by_human() {
        return Err(WorkspaceError::UnapprovedCopyBack {
            reason: "AuthorizedToolCall lacks explicit human approval".to_string(),
        });
    }
    if !auth
        .classification()
        .capabilities
        .contains(&Capability::WorkspaceCopyBack)
    {
        return Err(WorkspaceError::UnapprovedCopyBack {
            reason: "AuthorizedToolCall lacks Capability::WorkspaceCopyBack".to_string(),
        });
    }
    if auth.proposal().tool_name != "workspace_copy_back" {
        return Err(WorkspaceError::UnapprovedCopyBack {
            reason: format!(
                "AuthorizedToolCall is for tool '{}', expected 'workspace_copy_back'",
                auth.proposal().tool_name
            ),
        });
    }
    Ok(())
}

/// Opens a directory with `O_NOFOLLOW` (on supported Unix) and verifies it is a real directory.
fn open_dir_nofollow(dir: &Path) -> Result<File, WorkspaceError> {
    let meta = std::fs::symlink_metadata(dir).map_err(|source| WorkspaceError::Io {
        operation: "inspect directory",
        path: dir.to_path_buf(),
        source,
    })?;
    if meta.file_type().is_symlink() {
        return Err(WorkspaceError::SymlinkEscape {
            path: dir.to_path_buf(),
            reason: "directory itself is a symlink".to_string(),
        });
    }
    if !meta.file_type().is_dir() {
        return Err(WorkspaceError::InvalidGrant {
            path: dir.to_path_buf(),
            reason: "path is not a directory".to_string(),
        });
    }

    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    if let Some(o_nofollow) = UNIX_O_NOFOLLOW {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(o_nofollow);
    }

    let file = opts.open(dir).map_err(|source| {
        if source.raw_os_error() == Some(40) {
            WorkspaceError::SymlinkEscape {
                path: dir.to_path_buf(),
                reason: "O_NOFOLLOW rejected symlinked directory".to_string(),
            }
        } else {
            WorkspaceError::Io {
                operation: "open directory with O_NOFOLLOW",
                path: dir.to_path_buf(),
                source,
            }
        }
    })?;

    let fd_meta = file.metadata().map_err(|source| WorkspaceError::Io {
        operation: "fstat opened directory",
        path: dir.to_path_buf(),
        source,
    })?;
    if fd_meta.file_type().is_symlink() || !fd_meta.file_type().is_dir() {
        return Err(WorkspaceError::SymlinkEscape {
            path: dir.to_path_buf(),
            reason: "opened directory descriptor is not a real directory".to_string(),
        });
    }

    Ok(file)
}

fn ensure_host_ancestors_safe(
    host_root: &Path,
    rel_path: &WorkspaceRelativePath,
) -> Result<(), WorkspaceError> {
    open_dir_nofollow(host_root)?;
    let segments: Vec<&str> = rel_path.as_str().split('/').collect();
    if segments.len() <= 1 {
        return Ok(());
    }
    let mut current = host_root.to_path_buf();
    for dir_seg in &segments[..segments.len() - 1] {
        current.push(dir_seg);
        match std::fs::symlink_metadata(&current) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(WorkspaceError::SymlinkEscape {
                        path: current,
                        reason: "ancestor directory on host is a symlink".to_string(),
                    });
                }
                if !meta.file_type().is_dir() {
                    return Err(WorkspaceError::NonRegularFile { path: current });
                }
                open_dir_nofollow(&current)?;
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                std::fs::create_dir(&current).map_err(|source| WorkspaceError::Io {
                    operation: "create host parent directory",
                    path: current.clone(),
                    source,
                })?;
                open_dir_nofollow(&current)?;
            }
            Err(source) => {
                return Err(WorkspaceError::Io {
                    operation: "inspect host ancestor directory",
                    path: current,
                    source,
                });
            }
        }
    }
    Ok(())
}

/// Opens a regular file under `root` by verifying every intermediate directory component
/// and the leaf file with `O_NOFOLLOW` and `symlink_metadata`, preventing parent-directory
/// symlink escapes.
pub(crate) fn open_regular_file_confined(
    root: &Path,
    rel_path: &WorkspaceRelativePath,
    reject_hard_links: bool,
) -> Result<File, WorkspaceError> {
    open_dir_nofollow(root)?;
    let segments: Vec<&str> = rel_path.as_str().split('/').collect();
    let mut current = root.to_path_buf();
    if segments.len() > 1 {
        for dir_seg in &segments[..segments.len() - 1] {
            current.push(dir_seg);
            open_dir_nofollow(&current)?;
        }
    }
    if let Some(leaf) = segments.last() {
        current.push(leaf);
    }
    open_regular_file_nofollow(&current, reject_hard_links)
}

fn atomic_write_and_rename(
    src_file: &mut File,
    dst_path: &Path,
    executable: bool,
    expected_bytes: u64,
) -> Result<(), WorkspaceError> {
    let parent = dst_path
        .parent()
        .ok_or_else(|| WorkspaceError::InvalidRelativePath {
            path: dst_path.display().to_string(),
            reason: "destination path has no parent directory".to_string(),
        })?;
    let file_name = dst_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let seq = ATOMIC_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(
        ".rusted-tmp-{}-{seq}-{file_name}",
        std::process::id()
    ));

    let write_res = (|| -> Result<(), WorkspaceError> {
        let mut tmp_file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)
            .map_err(|source| WorkspaceError::Io {
                operation: "create atomic temp file",
                path: tmp_path.clone(),
                source,
            })?;

        let mut total_written = 0_u64;
        let mut buf = [0_u8; 16 * 1024];
        loop {
            let n = src_file
                .read(&mut buf)
                .map_err(|source| WorkspaceError::Io {
                    operation: "read source file",
                    path: dst_path.to_path_buf(),
                    source,
                })?;
            if n == 0 {
                break;
            }
            if let Some(chunk) = buf.get(..n) {
                tmp_file
                    .write_all(chunk)
                    .map_err(|source| WorkspaceError::Io {
                        operation: "write atomic temp file",
                        path: tmp_path.clone(),
                        source,
                    })?;
                total_written = total_written.saturating_add(n as u64);
            }
        }

        if expected_bytes != u64::MAX && total_written != expected_bytes {
            return Err(WorkspaceError::ToctouDrift {
                expected: format!("{expected_bytes} bytes"),
                actual: format!("{total_written} bytes during atomic write"),
            });
        }

        tmp_file.sync_all().map_err(|source| WorkspaceError::Io {
            operation: "fsync atomic temp file",
            path: tmp_path.clone(),
            source,
        })?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err);
    }

    if let Err(err) = set_sanitized_permissions(&tmp_path, executable) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err);
    }

    std::fs::rename(&tmp_path, dst_path).map_err(|source| {
        let _ = std::fs::remove_file(&tmp_path);
        WorkspaceError::Io {
            operation: "atomic rename",
            path: dst_path.to_path_buf(),
            source,
        }
    })?;

    Ok(())
}

fn open_regular_file_nofollow(
    path: &Path,
    reject_hard_links: bool,
) -> Result<File, WorkspaceError> {
    let link_meta = std::fs::symlink_metadata(path).map_err(|source| WorkspaceError::Io {
        operation: "stat file before open",
        path: path.to_path_buf(),
        source,
    })?;
    if link_meta.file_type().is_symlink() {
        return Err(WorkspaceError::SymlinkEscape {
            path: path.to_path_buf(),
            reason: "symlinks are forbidden".to_string(),
        });
    }
    if !link_meta.file_type().is_file() {
        return Err(WorkspaceError::NonRegularFile {
            path: path.to_path_buf(),
        });
    }

    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    if let Some(o_nofollow) = UNIX_O_NOFOLLOW {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(o_nofollow);
    }

    let file = opts.open(path).map_err(|source| {
        if source.raw_os_error() == Some(40) {
            WorkspaceError::SymlinkEscape {
                path: path.to_path_buf(),
                reason: "O_NOFOLLOW rejected symlink".to_string(),
            }
        } else {
            WorkspaceError::Io {
                operation: "open regular file",
                path: path.to_path_buf(),
                source,
            }
        }
    })?;

    let fd_meta = file.metadata().map_err(|source| WorkspaceError::Io {
        operation: "fstat opened file",
        path: path.to_path_buf(),
        source,
    })?;
    if fd_meta.file_type().is_symlink() || !fd_meta.file_type().is_file() {
        return Err(WorkspaceError::NonRegularFile {
            path: path.to_path_buf(),
        });
    }

    #[cfg(unix)]
    if reject_hard_links {
        use std::os::unix::fs::MetadataExt;
        let nlink = fd_meta.nlink();
        if nlink > 1 {
            return Err(WorkspaceError::HardLinkRejected {
                path: path.to_path_buf(),
                nlink,
            });
        }
    }
    #[cfg(not(unix))]
    let _ = reject_hard_links;

    Ok(file)
}

pub(crate) fn scan_workspace_manifest(
    grant: &WorkspaceGrant,
    root: &Path,
) -> Result<WorkspaceManifest, WorkspaceError> {
    let mut entries = BTreeMap::new();
    let mut file_count = 0_usize;
    let mut total_bytes = 0_u64;

    scan_dir_recursive(
        grant,
        root,
        root,
        &mut entries,
        &mut file_count,
        &mut total_bytes,
    )?;

    Ok(WorkspaceManifest::build(
        grant.task_id.clone(),
        grant.grant_id.clone(),
        entries,
    ))
}

fn scan_dir_recursive(
    grant: &WorkspaceGrant,
    root: &Path,
    current: &Path,
    entries: &mut BTreeMap<WorkspaceRelativePath, WorkspaceManifestEntry>,
    file_count: &mut usize,
    total_bytes: &mut u64,
) -> Result<(), WorkspaceError> {
    open_dir_nofollow(current)?;

    let read_dir = std::fs::read_dir(current).map_err(|source| WorkspaceError::Io {
        operation: "read directory",
        path: current.to_path_buf(),
        source,
    })?;

    let mut child_paths = Vec::new();
    for item in read_dir {
        let entry = item.map_err(|source| WorkspaceError::Io {
            operation: "iterate directory entry",
            path: current.to_path_buf(),
            source,
        })?;
        child_paths.push(entry.path());
    }
    child_paths.sort();

    for child_path in child_paths {
        let meta = std::fs::symlink_metadata(&child_path).map_err(|source| WorkspaceError::Io {
            operation: "stat directory entry",
            path: child_path.clone(),
            source,
        })?;

        if meta.file_type().is_symlink() {
            if grant.limits.reject_external_symlinks {
                return Err(WorkspaceError::SymlinkEscape {
                    path: child_path,
                    reason: "symlinks are rejected by workspace policy".to_string(),
                });
            }
            return Err(WorkspaceError::SymlinkEscape {
                path: child_path,
                reason: "symlinks cannot be staged or copied back".to_string(),
            });
        }

        let rel_os = child_path
            .strip_prefix(root)
            .map_err(|_| WorkspaceError::SymlinkEscape {
                path: child_path.clone(),
                reason: "path escaped workspace root".to_string(),
            })?;
        let rel_path = WorkspaceRelativePath::from_relative_os_path(rel_os)?;

        if meta.file_type().is_dir() {
            // A whole subtree exclusion is a traversal boundary too. Avoid
            // walking Git objects and potentially huge generated dependency trees.
            if grant
                .exclude_globs
                .iter()
                .any(|p| p.strip_suffix("/**") == Some(rel_path.as_str()))
            {
                continue;
            }
            let descend = grant.may_include_descendants(&rel_path);
            if grant.is_path_included(&rel_path) {
                entries.insert(
                    rel_path.clone(),
                    WorkspaceManifestEntry {
                        rel_path,
                        kind: ManifestEntryKind::Directory,
                        size_bytes: 0,
                        sha256: None,
                        executable: false,
                    },
                );
            }
            if descend {
                scan_dir_recursive(grant, root, &child_path, entries, file_count, total_bytes)?;
            }
        } else if meta.file_type().is_file() {
            if !grant.is_path_included(&rel_path) {
                continue;
            }
            if let Some(ext) = rel_path.extension_lowercase()
                && grant.limits.blocked_extensions.contains(&ext)
            {
                return Err(WorkspaceError::BlockedExtension {
                    path: rel_path.to_string(),
                    extension: ext,
                });
            }

            let next_count = file_count.saturating_add(1);
            if next_count > grant.limits.max_files {
                return Err(WorkspaceError::LimitExceeded {
                    limit: "max_files",
                    detail: format!("{next_count} exceeds max_files {}", grant.limits.max_files),
                });
            }

            let mut file = open_regular_file_nofollow(&child_path, grant.limits.reject_hard_links)?;
            let fd_meta = file.metadata().map_err(|source| WorkspaceError::Io {
                operation: "fstat file",
                path: child_path.clone(),
                source,
            })?;
            let size_bytes = fd_meta.len();
            if size_bytes > grant.limits.max_single_file_bytes {
                return Err(WorkspaceError::LimitExceeded {
                    limit: "max_single_file_bytes",
                    detail: format!(
                        "{} ({size_bytes} bytes) exceeds max_single_file_bytes {}",
                        rel_path, grant.limits.max_single_file_bytes
                    ),
                });
            }

            let next_total = total_bytes.saturating_add(size_bytes);
            if next_total > grant.limits.max_total_bytes {
                return Err(WorkspaceError::LimitExceeded {
                    limit: "max_total_bytes",
                    detail: format!(
                        "{next_total} bytes exceeds max_total_bytes {}",
                        grant.limits.max_total_bytes
                    ),
                });
            }

            let digest =
                ContentHash::from_reader(&mut file).map_err(|source| WorkspaceError::Io {
                    operation: "hash file contents",
                    path: child_path.clone(),
                    source,
                })?;

            *file_count = next_count;
            *total_bytes = next_total;

            let executable = is_executable(&fd_meta);
            entries.insert(
                rel_path.clone(),
                WorkspaceManifestEntry {
                    rel_path,
                    kind: ManifestEntryKind::File,
                    size_bytes,
                    sha256: Some(digest),
                    executable,
                },
            );
        } else {
            return Err(WorkspaceError::NonRegularFile { path: child_path });
        }
    }

    Ok(())
}

#[cfg(unix)]
fn is_executable(meta: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    (meta.permissions().mode() & 0o111) != 0
}

#[cfg(not(unix))]
fn is_executable(_meta: &std::fs::Metadata) -> bool {
    false
}

/// Sanitizes file permissions to `0o755` (executable) or `0o644` (non-executable),
/// stripping setuid, setgid, sticky, and world-writable bits.
#[cfg(unix)]
fn set_sanitized_permissions(path: &Path, executable: bool) -> Result<(), WorkspaceError> {
    use std::os::unix::fs::PermissionsExt;
    let mode = if executable { 0o755 } else { 0o644 };
    let perms = std::fs::Permissions::from_mode(mode);
    std::fs::set_permissions(path, perms).map_err(|source| WorkspaceError::Io {
        operation: "set sanitized permissions",
        path: path.to_path_buf(),
        source,
    })
}

#[cfg(not(unix))]
fn set_sanitized_permissions(_path: &Path, _executable: bool) -> Result<(), WorkspaceError> {
    Ok(())
}
