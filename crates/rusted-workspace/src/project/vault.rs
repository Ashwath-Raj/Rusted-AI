//! Per-project private immutable blobs. Incomplete writes never become checkpoints.
//! Only app-owned staging is disposable. No API accepts a caller-supplied host path.

use super::*;
use rusted_policy::project::is_digest;
use rusted_types::{
    project::Conversation,
    web::{conversation_url, plain_name},
};
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

static SERIAL: AtomicU64 = AtomicU64::new(1);
const MAX_BLOB: usize = 12 * 1024 * 1024;
const MAX_STORE: u64 = 128 * 1024 * 1024;

/// Local content-addressed storage scoped to one project.
#[derive(Clone, Debug)]
pub struct ProjectVault(PathBuf);

/// Ephemeral verified tree for a single guest transfer or approved broker operation.
pub struct Stage(PathBuf);

impl Stage {
    /// App-private staging root.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn private_dir(path: &Path) -> Result<()> {
    if let Err(err) = DirBuilder::new().mode(0o700).create(path)
        && err.kind() != std::io::ErrorKind::AlreadyExists
    {
        return Err(err.into());
    }
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_dir() || meta.permissions().mode() & 0o077 != 0 {
        return Err(Invalid("Project storage must be a private directory."));
    }
    Ok(())
}

fn unique(name: &str) -> String {
    format!(
        ".{name}-{}-{}",
        std::process::id(),
        SERIAL.fetch_add(1, Ordering::Relaxed)
    )
}

fn create_file(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

fn receipt_key(destination: &Conversation, response: &str, name: &str) -> Result<String> {
    if !(conversation_url(&destination.url)
        || destination.signed_out.is_some() && destination.url.is_empty())
        || !rusted_policy::project::valid_conversation(destination)
        || !destination.valid_access()
        || !is_digest(response)
        || !plain_name(name)
    {
        return Err(Invalid(
            "Download receipt is missing its destination or identity.",
        ));
    }
    // The visible exchange advances only once a turn is journalled. A crash
    // between the click and that commit must not generate a second receipt.
    let mut identity = destination.clone();
    if let Some(chat) = &mut identity.signed_out {
        chat.previous = None;
    }
    let bytes = serde_json::to_vec(&(identity, response, name)).map_err(|_| Conflict)?;
    Ok(format!("download-{}", digest(&bytes)))
}

impl ProjectVault {
    /// Root is the application's configured artifact directory. Project IDs
    /// consist solely of a fixed prefix and 128 random bits in lowercase hex.
    pub fn open(artifact_dir: &Path, project_id: &str) -> Result<Self> {
        if !project_id.strip_prefix("p-").is_some_and(|s| {
            s.len() == 32
                && s.bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        }) {
            return Err(Invalid("Invalid project identity."));
        }
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(artifact_dir)?;
        if !fs::symlink_metadata(artifact_dir)?.is_dir() {
            return Err(Invalid("Invalid artifact root."));
        }
        let root = artifact_dir.join("projects-v2");
        private_dir(&root)?;
        let vault = root.join(project_id);
        private_dir(&vault)?;
        Ok(Self(vault))
    }

    /// Deduplicate identical bytes within this project and publish atomically.
    pub fn put(&self, bytes: &[u8]) -> Result<String> {
        private_dir(&self.0)?;
        if bytes.len() > MAX_BLOB {
            return Err(Invalid("Project file size limit reached."));
        }
        let hash = digest(bytes);
        let path = self.0.join(&hash);
        if path.try_exists()? {
            self.read(&hash)?;
            return Ok(hash);
        }
        self.check_space(bytes.len())?;
        let temp = self.0.join(unique("partial"));
        if let Err(err) = create_file(&temp, bytes).and_then(|()| {
            fs::rename(&temp, &path)?;
            File::open(&self.0)?.sync_all()?;
            Ok(())
        }) {
            let _ = fs::remove_file(&temp);
            return Err(err);
        }
        Ok(hash)
    }

    fn check_space(&self, additional: usize) -> Result<()> {
        let mut size = additional as u64;
        for entry in fs::read_dir(&self.0)? {
            size = size.saturating_add(fs::symlink_metadata(entry?.path())?.len());
            if size > MAX_STORE {
                return Err(Invalid(
                    "Project disk budget reached. Export the project before removing old data.",
                ));
            }
        }
        Ok(())
    }

    /// Reserve a download before clicking. Even an unclean host restart before
    /// the browser turn is committed must lead back to the original guest run.
    /// A short write is deliberately left in place and blocks future clicks.
    pub fn reserve_download(
        &self,
        destination: &Conversation,
        response: &str,
        name: &str,
        run: &str,
    ) -> Result<()> {
        private_dir(&self.0)?;
        if !is_digest(run) {
            return Err(Conflict);
        }
        let key = receipt_key(destination, response, name)?;
        let check = digest(format!("{key}/{run}").as_bytes());
        let record = format!("{run}{check}");
        self.check_space(record.len())?;
        create_file(&self.0.join(key), record.as_bytes())?;
        File::open(&self.0)?.sync_all()?;
        Ok(())
    }

    /// Read only this project's reservation. A corrupt record is distinct
    /// from a name that has never been requested.
    pub fn download_origin(
        &self,
        destination: &Conversation,
        response: &str,
        name: &str,
    ) -> Result<Option<String>> {
        private_dir(&self.0)?;
        let key = receipt_key(destination, response, name)?;
        match fs::symlink_metadata(self.0.join(&key)) {
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Ok(meta) if meta.is_file() && meta.nlink() == 1 && meta.len() == 128 => (),
            _ => return Err(Invalid("Cannot verify the original download reservation.")),
        }
        let input =
            broker::open_regular_file_confined(&self.0, &WorkspaceRelativePath::new(&key)?, true)?;
        let mut record = String::new();
        input.take(129).read_to_string(&mut record)?;
        let (run, check) = record.split_at_checked(64).ok_or(Conflict)?;
        if !is_digest(run) || digest(format!("{key}/{run}").as_bytes()) != check {
            return Err(Conflict);
        }
        Ok(Some(run.to_owned()))
    }

    /// Recheck every digest, including after restart.
    pub fn read(&self, hash: &str) -> Result<Vec<u8>> {
        ContentHash::parse(format!("sha256:{hash}"))
            .map_err(|_| Invalid("Invalid project digest."))?;
        private_dir(&self.0)?;
        let file =
            broker::open_regular_file_confined(&self.0, &WorkspaceRelativePath::new(hash)?, true)?;
        if file.metadata()?.nlink() != 1 {
            return Err(Invalid("Unexpected project file link."));
        }
        let mut data = Vec::new();
        file.take(MAX_BLOB as u64 + 1).read_to_end(&mut data)?;
        if data.len() > MAX_BLOB || digest(&data) != hash {
            return Err(Invalid("Project data failed its integrity check."));
        }
        Ok(data)
    }

    /// Publish a validated source checkpoint as a private ZIP.
    pub fn checkpoint(&self, tree: &SourceTree) -> Result<String> {
        self.put(&tree.to_zip()?)
    }

    /// Read, validate and independently match the working tree fingerprint.
    pub fn tree(&self, blob: &str, identity: &str) -> Result<SourceTree> {
        let tree = SourceTree::from_zip(&self.read(blob)?)?;
        if tree.identity() != identity {
            return Err(Conflict);
        }
        Ok(tree)
    }

    /// Materialize into a fresh private directory with no inherited executable bits.
    pub fn stage(&self, tree: &SourceTree) -> Result<Stage> {
        private_dir(&self.0)?;
        let path = self.0.join(unique("stage"));
        DirBuilder::new().mode(0o700).create(&path)?;
        let stage = Stage(path);
        for (name, bytes) in tree.files() {
            let dst = WorkspaceRelativePath::new(name)?.join_onto(stage.path());
            if let Some(parent) = dst.parent() {
                DirBuilder::new()
                    .recursive(true)
                    .mode(0o700)
                    .create(parent)?;
            }
            create_file(&dst, bytes)?;
        }
        Ok(stage)
    }

    /// Delete only this project's private files after a revision-bound decision.
    pub fn erase(self) -> Result<()> {
        private_dir(&self.0)?;
        fs::remove_dir_all(self.0)?;
        Ok(())
    }
}
