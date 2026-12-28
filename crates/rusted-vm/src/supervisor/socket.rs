//! Reclaim only a socket proven to belong to a previous supervised session.
use super::VmError;
use std::fs::{self, File};
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

fn occupied() -> VmError {
    VmError::InvalidConfig {
        message: "QMP socket is occupied or its owner cannot be verified".into(),
    }
}

fn marker(socket: &Path) -> PathBuf {
    let mut name = socket.as_os_str().to_os_string();
    name.push(".owned");
    name.into()
}

/// Keep a second directory entry for the very same socket. A stale PID or
/// reused inode number cannot identify a foreign replacement as our socket.
pub(super) fn remember(socket: &Path) -> Result<(), VmError> {
    let meta = fs::symlink_metadata(socket).map_err(|_| occupied())?;
    if !meta.file_type().is_socket() {
        return Err(occupied());
    }
    fs::hard_link(socket, marker(socket)).map_err(|source| VmError::Io {
        operation: "mark supervised QMP socket",
        source,
    })
}

pub(super) fn forget(socket: &Path) {
    let owned = marker(socket);
    if fs::symlink_metadata(&owned).is_ok_and(|m| m.file_type().is_socket()) {
        let _ = fs::remove_file(owned);
    }
}

/// A child being spawned concurrently may briefly share the open file description
/// until exec closes its copy. Release the advisory lock explicitly on all exits.
#[derive(Debug)]
pub(super) struct Lease(File);

impl Drop for Lease {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

pub(super) async fn claim(socket: &Path) -> Result<Lease, VmError> {
    let parent = socket
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let lock = File::open(parent).map_err(|_| occupied())?;
    lock.try_lock().map_err(|_| occupied())?;
    let lock = Lease(lock);
    let owned = marker(socket);
    if socket.try_exists().map_err(|_| occupied())? || socket.is_symlink() {
        let original = fs::symlink_metadata(&owned).map_err(|_| occupied())?;
        let matches = || {
            fs::symlink_metadata(socket).is_ok_and(|current| {
                current.file_type().is_socket()
                    && current.dev() == original.dev()
                    && current.ino() == original.ino()
            })
        };
        if !matches() {
            return Err(occupied());
        }
        let probe = tokio::time::timeout(
            Duration::from_millis(250),
            tokio::net::UnixStream::connect(socket),
        )
        .await;
        if !matches!(probe, Ok(Err(err)) if err.kind()==std::io::ErrorKind::ConnectionRefused)
            || !matches()
        {
            return Err(occupied());
        }
        fs::remove_file(socket).map_err(|_| occupied())?;
    }
    if let Ok(meta) = fs::symlink_metadata(&owned) {
        if !meta.file_type().is_socket() || meta.nlink() != 1 {
            return Err(occupied());
        }
        fs::remove_file(owned).map_err(|_| occupied())?;
    }
    Ok(lock)
}
