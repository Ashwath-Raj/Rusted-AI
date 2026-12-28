//! Typed contracts for workspace grants, canonical host roots, relative paths,
//! manifests, diffs, and copy-back plans/receipts.

use crate::digest::{ContentHash, Sha256};
use crate::error::WorkspaceError;
use rusted_types::{CONTRACT_SCHEMA_VERSION, TaskId};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Component, Path, PathBuf};

/// Validated identifier for a host workspace grant.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct GrantId(String);

impl GrantId {
    /// Creates a new [`GrantId`], rejecting empty or whitespace-only values.
    pub fn new(raw: impl Into<String>) -> Result<Self, WorkspaceError> {
        let value = raw.into();
        let trimmed = value.trim();
        if trimmed.is_empty() {
            return Err(WorkspaceError::InvalidConfig {
                reason: "grant_id must not be empty".to_string(),
            });
        }
        if trimmed.contains(['/', '\\', '\0']) || trimmed == "." || trimmed == ".." {
            return Err(WorkspaceError::InvalidConfig {
                reason: format!("grant_id '{trimmed}' contains unsafe path characters"),
            });
        }
        Ok(Self(trimmed.to_string()))
    }

    /// Returns the grant identifier as a string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for GrantId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<GrantId> for String {
    fn from(value: GrantId) -> Self {
        value.0
    }
}

impl TryFrom<String> for GrantId {
    type Error = WorkspaceError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

/// Access mode for a granted host workspace (never live-mounted per ADR-0006).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceAccessMode {
    /// Host files are staged read-only into the guest; copy-back is always denied.
    ReadOnly,
    /// Host files are staged into the guest; reviewed changes may be copied back with approval.
    ReadWriteStaged,
}

/// Canonicalized, security-validated host workspace root directory.
///
/// Rejects `/`, `$HOME` root, sensitive credential directories (`~/.ssh`, `~/.gnupg`,
/// `~/.aws`, `~/.kube`, `~/.docker`, `~/.config/gcloud`, `~/.config/gh`, `/etc`, `/root`),
/// non-existent paths, non-directories, and symlinked root paths.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "PathBuf", into = "PathBuf")]
pub struct CanonicalHostDir(PathBuf);

impl CanonicalHostDir {
    /// Validates and canonicalizes a host directory path using `HOME` from the environment.
    pub fn new(raw_path: impl AsRef<Path>) -> Result<Self, WorkspaceError> {
        let home_dir = std::env::var_os("HOME").map(PathBuf::from);
        Self::new_with_home(raw_path.as_ref(), home_dir.as_deref())
    }

    /// Validates and canonicalizes a host directory path with an explicit `home_dir` for testing.
    pub fn new_with_home(raw_path: &Path, home_dir: Option<&Path>) -> Result<Self, WorkspaceError> {
        let link_meta =
            std::fs::symlink_metadata(raw_path).map_err(|source| WorkspaceError::InvalidGrant {
                path: raw_path.to_path_buf(),
                reason: format!("failed to inspect path: {source}"),
            })?;

        if link_meta.file_type().is_symlink() {
            return Err(WorkspaceError::InvalidGrant {
                path: raw_path.to_path_buf(),
                reason: "workspace root must not be a symlink".to_string(),
            });
        }

        if !link_meta.file_type().is_dir() {
            return Err(WorkspaceError::InvalidGrant {
                path: raw_path.to_path_buf(),
                reason: "workspace root must be a directory".to_string(),
            });
        }

        let canonical =
            std::fs::canonicalize(raw_path).map_err(|source| WorkspaceError::InvalidGrant {
                path: raw_path.to_path_buf(),
                reason: format!("failed to canonicalize path: {source}"),
            })?;

        if canonical != raw_path && raw_path.is_absolute() {
            // Check whether any ancestor component of an absolute path was a symlink
            // when the canonicalized path differs from the lexical path.
            let mut prefix = PathBuf::new();
            for comp in raw_path.components() {
                prefix.push(comp);
                if let Ok(meta) = std::fs::symlink_metadata(&prefix)
                    && meta.file_type().is_symlink()
                {
                    return Err(WorkspaceError::InvalidGrant {
                        path: raw_path.to_path_buf(),
                        reason: format!(
                            "workspace root traverses symlink component '{}'",
                            prefix.display()
                        ),
                    });
                }
            }
        }

        Self::validate_canonical_policy(&canonical, home_dir)?;
        Ok(Self(canonical))
    }

    fn validate_canonical_policy(
        canonical: &Path,
        home_dir: Option<&Path>,
    ) -> Result<(), WorkspaceError> {
        // Reject filesystem root `/`.
        if canonical.parent().is_none() || canonical == Path::new("/") {
            return Err(WorkspaceError::InvalidGrant {
                path: canonical.to_path_buf(),
                reason: "filesystem root '/' cannot be granted as a workspace".to_string(),
            });
        }

        // Reject sensitive system roots.
        for forbidden_sys in ["/etc", "/root", "/proc", "/sys", "/dev", "/boot"] {
            let sys_path = Path::new(forbidden_sys);
            if canonical == sys_path || canonical.starts_with(sys_path) {
                return Err(WorkspaceError::InvalidGrant {
                    path: canonical.to_path_buf(),
                    reason: format!(
                        "system directory '{}' cannot be granted as a workspace",
                        sys_path.display()
                    ),
                });
            }
        }

        // Reject any path containing `.ssh` or `.gnupg` or `.aws` anywhere in its components.
        for comp in canonical.components() {
            if let Component::Normal(name) = comp {
                let s = name.to_string_lossy();
                if matches!(s.as_ref(), ".ssh" | ".gnupg" | ".aws" | ".kube" | ".docker") {
                    return Err(WorkspaceError::InvalidGrant {
                        path: canonical.to_path_buf(),
                        reason: format!(
                            "credential directory component '{s}' cannot be granted as a workspace"
                        ),
                    });
                }
            }
        }

        if let Some(home) = home_dir {
            let canonical_home = std::fs::canonicalize(home).unwrap_or_else(|_| home.to_path_buf());
            if canonical == canonical_home {
                return Err(WorkspaceError::InvalidGrant {
                    path: canonical.to_path_buf(),
                    reason: "home directory root ($HOME) cannot be granted as a workspace"
                        .to_string(),
                });
            }

            for cred_rel in [
                ".ssh",
                ".gnupg",
                ".aws",
                ".kube",
                ".docker",
                ".config/gcloud",
                ".config/gh",
                ".mozilla",
                ".config/google-chrome",
                ".config/chromium",
            ] {
                let cred_path = canonical_home.join(cred_rel);
                if canonical == cred_path || canonical.starts_with(&cred_path) {
                    return Err(WorkspaceError::InvalidGrant {
                        path: canonical.to_path_buf(),
                        reason: format!(
                            "credential/profile directory '{}' cannot be granted as a workspace",
                            cred_path.display()
                        ),
                    });
                }
            }
        }

        Ok(())
    }

    /// Returns the validated canonical host directory path.
    #[must_use]
    pub fn as_path(&self) -> &Path {
        &self.0
    }
}

impl From<CanonicalHostDir> for PathBuf {
    fn from(value: CanonicalHostDir) -> Self {
        value.0
    }
}

impl TryFrom<PathBuf> for CanonicalHostDir {
    type Error = WorkspaceError;

    fn try_from(value: PathBuf) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

/// Resource and safety bounds enforced during staging and copy-back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StagingLimits {
    /// Maximum number of regular files allowed in a staged or returned workspace.
    pub max_files: usize,
    /// Maximum cumulative byte size across all files.
    pub max_total_bytes: u64,
    /// Maximum byte size of any individual file.
    pub max_single_file_bytes: u64,
    /// Whether symlinks are rejected (always `true` in baseline security policy).
    pub reject_external_symlinks: bool,
    /// Whether hard-linked regular files (`nlink > 1`) are rejected (default `true`).
    #[serde(default = "default_true")]
    pub reject_hard_links: bool,
    /// Lowercase file extensions (without leading `.`) to reject during staging/copy-back.
    #[serde(default)]
    pub blocked_extensions: BTreeSet<String>,
}

const fn default_true() -> bool {
    true
}

impl Default for StagingLimits {
    fn default() -> Self {
        Self {
            max_files: 10_000,
            max_total_bytes: 256 * 1024 * 1024,
            max_single_file_bytes: 32 * 1024 * 1024,
            reject_external_symlinks: true,
            reject_hard_links: true,
            blocked_extensions: BTreeSet::new(),
        }
    }
}

/// Task-scoped host workspace grant owned by the Rust policy/broker layer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceGrant {
    /// Unique identifier for this grant.
    pub grant_id: GrantId,
    /// Task identifier that owns this grant.
    pub task_id: TaskId,
    /// Canonicalized, validated host workspace directory.
    pub canonical_host_root: CanonicalHostDir,
    /// Read-only or staged read-write access mode.
    pub mode: WorkspaceAccessMode,
    /// Optional glob patterns restricting which relative paths are included (empty = all).
    #[serde(default)]
    pub include_globs: Vec<String>,
    /// Optional glob patterns excluding matching relative paths.
    #[serde(default)]
    pub exclude_globs: Vec<String>,
    /// Bounded file-count, byte-size, and symlink/extension limits.
    #[serde(default)]
    pub limits: StagingLimits,
}

impl WorkspaceGrant {
    /// Returns `true` if `rel_path` passes `include_globs` and `exclude_globs`.
    #[must_use]
    pub fn is_path_included(&self, rel_path: &WorkspaceRelativePath) -> bool {
        let path_str = rel_path.as_str();
        let included = if self.include_globs.is_empty() {
            true
        } else {
            self.include_globs
                .iter()
                .any(|pat| matches_glob(pat, path_str))
        };
        if !included {
            return false;
        }
        !self
            .exclude_globs
            .iter()
            .any(|pat| match_path(pat, path_str, Rule::Exclude))
    }

    /// Only descend when the literal part of an allowlist entry could reach
    /// this directory. A leading wildcard must keep all subtrees in play.
    pub(crate) fn may_include_descendants(&self, dir: &WorkspaceRelativePath) -> bool {
        let dir = dir.as_str();
        self.include_globs.is_empty()
            || self.include_globs.iter().any(|glob| {
                let prefix = &glob[..glob.find(['*', '?']).unwrap_or(glob.len())];
                prefix.strip_prefix(dir).is_some_and(|s| s.starts_with('/'))
                    || prefix.len() < glob.len() && dir.starts_with(prefix)
            })
    }
}

/// Normalized, traversal-free relative path inside a workspace.
///
/// Rejects empty paths, leading `/`, trailing `/`, `..`, `.` segments,
/// backslashes `\`, and NUL bytes `\0`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct WorkspaceRelativePath(String);

impl WorkspaceRelativePath {
    /// Validates and normalizes a relative workspace path.
    pub fn new(raw: impl AsRef<str>) -> Result<Self, WorkspaceError> {
        let s = raw.as_ref();
        if s.is_empty() {
            return Err(WorkspaceError::InvalidRelativePath {
                path: s.to_string(),
                reason: "relative path must not be empty".to_string(),
            });
        }
        if s.contains('\0') {
            return Err(WorkspaceError::InvalidRelativePath {
                path: s.to_string(),
                reason: "relative path must not contain NUL bytes".to_string(),
            });
        }
        if s.contains('\\') {
            return Err(WorkspaceError::InvalidRelativePath {
                path: s.to_string(),
                reason: "relative path must use '/' separators, not '\\'".to_string(),
            });
        }
        if s.starts_with('/') {
            return Err(WorkspaceError::InvalidRelativePath {
                path: s.to_string(),
                reason: "relative path must not start with '/'".to_string(),
            });
        }
        if s.ends_with('/') {
            return Err(WorkspaceError::InvalidRelativePath {
                path: s.to_string(),
                reason: "relative path must not end with '/'".to_string(),
            });
        }

        let mut segments = Vec::new();
        for seg in s.split('/') {
            if seg.is_empty() {
                return Err(WorkspaceError::InvalidRelativePath {
                    path: s.to_string(),
                    reason: "relative path must not contain empty '//' segments".to_string(),
                });
            }
            if seg == "." || seg == ".." {
                return Err(WorkspaceError::InvalidRelativePath {
                    path: s.to_string(),
                    reason: format!("relative path must not contain '{seg}' segment"),
                });
            }
            segments.push(seg);
        }

        Ok(Self(segments.join("/")))
    }

    /// Converts a [`Path`] relative to a workspace root into a [`WorkspaceRelativePath`].
    pub fn from_relative_os_path(path: &Path) -> Result<Self, WorkspaceError> {
        let mut parts = Vec::new();
        for comp in path.components() {
            match comp {
                Component::Normal(os) => {
                    let s = os
                        .to_str()
                        .ok_or_else(|| WorkspaceError::InvalidRelativePath {
                            path: path.display().to_string(),
                            reason: "path contains non-UTF-8 characters".to_string(),
                        })?;
                    parts.push(s);
                }
                Component::CurDir => {
                    return Err(WorkspaceError::InvalidRelativePath {
                        path: path.display().to_string(),
                        reason: "relative path must not contain '.'".to_string(),
                    });
                }
                Component::ParentDir => {
                    return Err(WorkspaceError::InvalidRelativePath {
                        path: path.display().to_string(),
                        reason: "relative path must not contain '..'".to_string(),
                    });
                }
                Component::RootDir | Component::Prefix(_) => {
                    return Err(WorkspaceError::InvalidRelativePath {
                        path: path.display().to_string(),
                        reason: "relative path must not be absolute".to_string(),
                    });
                }
            }
        }
        Self::new(parts.join("/"))
    }

    /// Returns the normalized forward-slash-separated relative path string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Safely joins this validated relative path onto `root`.
    #[must_use]
    pub fn join_onto(&self, root: &Path) -> PathBuf {
        let mut out = root.to_path_buf();
        for seg in self.0.split('/') {
            out.push(seg);
        }
        out
    }

    /// Returns the lowercase file extension (without leading `.`), if any.
    #[must_use]
    pub fn extension_lowercase(&self) -> Option<String> {
        Path::new(&self.0)
            .extension()
            .and_then(|ext| ext.to_str())
            .map(|ext| ext.to_ascii_lowercase())
    }
}

impl fmt::Display for WorkspaceRelativePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<WorkspaceRelativePath> for String {
    fn from(value: WorkspaceRelativePath) -> Self {
        value.0
    }
}

impl TryFrom<String> for WorkspaceRelativePath {
    type Error = WorkspaceError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

/// Kind of entry recorded in a [`WorkspaceManifest`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ManifestEntryKind {
    /// Regular file with SHA-256 digest.
    File,
    /// Subdirectory (no byte digest).
    Directory,
}

/// Single file or directory entry inside a [`WorkspaceManifest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceManifestEntry {
    /// Normalized relative path within the workspace.
    pub rel_path: WorkspaceRelativePath,
    /// Entry kind (`File` or `Directory`).
    pub kind: ManifestEntryKind,
    /// Byte length (`0` for directories).
    pub size_bytes: u64,
    /// SHA-256 digest (`Some` for `File`, `None` for `Directory`).
    pub sha256: Option<ContentHash>,
    /// Whether the executable bit was set on Unix.
    pub executable: bool,
}

/// Deterministic cryptographic manifest of a workspace snapshot or returned directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceManifest {
    /// Contract schema version.
    pub schema_version: u32,
    /// Task identifier owning this manifest.
    pub task_id: TaskId,
    /// Grant identifier owning this manifest.
    pub grant_id: GrantId,
    /// Sorted map of relative paths to manifest entries.
    pub entries: BTreeMap<WorkspaceRelativePath, WorkspaceManifestEntry>,
    /// Cumulative byte count of all regular files.
    pub total_bytes: u64,
    /// Deterministic SHA-256 digest over the manifest contents.
    pub manifest_hash: ContentHash,
}

impl WorkspaceManifest {
    /// Builds a [`WorkspaceManifest`] and computes its deterministic `manifest_hash`.
    #[must_use]
    pub fn build(
        task_id: TaskId,
        grant_id: GrantId,
        entries: BTreeMap<WorkspaceRelativePath, WorkspaceManifestEntry>,
    ) -> Self {
        let total_bytes = entries
            .values()
            .filter(|e| e.kind == ManifestEntryKind::File)
            .fold(0_u64, |acc, e| acc.saturating_add(e.size_bytes));
        let manifest_hash =
            Self::compute_hash(CONTRACT_SCHEMA_VERSION, &task_id, &grant_id, &entries);
        Self {
            schema_version: CONTRACT_SCHEMA_VERSION,
            task_id,
            grant_id,
            entries,
            total_bytes,
            manifest_hash,
        }
    }

    /// Verifies that `total_bytes`, entry invariants, and `manifest_hash` are internally consistent.
    pub fn verify_integrity(&self) -> Result<(), WorkspaceError> {
        if self.schema_version != CONTRACT_SCHEMA_VERSION {
            return Err(WorkspaceError::ManifestIntegrity {
                reason: format!(
                    "unsupported manifest schema_version {} (expected {CONTRACT_SCHEMA_VERSION})",
                    self.schema_version
                ),
            });
        }
        let mut computed_bytes = 0_u64;
        for (key, entry) in &self.entries {
            if key != &entry.rel_path {
                return Err(WorkspaceError::ManifestIntegrity {
                    reason: format!(
                        "manifest key '{}' does not match entry rel_path '{}'",
                        key, entry.rel_path
                    ),
                });
            }
            match entry.kind {
                ManifestEntryKind::File => {
                    if entry.sha256.is_none() {
                        return Err(WorkspaceError::ManifestIntegrity {
                            reason: format!("file entry '{}' is missing sha256 digest", key),
                        });
                    }
                    computed_bytes = computed_bytes.saturating_add(entry.size_bytes);
                }
                ManifestEntryKind::Directory => {
                    if entry.sha256.is_some() || entry.size_bytes != 0 {
                        return Err(WorkspaceError::ManifestIntegrity {
                            reason: format!(
                                "directory entry '{}' must have zero size and no sha256",
                                key
                            ),
                        });
                    }
                }
            }
        }
        if computed_bytes != self.total_bytes {
            return Err(WorkspaceError::ManifestIntegrity {
                reason: format!(
                    "manifest total_bytes {} does not match sum of file sizes {}",
                    self.total_bytes, computed_bytes
                ),
            });
        }
        let expected_hash = Self::compute_hash(
            self.schema_version,
            &self.task_id,
            &self.grant_id,
            &self.entries,
        );
        if expected_hash != self.manifest_hash {
            return Err(WorkspaceError::ManifestIntegrity {
                reason: format!(
                    "manifest_hash {} does not match computed hash {}",
                    self.manifest_hash, expected_hash
                ),
            });
        }
        Ok(())
    }

    /// Computes a deterministic SHA-256 digest over canonical manifest fields.
    #[must_use]
    pub fn compute_hash(
        schema_version: u32,
        task_id: &TaskId,
        grant_id: &GrantId,
        entries: &BTreeMap<WorkspaceRelativePath, WorkspaceManifestEntry>,
    ) -> ContentHash {
        let mut hasher = Sha256::new();
        hasher.update(b"rusted-workspace-manifest-v1\0");
        hasher.update(&schema_version.to_be_bytes());
        hasher.update(task_id.as_str().as_bytes());
        hasher.update(b"\0");
        hasher.update(grant_id.as_str().as_bytes());
        hasher.update(b"\0");
        for (path, entry) in entries {
            hasher.update(path.as_str().as_bytes());
            hasher.update(b"\0");
            let kind_tag = match entry.kind {
                ManifestEntryKind::File => b"F",
                ManifestEntryKind::Directory => b"D",
            };
            hasher.update(kind_tag);
            hasher.update(&entry.size_bytes.to_be_bytes());
            hasher.update(&[u8::from(entry.executable)]);
            if let Some(ref digest) = entry.sha256 {
                hasher.update(digest.as_str().as_bytes());
            }
            hasher.update(b"\n");
        }
        ContentHash::from_digest(hasher.finalize())
    }
}

/// Pair of base and staged/returned entries for a modified file or directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModifiedEntry {
    /// Relative path of the modified entry.
    pub rel_path: WorkspaceRelativePath,
    /// Entry in the base manifest.
    pub base: WorkspaceManifestEntry,
    /// Entry in the staged/returned manifest.
    pub staged: WorkspaceManifestEntry,
}

/// Path rejected during diffing or validation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RejectedPath {
    /// Offending raw path string.
    pub raw_path: String,
    /// Reason the path was rejected.
    pub reason: String,
}

/// Diff between a base workspace manifest and a staged/returned directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceDiff {
    /// Newly added entries in the returned workspace.
    pub added: Vec<WorkspaceManifestEntry>,
    /// Modified entries whose digest, size, kind, or executable bit changed.
    pub modified: Vec<ModifiedEntry>,
    /// Paths present in the base manifest that are absent in the returned workspace.
    pub removed: Vec<WorkspaceRelativePath>,
    /// Paths rejected during inspection (empty on clean validation).
    pub rejected_paths: Vec<RejectedPath>,
}

/// Result of staging a host workspace into a task-scoped staging directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StagedWorkspace {
    /// Task identifier owning this staged snapshot.
    pub task_id: TaskId,
    /// Grant identifier used to create this snapshot.
    pub grant_id: GrantId,
    /// Host path to the task-scoped staging directory.
    pub staging_root: PathBuf,
    /// Base manifest recorded at staging time for TOCTOU verification.
    pub base_manifest: WorkspaceManifest,
}

/// Approved plan describing which returned files will be copied back to the host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CopyBackPlan {
    /// Task identifier owning the copy-back.
    pub task_id: TaskId,
    /// Grant identifier authorizing the host root.
    pub grant_id: GrantId,
    /// Base manifest hash captured at staging time (re-checked against live host for TOCTOU).
    pub base_manifest_hash: ContentHash,
    /// Returned manifest hash captured when the diff was prepared.
    pub returned_manifest_hash: ContentHash,
    /// Selected relative paths to write back to the host workspace.
    pub selected_paths: Vec<WorkspaceRelativePath>,
}

/// Diff and suggested plan produced before human approval of copy-back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CopyBackProposal {
    /// Computed diff between base manifest and returned directory.
    pub diff: WorkspaceDiff,
    /// Manifest of the returned directory.
    pub returned_manifest: WorkspaceManifest,
    /// Suggested copy-back plan covering all added and modified files.
    pub suggested_plan: CopyBackPlan,
}

/// Auditable receipt returned after an approved atomic copy-back completes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CopyBackReceipt {
    /// Task identifier owning the copy-back.
    pub task_id: TaskId,
    /// Grant identifier used for copy-back.
    pub grant_id: GrantId,
    /// Relative paths atomically written to the host workspace.
    pub applied_files: Vec<WorkspaceRelativePath>,
    /// Backup directory preserving pre-overwrite host files, if any were overwritten.
    pub backup_dir: Option<PathBuf>,
    /// Re-computed live host manifest hash after copy-back completed.
    pub new_host_manifest_hash: ContentHash,
}

/// Simple deterministic glob matcher supporting `*`, `?`, and `**`. The
/// optional directory prefix in **/ must end on a path component boundary.
fn matches_glob(pattern: &str, text: &str) -> bool {
    match_path(pattern, text, Rule::Include)
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum Rule {
    Include,
    Exclude,
}

fn match_path(pattern: &str, text: &str, rule: Rule) -> bool {
    let Some(start) = pattern.find(['*', '?']) else {
        return text == pattern;
    };
    let (literal, rest) = pattern.split_at(start);
    let Some(suffix) = text.strip_prefix(literal) else {
        return false;
    };
    // The default exclusions are literal subtrees. Avoid allocating for them.
    if rest == "**" {
        return true;
    }
    if let Some(tail) = rest.strip_prefix("**/")
        && !tail.contains(['*', '?'])
    {
        return suffix.strip_suffix(tail).is_some_and(|head| {
            rule == Rule::Exclude
                || head.ends_with('/')
                || head.is_empty() && (literal.is_empty() || literal.ends_with('/'))
        });
    }

    // reachable[i] means the pattern consumed so far can match the first i
    // Unicode scalars. One row is enough. No stack recursion or backtracking.
    let path: Vec<_> = suffix.chars().collect();
    let mut reachable = vec![false; path.len() + 1];
    reachable[0] = true;
    let mut tokens = rest.chars().peekable();
    let mut boundary = literal.is_empty() || literal.ends_with('/');
    while let Some(token) = tokens.next() {
        if token == '*' && tokens.next_if_eq(&'*').is_some() {
            // Before V2, **/ could also consume a partial filename. Retain
            // those denials so existing exclusions can never grant new access.
            let directory =
                (boundary || rule == Rule::Exclude) && tokens.next_if_eq(&'/').is_some();
            let mut any = false;
            for (i, &ch) in path.iter().enumerate() {
                any |= reachable[i];
                reachable[i + 1] |= any && (!directory || rule == Rule::Exclude || ch == '/');
            }
            boundary = directory;
        } else if token == '*' {
            for (i, &ch) in path.iter().enumerate() {
                reachable[i + 1] |= reachable[i] && ch != '/';
            }
            boundary = false;
        } else {
            for (i, &ch) in path.iter().enumerate().rev() {
                reachable[i + 1] =
                    reachable[i] && if token == '?' { ch != '/' } else { ch == token };
            }
            reachable[0] = false;
            boundary = token == '/';
        }
    }
    reachable[path.len()]
}

#[cfg(test)]
mod scope_tests {
    use super::*;

    #[test]
    fn fr_011_recursive_includes_require_a_full_component_and_exclusions_stay_conservative() {
        for path in ["README.md", "docs/README.md", "a/b/README.md"] {
            assert!(matches_glob("**/README.md", path));
        }
        for path in ["private-README.md", "docs/otherREADME.md"] {
            assert!(!matches_glob("**/README.md", path));
            assert!(match_path("**/README.md", path, Rule::Exclude));
        }
        assert!(matches_glob("app/**/src/?*.rs", "app/src/é.rs"));
        assert!(matches_glob("app/**/src/?*.rs", "app/foo/bar/src/lib.rs"));
        assert!(!matches_glob("app/**/src/?*.rs", "app/foo-src/lib.rs"));
        assert!(!matches_glob("app/**/src/?*.rs", "app/src/.rs"));
        assert!(!matches_glob("*.rs", "src/lib.rs"));
        assert!(matches_glob("src/**", "src/lib.rs"));
        assert!(!matches_glob("src/**", "src2/lib.rs"));
        assert!(!matches_glob("dir?name", "dir/name"));
        assert!(matches_glob("file-?.md", "file-私.md"));
        assert!(!matches_glob("log**/week", "logweek"));
        assert!(matches_glob("log**/week", "logs/week"));
    }

    #[test]
    fn repeated_wildcards_remain_bounded_on_a_missing_suffix() {
        let pattern = format!("{}z", "*a".repeat(80));
        let text = "a".repeat(180);
        assert!(!matches_glob(&pattern, &text));
        assert!(matches_glob(&pattern, &format!("{text}z")));
    }
}
