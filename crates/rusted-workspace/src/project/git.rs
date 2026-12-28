//! Read-only Git metadata inside a grant. Never invoke Git, read a repository
//! config or traverse object storage, worktree links, alternates or hooks.
//! Format reference: https://git-scm.com/docs/gitformat-index
use super::*;
use rusted_types::project::{GitIndex, WorktreeStatus};
use sha2::Digest;

const MAX_INDEX: usize = 2 * 1024 * 1024;
const MAX_ENTRIES: usize = 4096;

fn metadata(grant: &WorkspaceGrant, path: &str, max: usize) -> Option<Vec<u8>> {
    let rel = WorkspaceRelativePath::new(path).ok()?;
    let mut data = Vec::new();
    broker::open_regular_file_confined(grant.canonical_host_root.as_path(), &rel, true)
        .ok()?
        .take(max as u64 + 1)
        .read_to_end(&mut data)
        .ok()?;
    (data.len() <= max).then_some(data)
}

pub(super) fn packed_ref(grant: &WorkspaceGrant, name: &str) -> Option<String> {
    let data = metadata(grant, ".git/packed-refs", 512 * 1024)?;
    let key = format!("refs/heads/{name}");
    let mut matches = std::str::from_utf8(&data)
        .ok()?
        .lines()
        .filter_map(|s| s.split_once(' '))
        .filter(|(_, reference)| *reference == key);
    let (id, _) = matches.next()?;
    matches.next().is_none().then(|| id.to_owned())
}

fn take<'a>(bytes: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
    let (left, right) = bytes.split_at_checked(n)?;
    *bytes = right;
    Some(left)
}

fn uint(bytes: &mut &[u8]) -> Option<u32> {
    Some(u32::from_be_bytes(take(bytes, 4)?.try_into().ok()?))
}

fn word(bytes: &mut &[u8]) -> Option<u16> {
    Some(u16::from_be_bytes(take(bytes, 2)?.try_into().ok()?))
}

// Version 4 encodes the number of trailing bytes to replace in the last
// path. The count cannot exceed a valid previous path length.
fn replace_count(bytes: &mut &[u8]) -> Option<usize> {
    let mut n = 0usize;
    loop {
        let b = take(bytes, 1)?[0];
        n = n * 128 + usize::from(b & 0x7f);
        if n > MAX_PATH {
            return None;
        }
        if b < 128 {
            return Some(n);
        }
        n += 1;
    }
}

fn entry_path(
    bytes: &mut &[u8],
    version: u32,
    start: usize,
    len: usize,
    path: &mut Vec<u8>,
) -> Option<()> {
    if !(1..=MAX_PATH).contains(&len) {
        return None;
    }
    if version == 4 {
        path.truncate(path.len().checked_sub(replace_count(bytes)?)?);
    } else {
        path.clear();
    }
    path.extend_from_slice(take(bytes, len.checked_sub(path.len())?)?);
    let padding = if version == 4 {
        1
    } else {
        8 - (start - bytes.len()) % 8
    };
    if path.contains(&0) || take(bytes, padding)?.iter().any(|b| *b != 0) {
        return None;
    }
    Some(())
}

fn index_body(bytes: &[u8]) -> Option<(&[u8], usize)> {
    let (body, expected) = bytes.split_at_checked(bytes.len().checked_sub(20)?)?;
    if sha1::Sha1::digest(body)[..] == *expected {
        return Some((body, 20));
    }
    let (body, expected) = bytes.split_at_checked(bytes.len().checked_sub(32)?)?;
    (sha2::Sha256::digest(body)[..] == *expected).then_some((body, 32))
}

fn parse(bytes: &[u8], included: impl Fn(&WorkspaceRelativePath) -> bool) -> Option<GitIndex> {
    if bytes.len() > MAX_INDEX {
        return None;
    }
    let (mut data, width) = index_body(bytes)?;
    if take(&mut data, 4)? != b"DIRC" {
        return None;
    }
    let version = uint(&mut data)?;
    let n = uint(&mut data)? as usize;
    if !(2..=4).contains(&version) || n > MAX_ENTRIES {
        return None;
    }
    let mut blobs = BTreeMap::new();
    let mut executable = BTreeSet::new();
    let mut previous = Vec::new();
    for _ in 0..n {
        let start = data.len();
        take(&mut data, 24)?;
        let mode = uint(&mut data)?;
        take(&mut data, 12)?;
        let id = take(&mut data, width)?;
        let flags = word(&mut data)?;
        // Unsupported index states (conflicts, sparse and intent-to-add)
        // remain unknown. Do not report a deceptively clean comparison.
        if flags & 0x3000 != 0 || flags & 0x4000 != 0 && (version == 2 || word(&mut data)? != 0) {
            return None;
        }
        let mut path = previous.clone();
        entry_path(
            &mut data,
            version,
            start,
            usize::from(flags & 0xfff),
            &mut path,
        )?;
        if path <= previous {
            return None;
        }
        previous = path;
        let name = std::str::from_utf8(&previous).ok()?;
        let relative = WorkspaceRelativePath::new(name).ok()?;
        if !included(&relative) {
            continue;
        }
        if blobs.len() >= MAX_FILES
            || !matches!(mode, 0o100644 | 0o100755)
            || check_path(name).is_err()
            || sensitive(name)
            || id.iter().all(|b| *b == 0)
        {
            return None;
        }
        if mode == 0o100755 {
            executable.insert(name.to_owned());
        }
        let object = id
            .iter()
            .fold(String::with_capacity(width * 2), |mut text, b| {
                use std::fmt::Write;
                let _ = write!(text, "{b:02x}");
                text
            });
        blobs.insert(name.to_owned(), object);
    }
    // Only uppercase, optional extensions are safe to ignore. In particular
    // do not attempt to follow references from a split index.
    while !data.is_empty() {
        if !take(&mut data, 4)?[0].is_ascii_uppercase() {
            return None;
        }
        let size = uint(&mut data)? as usize;
        take(&mut data, size)?;
    }
    Some(GitIndex { blobs, executable })
}

fn blob(data: &[u8], oid: &str) -> String {
    let header = format!("blob {}\0", data.len());
    if oid.len() == 40 {
        format!(
            "{:x}",
            sha1::Sha1::new()
                .chain_update(&header)
                .chain_update(data)
                .finalize()
        )
    } else {
        format!(
            "{:x}",
            sha2::Sha256::new()
                .chain_update(&header)
                .chain_update(data)
                .finalize()
        )
    }
}

impl SourceTree {
    /// Read only scoped stage-zero blob identities from a recognized index.
    #[must_use]
    pub fn git_index(grant: &WorkspaceGrant) -> Option<GitIndex> {
        let bytes = metadata(grant, ".git/index", MAX_INDEX)?;
        parse(&bytes, |path| grant.is_path_included(path))
    }

    /// Compare raw bytes without applying repository-defined filters. This
    /// does not establish whether the index differs from the HEAD commit.
    #[must_use]
    pub fn compare_index(&self, index: &GitIndex) -> WorktreeStatus {
        let mut report = WorktreeStatus::default();
        for (name, data) in self.files() {
            match index.blobs.get(name) {
                None => report.untracked.push(name.clone()),
                Some(id) if blob(data, id) != *id => report.modified.push(name.clone()),
                _ => {}
            }
        }
        report.missing.extend(
            index
                .blobs
                .keys()
                .filter(|name| !self.files().contains_key(*name))
                .cloned(),
        );
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sealed(bytes: &[u8]) -> Vec<u8> {
        let mut out = bytes.to_owned();
        out.extend_from_slice(&sha1::Sha1::digest(bytes));
        out
    }

    #[test]
    fn malformed_or_ambiguous_index_never_implies_clean()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let mut bytes = b"DIRC\0\0\0\x02\0\0\0\x01".to_vec();
        bytes.extend_from_slice(&[0; 24]);
        bytes.extend_from_slice(&0o100644_u32.to_be_bytes());
        bytes.extend_from_slice(&[0; 12]);
        bytes.extend_from_slice(&sha1::Sha1::digest(b"blob 4\0base"));
        bytes.extend_from_slice(b"\x00\x06ok.txt\0\0\0\0");
        let valid = sealed(&bytes);
        let index = parse(&valid, |_| true).ok_or("ordinary index rejected")?;
        assert!(parse(&valid, |_| false).is_some_and(|i| i.blobs.is_empty()));
        let tree =
            SourceTree::validated(BTreeMap::from([("ok.txt".to_owned(), b"base".to_vec())]))?;
        assert_eq!(tree.compare_index(&index), WorktreeStatus::default());
        for n in 0..valid.len() {
            assert!(parse(&valid[..n], |_| true).is_none());
        }
        for (offset, value) in [(72, 0x10), (72, 0x40), (73, 0xff), (74, 0), (83, 1)] {
            let mut bad = bytes.clone();
            bad[offset] = value;
            assert!(parse(&sealed(&bad), |_| true).is_none());
        }
        bytes.extend_from_slice(b"link\0\0\0\0");
        assert!(parse(&sealed(&bytes), |_| true).is_none());
        Ok(())
    }

    #[test]
    #[ignore = "scripts/test-project-git.sh creates disposable, independently inspected repositories"]
    fn dev_002_015_real_index_and_packed_head()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let root = std::env::var("RUSTED_TEST_GIT_ROOT")?;
        let expected = std::env::var("RUSTED_TEST_GIT_HEAD")?;
        let grant = WorkspaceGrant {
            grant_id: crate::GrantId::new("fixture")?,
            task_id: rusted_types::TaskId::new("test")?,
            canonical_host_root: crate::CanonicalHostDir::new(root)?,
            mode: crate::WorkspaceAccessMode::ReadOnly,
            include_globs: vec![],
            exclude_globs: vec![".git/**".to_owned(), "outside.txt".to_owned()],
            limits: Default::default(),
        };
        let (tree, _) = SourceTree::from_grant(&grant)?;
        assert_eq!(
            SourceTree::git_identity(&grant),
            Some(("main".to_owned(), expected))
        );
        let index = SourceTree::git_index(&grant).ok_or("missing scoped index")?;
        assert_eq!(index.blobs.len(), 3);
        assert!(!index.blobs.contains_key("outside.txt"));
        let status = tree.compare_index(&index);
        assert_eq!(status.modified, ["notes-one.txt"]);
        assert_eq!(status.missing, ["notes-three.txt"]);
        assert_eq!(status.untracked, ["personal.txt"]);
        assert!(!status.modified.contains(&"notes-two.txt".to_owned()));
        Ok(())
    }
}
