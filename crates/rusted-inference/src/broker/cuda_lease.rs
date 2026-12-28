//! Serialize CUDA admission across local launches with separate project
//! stores, including the opt-in role benchmarks. No PID file can go stale.
use crate::error::ModelBlock;
use std::{
    fs::{self, File, TryLockError},
    io::ErrorKind,
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::{Path, PathBuf},
};

#[derive(Debug)]
pub(super) struct CudaLease(File);

impl Drop for CudaLease {
    fn drop(&mut self) {
        // Release explicitly even if a concurrent fork inherited the descriptor.
        let _ = self.0.unlock();
    }
}

fn private_dir(m: &fs::Metadata, uid: u32) -> bool {
    m.is_dir() && m.uid() == uid && m.mode() & 0o077 == 0
}

impl CudaLease {
    pub(super) fn acquire() -> Result<Self, ModelBlock> {
        let uid = fs::metadata("/proc/self")
            .map_err(|_| ModelBlock::GpuLock)?
            .uid();
        // The login directory is shared by desktop and command-line launches.
        // Headless Linux and private test namespaces may have no login session.
        let session = PathBuf::from(format!("/run/user/{uid}"));
        let dir = if fs::symlink_metadata(&session).is_ok_and(|m| private_dir(&m, uid)) {
            session.join("rusted-ai-cuda")
        } else {
            PathBuf::from(format!("/tmp/rusted-ai-cuda-{uid}"))
        };
        Self::claim(&dir, uid)
    }

    fn claim(dir: &Path, uid: u32) -> Result<Self, ModelBlock> {
        if let Err(err) = fs::DirBuilder::new().mode(0o700).create(dir)
            && err.kind() != ErrorKind::AlreadyExists
        {
            return Err(ModelBlock::GpuLock);
        }
        // Never modify, replace, truncate or unlink a pre-existing entry.
        let entry = fs::symlink_metadata(dir).map_err(|_| ModelBlock::GpuLock)?;
        if !private_dir(&entry, uid) {
            return Err(ModelBlock::GpuLock);
        }
        let file = File::open(dir).map_err(|_| ModelBlock::GpuLock)?;
        let opened = file.metadata().map_err(|_| ModelBlock::GpuLock)?;
        if !private_dir(&opened, uid) || (opened.dev(), opened.ino()) != (entry.dev(), entry.ino())
        {
            return Err(ModelBlock::GpuLock);
        }
        file.try_lock().map_err(|err| match err {
            TryLockError::WouldBlock => ModelBlock::GpuBusy,
            TryLockError::Error(_) => ModelBlock::GpuLock,
        })?;
        Ok(Self(file))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader},
        os::unix::fs::symlink,
        process::{Command, Stdio},
        time::{Duration, SystemTime, UNIX_EPOCH},
    };

    #[test]
    fn loc_004_cuda_lock_survives_competing_processes_and_releases_on_exit()
    -> Result<(), Box<dyn std::error::Error>> {
        const KEY: &str = "RUSTED_TEST_CUDA_LEASE_ID";
        let uid = fs::metadata("/proc/self")?.uid();
        let child_id = std::env::var(KEY).ok().and_then(|s| s.parse::<u128>().ok());
        let id = child_id.unwrap_or(SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos());
        let dir = std::env::temp_dir().join(format!("rusted-test-cuda-{id}"));
        if child_id.is_some() {
            let _lease = CudaLease::claim(&dir, uid)?;
            println!("CUDA lease acquired");
            std::thread::sleep(Duration::from_secs(15));
            return Err("parent did not terminate the test process".into());
        }
        fs::DirBuilder::new().mode(0o700).create(&dir)?;
        let mut child = Command::new(std::env::current_exe()?)
            .args([
                "loc_004_cuda_lock_survives_competing_processes_and_releases_on_exit",
                "--nocapture",
            ])
            .env(KEY, id.to_string())
            .stdout(Stdio::piped())
            .spawn()?;
        let out = child.stdout.take().ok_or("missing test output")?;
        let ready = BufReader::new(out)
            .lines()
            .any(|line| line.is_ok_and(|s| s.ends_with("CUDA lease acquired")));
        let competing = CudaLease::claim(&dir, uid);
        let _ = child.kill();
        let status = child.wait()?;
        assert!(ready && !status.success());
        assert!(matches!(competing, Err(ModelBlock::GpuBusy)));
        let lease = CudaLease::claim(&dir, uid)?;
        assert!(matches!(
            CudaLease::claim(&dir, uid.wrapping_add(1)),
            Err(ModelBlock::GpuLock)
        ));
        let alias = dir.join("alias");
        symlink(&dir, &alias)?;
        assert!(matches!(
            CudaLease::claim(&alias, uid),
            Err(ModelBlock::GpuLock)
        ));
        fs::remove_file(alias)?;
        drop(lease);
        drop(CudaLease::claim(&dir, uid)?);
        fs::remove_dir(dir)?;
        Ok(())
    }
}
