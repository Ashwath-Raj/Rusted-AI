//! Bounded project snapshots, ZIP inspection and exact-context patch dry runs.
//! Untrusted filenames never become filesystem paths until the entire tree passes.
//! The host workspace can only be updated via the broker's reviewed copy-back.

mod archive;
mod changes;
mod git;
pub use changes::{Incoming, grant_identity, manifest_identity};
mod patch;
mod vault;

use crate::{
    ContentHash, ManifestEntryKind, WorkspaceGrant, WorkspaceManifest, WorkspaceRelativePath,
    broker,
};
use rusted_types::privacy::sensitive;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::Path;
use thiserror::Error;
pub use vault::{ProjectVault, Stage};

use rusted_types::project::limits::MAX_DEPTH;
pub use rusted_types::project::limits::{MAX_FILES, MAX_PACKAGE_BYTES, MAX_TREE_BYTES};
const MAX_PATH: usize = 320;

/// Errors are suitable for operator display without including file contents.
#[derive(Debug, Error)]
pub enum ProjectError {
    /// Package, path or content violates a safety invariant.
    #[error("{0}")]
    Invalid(&'static str),
    /// A change does not apply cleanly against the expected revision.
    #[error(
        "The patch conflicts with the current checkpoint. Request a new diff against this revision."
    )]
    Conflict,
    /// Local project store failure, including volume exhaustion.
    #[error("Project storage failed. Check free space and file permissions.")]
    Storage(#[from] std::io::Error),
    /// Invalid or unsupported ZIP.
    #[error("The ZIP is incomplete or uses an unsupported format.")]
    Archive(#[from] zip::result::ZipError),
    /// The configured grant or returned files were rejected.
    #[error("The workspace failed validation. Check the grant, file types and size limits.")]
    Workspace(#[from] crate::WorkspaceError),
}

use ProjectError::{Conflict, Invalid};
type Result<T> = std::result::Result<T, ProjectError>;

/// A validated set of regular files. Never includes Git metadata or browser state.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct SourceTree(BTreeMap<String, Vec<u8>>);

/// A compact description of an exact file change.
#[derive(Debug, PartialEq, Eq)]
pub struct FileChange {
    /// Validated path.
    pub path: String,
    /// Digest before this change, absent for an addition.
    pub before: Option<String>,
    /// Digest after this change, absent for a deletion.
    pub after: Option<String>,
}

/// SHA-256 in the same lowercase hex format as guest file receipts.
#[must_use]
pub fn digest(bytes: &[u8]) -> String {
    ContentHash::from_bytes(bytes).as_str()[crate::SHA256_PREFIX.len()..].to_owned()
}

/// Only safe relative, non-credential project files are eligible, including
/// for directly supplied files, patch paths and project references.
pub fn check_path(path: &str) -> Result<()> {
    if path.len() > MAX_PATH
        || path.split('/').count() > MAX_DEPTH
        || path.contains(':')
        || path.chars().any(|c| {
            c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        || WorkspaceRelativePath::new(path).is_err()
        || sensitive(path)
    {
        return Err(Invalid(
            "Unsafe project path, excessive nesting or misleading filename.",
        ));
    }
    for segment in path.split('/') {
        let lower = segment.to_ascii_lowercase();
        if segment.trim() != segment
            || segment.ends_with('.')
            || segment.len() > 200
            || matches!(
                lower.as_str(),
                ".git"
                    | ".hg"
                    | ".svn"
                    | ".ssh"
                    | ".gnupg"
                    | ".aws"
                    | ".kube"
                    | ".docker"
                    | ".config"
                    | "node_modules"
                    | "__pycache__"
                    | ".venv"
                    | "id_rsa"
                    | "id_ed25519"
                    | ".netrc"
                    | ".git-credentials"
                    | ".npmrc"
                    | ".pypirc"
                    | "credentials.json"
                    | "cookies"
                    | "cookies.sqlite"
                    | "login data"
                    | "logins.json"
                    | ".env"
                    | ".gitmodules"
            )
            || lower.starts_with(".env.")
                && !matches!(lower.as_str(), ".env.example" | ".env.sample")
            || [
                ".pem",
                ".key",
                ".pfx",
                ".p12",
                ".kdbx",
                ".exe",
                ".dll",
                ".so",
                ".dylib",
                ".deb",
                ".msi",
                ".bin",
                ".class",
                ".jar",
                ".part",
                ".crdownload",
                ".download",
            ]
            .iter()
            .any(|ext| lower.ends_with(ext))
        {
            return Err(Invalid(
                "A project path contains private data, executable content or an excluded directory.",
            ));
        }
    }
    Ok(())
}

/// Screen each file, including binary signatures disguised by an extension.
pub fn check_payload(path: &str, data: &[u8]) -> Result<()> {
    check_path(path)?;
    if data.len() > MAX_TREE_BYTES {
        return Err(Invalid("A file exceeds the project size limit."));
    }
    if [
        b"\x7fELF".as_slice(),
        b"MZ",
        b"PK\x03\x04",
        b"PK\x05\x06",
        b"\x1f\x8b",
        b"7z\xbc\xaf",
        b"Rar!",
    ]
    .iter()
    .any(|sig| data.starts_with(sig))
    {
        return Err(Invalid(
            "Nested archives and compiled executables are refused.",
        ));
    }
    if let Ok(text) = std::str::from_utf8(data)
        && !text.contains('\0')
    {
        if sensitive(text) {
            return Err(Invalid(
                "Possible secret in supplied content. Remove it and try again.",
            ));
        }
        return Ok(());
    }
    let name = path.to_ascii_lowercase();
    let allowed = name.ends_with(".png") && data.starts_with(b"\x89PNG\r\n\x1a\n")
        || (name.ends_with(".jpeg") || name.ends_with(".jpg")) && data.starts_with(b"\xff\xd8\xff")
        || name.ends_with(".webp") && data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WEBP")
        || name.ends_with(".gif") && data.starts_with(b"GIF8")
        || name.ends_with(".ico") && data.starts_with(b"\0\0\x01\0")
        || name.ends_with(".woff2") && data.starts_with(b"wOF2")
        || name.ends_with(".woff") && data.starts_with(b"wOFF")
        || name.ends_with(".pdf") && data.starts_with(b"%PDF-");
    if !allowed || sensitive(&String::from_utf8_lossy(data)) {
        return Err(Invalid(
            "Unknown binary, invalid file signature or private material.",
        ));
    }
    Ok(())
}

impl SourceTree {
    /// Check all members before making the first staging file.
    pub fn validated(files: BTreeMap<String, Vec<u8>>) -> Result<Self> {
        if files.len() > MAX_FILES || files.values().map(Vec::len).sum::<usize>() > MAX_TREE_BYTES {
            return Err(Invalid(
                "The project exceeds 256 files or 2 MiB of expanded data.",
            ));
        }
        let mut names = BTreeSet::new();
        for (path, bytes) in &files {
            check_payload(path, bytes)?;
            let lower = path.to_lowercase();
            if !names.insert(lower) {
                return Err(Invalid("Conflicting names in the project."));
            }
        }
        for path in &names {
            if path
                .match_indices('/')
                .any(|(i, _)| names.contains(&path[..i]))
            {
                return Err(Invalid("A file name is also used as a directory."));
            }
        }
        Ok(Self(files))
    }

    /// Inspect an existing grant without writing to it. Hash again after opening
    /// each source to detect changes between the manifest and the snapshot.
    pub fn from_grant(grant: &WorkspaceGrant) -> Result<(Self, WorkspaceManifest)> {
        let root = grant.canonical_host_root.as_path();
        let manifest = broker::scan_workspace_manifest(grant, root)?;
        if manifest.total_bytes > MAX_TREE_BYTES as u64 {
            return Err(Invalid(
                "Select a smaller workspace or narrow the grant to 2 MiB.",
            ));
        }
        let mut files = BTreeMap::new();
        for (rel, item) in &manifest.entries {
            if item.kind == ManifestEntryKind::File {
                check_path(rel.as_str())?;
                let mut bytes = Vec::new();
                broker::open_regular_file_confined(root, rel, true)?
                    .take(item.size_bytes + 1)
                    .read_to_end(&mut bytes)?;
                if bytes.len() as u64 != item.size_bytes
                    || Some(ContentHash::from_bytes(&bytes)) != item.sha256
                {
                    return Err(Conflict);
                }
                files.insert(rel.to_string(), bytes);
            }
        }
        Ok((Self::validated(files)?, manifest))
    }

    /// Inspect Git identity without loading repository configuration, hooks,
    /// credentials, objects or invoking a host process. Worktrees using gitfiles
    /// (outside the grant) fall back to the independent tree digest.
    #[must_use]
    pub fn git_identity(grant: &WorkspaceGrant) -> Option<(String, String)> {
        let read = |path: &str| -> Option<String> {
            let rel = WorkspaceRelativePath::new(path).ok()?;
            let mut text = String::new();
            broker::open_regular_file_confined(grant.canonical_host_root.as_path(), &rel, true)
                .ok()?
                .take(512)
                .read_to_string(&mut text)
                .ok()?;
            Some(text.trim().to_owned())
        };
        let head = read(".git/HEAD")?;
        let (branch, commit) = if let Some(name) = head.strip_prefix("ref: refs/heads/") {
            if name.len() > 160
                || !name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_./".contains(c))
                || sensitive(name)
            {
                return None;
            }
            let commit = read(&format!(".git/refs/heads/{name}"))
                .or_else(|| git::packed_ref(grant, name))?;
            (name.to_owned(), commit)
        } else {
            ("detached".to_owned(), head)
        };
        (matches!(commit.len(), 40 | 64) && commit.bytes().all(|c| c.is_ascii_hexdigit()))
            .then_some((branch, commit))
    }

    /// Stable identity independent of timestamps and ZIP compression.
    #[must_use]
    pub fn identity(&self) -> String {
        let mut state = crate::Sha256::new();
        for (name, bytes) in &self.0 {
            state.update(&(name.len() as u64).to_be_bytes());
            state.update(name.as_bytes());
            state.update(&(bytes.len() as u64).to_be_bytes());
            state.update(bytes);
        }
        ContentHash::from_digest(state.finalize()).as_str()[crate::SHA256_PREFIX.len()..].to_owned()
    }

    /// Direct read access to validated contents.
    #[must_use]
    pub fn files(&self) -> &BTreeMap<String, Vec<u8>> {
        &self.0
    }

    /// Project guides, build declarations and scripts requiring inspection.
    #[must_use]
    pub fn inspection_paths(&self) -> Vec<String> {
        self.0
            .iter()
            .filter_map(|(name, data)| {
                let file = name.rsplit('/').next()?.to_ascii_lowercase();
                (matches!(
                    file.as_str(),
                    "agents.md"
                        | "readme"
                        | "readme.md"
                        | "contributing.md"
                        | "cargo.toml"
                        | "cargo.lock"
                        | "package.json"
                        | "package-lock.json"
                        | "pyproject.toml"
                        | "requirements.txt"
                        | "go.mod"
                        | "makefile"
                        | "cmakelists.txt"
                        | "build.rs"
                        | "dockerfile"
                ) || file.ends_with(".sh")
                    || data.starts_with(b"#!"))
                .then(|| name.clone())
            })
            .collect()
    }

    /// Dry-run a base, changes-only ZIP or complete replacement. Existing files
    /// are preserved by default. Replacing the whole tree is a separate decision.
    pub fn overlay(&self, incoming: Self, replace: bool) -> Result<Self> {
        if incoming.0.is_empty() {
            return Err(Invalid("No project files were supplied."));
        }
        if replace {
            return Ok(incoming);
        }
        let mut files = self.0.clone();
        files.extend(incoming.0);
        Self::validated(files)
    }

    /// Compare full content, including additions and removed files.
    #[must_use]
    pub fn changes(&self, after: &Self) -> Vec<FileChange> {
        self.0
            .keys()
            .chain(after.0.keys())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .filter_map(|path| {
                let old = self.0.get(path);
                let new = after.0.get(path);
                (old != new).then(|| FileChange {
                    path: path.clone(),
                    before: old.map(|b| digest(b)),
                    after: new.map(|b| digest(b)),
                })
            })
            .collect()
    }

    /// Restrict additions, removals and edits alike to the current grant.
    pub fn check_scope(&self, grant: &WorkspaceGrant) -> Result<()> {
        for path in self.0.keys() {
            if !grant.is_path_included(&WorkspaceRelativePath::new(path)?) {
                return Err(Invalid(
                    "The proposed change is outside the workspace grant.",
                ));
            }
        }
        Ok(())
    }
}

/// Confirm an attachment name is a single regular file (no partial download).
pub fn check_filename(name: &str) -> Result<()> {
    check_path(name)?;
    if Path::new(name).file_name().and_then(|s| s.to_str()) != Some(name) {
        return Err(Invalid("An attachment must have a single filename."));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
