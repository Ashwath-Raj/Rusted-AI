//! Inspect the directory and all entry metadata first. Decode only into bounded
//! memory, never via an archive's extraction or permission restoration helpers.

use super::*;
use std::io::{Cursor, Write};
use zip::{CompressionMethod, ZipArchive, ZipWriter, write::SimpleFileOptions};

const DIRECTORY: &[u8] = b"PK\x01\x02";
const LOCAL: &[u8] = b"PK\x03\x04";
const END: &[u8] = b"PK\x05\x06";
const BAD_ZIP: ProjectError = Invalid("Invalid, partial, multi-disk or ambiguous ZIP archive.");

impl ProjectVault {
    /// Export only reachable, hash-verified objects. Failed staging and stray
    /// files are never included, even if present inside the private directory.
    pub fn export(
        &self,
        project: &rusted_types::project::Project,
        report: &[u8],
    ) -> Result<Vec<u8>> {
        use rusted_types::project::Operation;
        let mut ids = BTreeSet::from([&project.current.archive, &project.host.archive]);
        ids.extend(project.checkpoints.iter().map(|s| &s.archive));
        ids.extend(project.references.iter().map(|f| &f.sha256));
        for change in &project.changes {
            ids.extend([
                &change.artifact.sha256,
                &change.diff,
                &change.result.archive,
            ]);
        }
        for turn in &project.turns {
            if !turn.prompt.is_empty() {
                ids.insert(&turn.prompt);
            }
            ids.extend(
                turn.artifacts
                    .iter()
                    .chain(&turn.references)
                    .map(|file| &file.sha256),
            );
        }
        for review in [&project.pending, &project.in_flight, &project.uncertain]
            .into_iter()
            .flatten()
        {
            if let Operation::Browser {
                prompt: Some(hash),
                references,
                ..
            } = &review.operation
            {
                ids.insert(hash);
                ids.extend(references.iter().map(|f| &f.sha256));
            }
        }
        ids.extend(project.reports.iter().filter_map(|r| r.screenshot.as_ref()));
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Stored)
            .unix_permissions(0o600);
        zip.start_file("report.json", options)?;
        zip.write_all(report)?;
        zip.start_file("source.zip", options)?;
        zip.write_all(&self.read(&project.current.archive)?)?;
        for id in ids {
            zip.start_file(format!("objects/{id}"), options)?;
            zip.write_all(&self.read(id)?)?;
        }
        Ok(zip.finish()?.into_inner())
    }
}

fn word(bytes: &[u8], n: usize) -> Result<usize> {
    let pair = bytes.get(n..n + 2).ok_or(BAD_ZIP)?;
    Ok(u16::from_le_bytes([pair[0], pair[1]]) as usize)
}

fn dword(bytes: &[u8], n: usize) -> Result<usize> {
    let quad = bytes.get(n..n + 4).ok_or(BAD_ZIP)?;
    Ok(u32::from_le_bytes([quad[0], quad[1], quad[2], quad[3]]) as usize)
}

// Count before constructing ZipArchive. Its name-indexed API can otherwise
// collapse duplicate entries. Reject split archives and ZIP64 for this small profile.
fn inspect_directory(bytes: &[u8]) -> Result<usize> {
    if bytes.len() > MAX_PACKAGE_BYTES
        || bytes.len() < 22
        || !(bytes.starts_with(LOCAL) || bytes.starts_with(END))
    {
        return Err(BAD_ZIP);
    }
    let pos = bytes.windows(4).rposition(|s| s == END).ok_or(BAD_ZIP)?;
    let footer = &bytes[pos..];
    let count = word(footer, 10)?;
    let mut offset = dword(footer, 16)?;
    if count > MAX_FILES * 2
        || word(footer, 8)? != count
        || dword(footer, 4)? != 0
        || word(footer, 20)? + 22 != footer.len()
        || dword(footer, 12)? + offset != pos
    {
        return Err(BAD_ZIP);
    }
    for _ in 0..count {
        let header = bytes.get(offset..pos).ok_or(BAD_ZIP)?;
        if !header.starts_with(DIRECTORY) || word(header, 34)? != 0 || word(header, 8)? & 1 != 0 {
            return Err(BAD_ZIP);
        }
        let name_len = word(header, 28)?;
        let raw_name = header.get(46..46 + name_len).ok_or(BAD_ZIP)?;
        let name = std::str::from_utf8(raw_name).map_err(|_| BAD_ZIP)?;
        check_path(name.strip_suffix('/').unwrap_or(name))?;
        let local = bytes.get(dword(header, 42)?..pos).ok_or(BAD_ZIP)?;
        if !local.starts_with(LOCAL)
            || word(local, 26)? != name_len
            || local.get(30..30 + name_len) != Some(raw_name)
            || word(local, 6)? != word(header, 8)?
            || word(local, 8)? != word(header, 10)?
            || dword(header, 24)? > MAX_TREE_BYTES
            || 30 + name_len + word(local, 28)? + dword(header, 20)? > local.len()
        {
            return Err(BAD_ZIP);
        }
        let kind = (dword(header, 38)? >> 16) & 0o170000;
        if kind != 0
            && kind
                != if name.ends_with('/') {
                    0o040000
                } else {
                    0o100000
                }
        {
            return Err(Invalid("ZIP contains a link, device or special file."));
        }
        offset += 46 + name_len + word(header, 30)? + word(header, 32)?;
    }
    if offset != pos {
        return Err(BAD_ZIP);
    }
    Ok(count)
}

impl SourceTree {
    /// Decode a complete downloaded archive. ZIPs with links, duplicate names,
    /// executable modes, excessive expansion, or conflicting headers are refused.
    pub fn from_zip(data: &[u8]) -> Result<Self> {
        let count = inspect_directory(data)?;
        let mut archive = ZipArchive::new(Cursor::new(data))?;
        if archive.offset() != 0 || archive.len() != count {
            return Err(BAD_ZIP);
        }
        let mut total = 0u64;
        let mut names = BTreeSet::new();
        let mut entries = Vec::new();
        for index in 0..count {
            let file = archive.by_index_raw(index)?;
            let path = file.name().strip_suffix('/').unwrap_or(file.name());
            check_path(path)?;
            if !names.insert(path.to_lowercase())
                || file.enclosed_name().is_none()
                || file.name_raw() != file.name().as_bytes()
                || file.is_symlink()
                || file.encrypted()
                || !matches!(
                    file.compression(),
                    CompressionMethod::Stored | CompressionMethod::Deflated
                )
                || file.compressed_size() > data.len() as u64
                || file.size() > MAX_TREE_BYTES as u64
            {
                return Err(BAD_ZIP);
            }
            if file.is_dir() {
                if file.size() != 0 {
                    return Err(BAD_ZIP);
                }
                continue;
            }
            if !file.is_file() || file.unix_mode().is_some_and(|mode| mode & 0o7111 != 0) {
                return Err(Invalid(
                    "Executable and special ZIP entries require manual inspection.",
                ));
            }
            total = total.checked_add(file.size()).ok_or(BAD_ZIP)?;
            if total > MAX_TREE_BYTES as u64
                || entries.len() >= MAX_FILES
                || file.size() > file.compressed_size().saturating_mul(200).max(65536)
            {
                return Err(Invalid(
                    "Archive expansion, file count or compression ratio exceeds the limit.",
                ));
            }
            entries.push((index, path.to_owned(), file.size()));
        }
        if archive.has_overlapping_files()? {
            return Err(BAD_ZIP);
        }
        let mut files = BTreeMap::new();
        for (index, path, size) in entries {
            let mut bytes = Vec::with_capacity(size as usize);
            archive
                .by_index(index)?
                .take(size + 1)
                .read_to_end(&mut bytes)
                .map_err(|_| BAD_ZIP)?;
            if bytes.len() as u64 != size {
                return Err(BAD_ZIP);
            }
            files.insert(path, bytes);
        }
        Self::validated(files)
    }

    /// Deterministic checkpoint and export, with no inherited metadata or modes.
    pub fn to_zip(&self) -> Result<Vec<u8>> {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Stored)
            .unix_permissions(0o600);
        for (path, bytes) in &self.0 {
            zip.start_file(path, options)?;
            zip.write_all(bytes)?;
        }
        Ok(zip.finish()?.into_inner())
    }
}
