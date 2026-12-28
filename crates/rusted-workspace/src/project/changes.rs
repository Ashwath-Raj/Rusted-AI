//! Immutable candidate creation and application. Receipts are retained even when
//! a candidate is rejected. The only host mutation is the reviewed broker call.
use super::*;
use crate::{WorkspaceAccessMode, WorkspaceBroker};
use rusted_policy::AuthorizedToolCall;
use rusted_types::project::{
    ChangeKind, ChangeSet, ChangedPath, EditedFile, LineEnding, Operation, Project, ProjectFile,
    Snapshot, limits::MAX_EDIT_BYTES,
};

/// Original attachment and independently recorded acquisition details.
pub struct Incoming {
    /// Original single filename.
    pub name: String,
    /// Complete bytes.
    pub data: Vec<u8>,
    /// Explicitly expected checkpoint.
    pub base: String,
    /// User requested full replacement, never inferred silently.
    pub replace: bool,
    /// Explicit target of an individual replacement.
    pub path: Option<String>,
    /// Local upload or conversation and response identity.
    pub source: String,
    /// UTC seconds.
    pub at: u64,
}

/// Fingerprint opaque grant configuration independently of a particular task ID.
pub fn grant_identity(grant: &WorkspaceGrant) -> Result<String> {
    let material = serde_json::to_vec(&(
        &grant.canonical_host_root,
        &grant.grant_id,
        grant.mode,
        &grant.include_globs,
        &grant.exclude_globs,
        &grant.limits,
    ))
    .map_err(|_| Invalid("Invalid workspace grant."))?;
    Ok(digest(&material))
}

/// Include the full file manifest, directory entries and permissions, but not
/// the transient task ID. The broker still validates its task-bound manifest.
#[must_use]
pub fn manifest_identity(manifest: &WorkspaceManifest) -> String {
    WorkspaceManifest::compute_hash(
        manifest.schema_version,
        &rusted_types::TaskId::new("project").unwrap_or_else(|_| manifest.task_id.clone()),
        &manifest.grant_id,
        &manifest.entries,
    )
    .as_str()[crate::SHA256_PREFIX.len()..]
        .to_owned()
}

impl ProjectVault {
    /// Store a checkpoint with a stable file list and inspection hints.
    pub fn snapshot(&self, tree: &SourceTree, at: u64) -> Result<Snapshot> {
        Ok(Snapshot {
            tree: tree.identity(),
            archive: self.checkpoint(tree)?,
            files: tree.files().keys().cloned().collect(),
            inspect: tree.inspection_paths(),
            worktree: None,
            created_at: at,
        })
    }

    /// Read directly from a hashed checkpoint.
    pub fn source(&self, snapshot: &Snapshot) -> Result<SourceTree> {
        self.tree(&snapshot.archive, &snapshot.tree)
    }

    /// Assemble a vetted, local-only dossier reference.
    pub fn reference(&self, name: String, bytes: &[u8], at: u64) -> Result<ProjectFile> {
        check_filename(&name)?;
        check_payload(&name, bytes)?;
        if bytes.is_empty() || name.len() > 180 {
            return Err(Invalid(
                "Reference file is empty or has an excessively long name.",
            ));
        }
        Ok(ProjectFile {
            name,
            sha256: self.put(bytes)?,
            size: bytes.len() as u64,
            received_at: at,
        })
    }

    /// Validate type, size, provenance, scope and expected base before publishing
    /// any candidate. No working file changes until the operator accepts it.
    pub fn inspect(
        &self,
        p: &Project,
        input: Incoming,
        grant: Option<&WorkspaceGrant>,
    ) -> Result<ChangeSet> {
        check_filename(&input.name)?;
        if input.data.is_empty()
            || input.data.len() > MAX_PACKAGE_BYTES
            || input.base != p.current.tree
        {
            return Err(Conflict);
        }
        let hash = digest(&input.data);
        if p.changes.iter().any(|c| {
            c.accepted == Some(true) && c.kind != ChangeKind::Restore && c.artifact.sha256 == hash
        }) {
            return Err(Invalid(
                "This artifact has already been applied. Use checkpoint history to restore an earlier tree.",
            ));
        }
        let current = self.source(&p.current)?;
        let name = input.name.to_ascii_lowercase();
        let (kind, candidate) = if name.ends_with(".zip") {
            if input.path.is_some() {
                return Err(Invalid("ZIP entries already specify their own paths."));
            }
            let incoming = SourceTree::from_zip(&input.data)?;
            let kind = if current.files().is_empty() {
                ChangeKind::Base
            } else if input.replace {
                ChangeKind::Replacement
            } else {
                ChangeKind::Overlay
            };
            (kind, current.overlay(incoming, input.replace)?)
        } else if name.ends_with(".patch") || name.ends_with(".diff") {
            if input.path.is_some() || input.replace {
                return Err(Invalid("A unified diff must target its own paths."));
            }
            (
                ChangeKind::Patch,
                current.dry_run(&input.data, &input.base)?,
            )
        } else {
            if input.replace {
                return Err(Invalid("Full replacement requires a ZIP."));
            }
            let path = input.path.unwrap_or_else(|| input.name.clone());
            check_payload(&path, &input.data)?;
            (
                ChangeKind::File,
                current.overlay(
                    SourceTree::validated(BTreeMap::from([(path, input.data.clone())]))?,
                    false,
                )?,
            )
        };
        let artifact = ProjectFile {
            name: input.name,
            sha256: hash,
            size: input.data.len() as u64,
            received_at: input.at,
        };
        let change = self.compare(
            p,
            &current,
            candidate,
            grant,
            (kind, artifact, input.source),
        )?;
        self.put(&input.data)?;
        Ok(change)
    }

    /// Propose a single UTF-8 file. This never interprets the text as an
    /// archive or a patch, even when the filename has a special extension.
    pub fn inspect_edit(
        &self,
        p: &Project,
        edit: EditedFile,
        grant: Option<&WorkspaceGrant>,
        at: u64,
    ) -> Result<ChangeSet> {
        if edit.base != p.current.tree {
            return Err(Conflict);
        }
        check_path(&edit.path)?;
        let current = self.source(&p.current)?;
        let ending = match (current.files().get(&edit.path), edit.original) {
            (None, None) => LineEnding::Lf,
            (Some(_), None) => {
                return Err(Invalid(
                    "That file already exists. Open it from Files to edit it.",
                ));
            }
            (Some(bytes), Some(original)) if digest(bytes) == original => {
                std::str::from_utf8(bytes)
                    .ok()
                    .and_then(LineEnding::detect)
                    .ok_or(Invalid("This file cannot be edited as plain text."))?
            }
            _ => return Err(Conflict),
        };
        // A browser sends CRLF on form submission regardless of the
        // checkpoint format. Restore the original format before hashing.
        if edit.text.is_empty() || edit.text.len() > MAX_EDIT_BYTES * 2 {
            return Err(Invalid(
                "Enter text up to 64 KiB. Clearing a file is not supported here.",
            ));
        }
        let normalized = edit.text.replace("\r\n", "\n");
        if normalized.contains('\r') {
            return Err(Invalid("Use LF or CRLF line breaks."));
        }
        let text = match ending {
            LineEnding::Lf => normalized,
            LineEnding::CrLf => normalized.replace('\n', "\r\n"),
        };
        if LineEnding::detect(&text).is_none() {
            return Err(Invalid(
                "Use up to 64 KiB of plain text without hidden controls or credentials.",
            ));
        }
        let bytes = text.into_bytes();
        let name = edit.path.rsplit('/').next().ok_or(Conflict)?.to_owned();
        check_filename(&name)?;
        let candidate = current.overlay(
            SourceTree::validated(BTreeMap::from([(edit.path, bytes.clone())]))?,
            false,
        )?;
        let artifact = ProjectFile {
            name,
            sha256: digest(&bytes),
            size: bytes.len() as u64,
            received_at: at,
        };
        let change = self.compare(
            p,
            &current,
            candidate,
            grant,
            (ChangeKind::File, artifact, "Local text edit".into()),
        )?;
        self.put(&bytes)?;
        Ok(change)
    }

    /// Restore a previous project checkpoint via the same review path.
    pub fn restore(
        &self,
        p: &Project,
        tree: &str,
        grant: Option<&WorkspaceGrant>,
        now: u64,
    ) -> Result<ChangeSet> {
        let snapshot = p
            .checkpoints
            .iter()
            .find(|s| s.tree == tree)
            .ok_or(Conflict)?;
        let previous = self.source(snapshot)?;
        let artifact = ProjectFile {
            name: "checkpoint.zip".into(),
            sha256: snapshot.archive.clone(),
            size: self.read(&snapshot.archive)?.len() as u64,
            received_at: now,
        };
        self.compare(
            p,
            &self.source(&p.current)?,
            previous,
            grant,
            (ChangeKind::Restore, artifact, "Checkpoint history".into()),
        )
    }

    fn compare(
        &self,
        p: &Project,
        current: &SourceTree,
        candidate: SourceTree,
        grant: Option<&WorkspaceGrant>,
        origin: (ChangeKind, ProjectFile, String),
    ) -> Result<ChangeSet> {
        let (kind, artifact, source) = origin;
        if let Some(g) = grant {
            candidate.check_scope(g)?;
        }
        let changes: Vec<_> = current
            .changes(&candidate)
            .into_iter()
            .map(|c| ChangedPath {
                path: c.path,
                before: c.before,
                after: c.after,
            })
            .collect();
        if changes.is_empty() {
            return Err(Invalid("The artifact does not change this checkpoint."));
        }
        let scope = &p.task.brief.scope;
        if !scope.is_empty()
            && changes.iter().any(|c| {
                !scope.iter().any(|s| {
                    if s.ends_with('/') {
                        c.path.starts_with(s)
                    } else {
                        c.path == *s
                    }
                })
            })
        {
            return Err(Invalid(
                "The proposed files fall outside the objective's allowed paths.",
            ));
        }
        let mut result = self.snapshot(&candidate, artifact.received_at)?;
        result.worktree = p
            .git_index
            .as_ref()
            .map(|index| candidate.compare_index(index));
        let diff = self.put(current.diff(&candidate).as_bytes())?;
        Ok(ChangeSet {
            task_id: p.task.id.clone(),
            artifact,
            source,
            kind,
            base: current.identity(),
            result,
            changes,
            diff,
            git_check: None,
            accepted: None,
        })
    }

    /// Verify the exact candidate and approval before switching the working
    /// checkpoint. Persisting the pointer and its audit record is one SQL commit.
    pub fn accept(&self, p: &mut Project, auth: AuthorizedToolCall) -> Result<()> {
        let change = p.changes.last_mut().ok_or(Conflict)?;
        let git_check = if let Some(receipt) = &change.git_check {
            if change.kind != ChangeKind::Patch
                || receipt.recipe != rusted_types::project::Recipe::GitApplyCheck
                || receipt.exit_code != Some(0)
                || receipt.timed_out
            {
                return Err(Conflict);
            }
            Some(p.task.brief.limits)
        } else {
            None
        };
        let op = Operation::Apply {
            artifact: change.artifact.sha256.clone(),
            result: change.result.tree.clone(),
            git_check,
        };
        if !auth.approved_by_human()
            || change.accepted.is_some()
            || change.task_id != p.task.id
            || p.current.tree != change.base
            || auth.proposal()
                != &rusted_policy::project::proposal(&p.id, &p.current.tree, &op)
                    .map_err(|_| Conflict)?
        {
            return Err(Conflict);
        }
        let previous = self.source(&p.current)?;
        let candidate = self.source(&change.result)?;
        if digest(previous.diff(&candidate).as_bytes()) != change.diff {
            return Err(Conflict);
        }
        self.read(&change.artifact.sha256)?;
        change.accepted = Some(true);
        p.current = change.result.clone();
        p.checkpoints.push(p.current.clone());
        Ok(())
    }

    /// Inspect all additions and modifications against the last observed host
    /// state. Removed files remain on the host, never silently deleted.
    pub fn transfer_scope(&self, p: &Project, grant: &WorkspaceGrant) -> Result<Operation> {
        if grant.mode != WorkspaceAccessMode::ReadWriteStaged
            || p.grant_digest.as_deref() != Some(&grant_identity(grant)?)
        {
            return Err(Invalid(
                "A matching read-write staged workspace grant is required.",
            ));
        }
        let (host, manifest) = SourceTree::from_grant(grant)?;
        let hash = manifest_identity(&manifest);
        if p.host.tree != host.identity()
            || p.host_manifest.as_deref() != Some(&hash)
            || p.git != SourceTree::git_identity(grant)
            || p.git_index
                .as_ref()
                .is_some_and(|index| SourceTree::git_index(grant).as_ref() != Some(index))
        {
            return Err(Invalid(
                "The host workspace changed. Preserve local edits and review a new snapshot first.",
            ));
        }
        let current = self.source(&p.current)?;
        current.check_scope(grant)?;
        // Host deletions are excluded. Validate the combined tree before a
        // review can be requested, including its file and byte limits.
        let after = host.overlay(current, false)?;
        let paths: Vec<_> = host.changes(&after).into_iter().map(|c| c.path).collect();
        if paths.is_empty() {
            return Err(Invalid("There are no additions or replacements to copy."));
        }
        Ok(Operation::CopyBack {
            grant: grant.grant_id.to_string(),
            manifest: hash,
            paths,
        })
    }

    /// Apply only matching, explicitly reviewed paths, and independently read
    /// the host result before advancing the recorded baseline.
    pub fn copy_back(
        &self,
        p: &mut Project,
        grant: &WorkspaceGrant,
        broker: &WorkspaceBroker,
        auth: AuthorizedToolCall,
        now: u64,
    ) -> Result<()> {
        let scope = self.transfer_scope(p, grant)?;
        if auth.proposal()
            != &rusted_policy::project::proposal(&p.id, &p.current.tree, &scope)
                .map_err(|_| Conflict)?
        {
            return Err(Conflict);
        }
        let Operation::CopyBack {
            manifest, paths, ..
        } = scope
        else {
            return Err(Conflict);
        };
        let (host, base) = SourceTree::from_grant(grant)?;
        if manifest_identity(&base) != manifest {
            return Err(Conflict);
        }
        let current = self.source(&p.current)?;
        let expected = host.overlay(current.clone(), false)?;
        // Ensure space for the new baseline before any host writes.
        let snapshot = self.snapshot(&expected, now)?;
        let stage = self.stage(&current)?;
        let mut plan = broker
            .prepare_copy_back(grant, &base, stage.path())?
            .suggested_plan;
        plan.selected_paths = paths
            .iter()
            .map(WorkspaceRelativePath::new)
            .collect::<std::result::Result<_, _>>()?;
        let receipt = broker.apply_copy_back(grant, &plan, stage.path(), &auth)?;
        let (after, post) = SourceTree::from_grant(grant)?;
        if post.manifest_hash != receipt.new_host_manifest_hash
            || receipt.applied_files != plan.selected_paths
            || after != expected
        {
            return Err(Invalid(
                "Host transfer needs reconciliation. Inspect the workspace and backup before continuing.",
            ));
        }
        p.host = snapshot;
        p.host.worktree = p.git_index.as_ref().map(|index| after.compare_index(index));
        p.host_manifest = Some(manifest_identity(&post));
        Ok(())
    }
}
