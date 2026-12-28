//! Project adapters consume one-use Rust authorizations. Execution, egress and
//! independent observations use the existing authenticated guest boundary.
use crate::CancellationToken;
use rusted_policy::{AuthorizedToolCall, project::proposal};
use rusted_types::{privacy::evidence_text, project::*};
use rusted_vm::{GuestRuntimeClient, NetworkEgressState};
use rusted_workspace::project::{MAX_TREE_BYTES, ProjectVault, SourceTree, check_path, digest};
use std::{
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::time::Instant;

pub mod browser;
pub mod dependencies;
pub mod personal;

const CHANNEL: Duration = Duration::from_secs(15);
type Result<T> = std::result::Result<T, &'static str>;

/// The durable claim binds the guest directory independently of user inputs.
#[must_use]
pub fn run_id(claim: &PendingOperation) -> String {
    digest(claim.request.approval_id.as_bytes())
}

/// Verify the actual tool token at the adapter, including the immutable tree.
pub fn authorize<'a>(p: &'a Project, auth: &AuthorizedToolCall) -> Result<&'a PendingOperation> {
    let scope = p
        .in_flight
        .as_ref()
        .ok_or("Missing durable dispatch claim.")?;
    if !auth.approved_by_human()
        || scope.request.task_id != p.task.id
        || auth.proposal()
            != &proposal(&p.id, &p.current.tree, &scope.operation).map_err(|_| "Invalid scope.")?
        || scope.request.arguments != auth.proposal().arguments
    {
        return Err("The approved scope does not match this project.");
    }
    Ok(scope)
}

/// A task may use the network for one reviewed operation. The host firewall
/// must independently confirm both transitions. Drop remains a last-resort deny.
pub struct Egress<'a> {
    guest: &'a dyn GuestRuntimeClient,
    closed: bool,
    session: Option<(String, String)>,
}

impl<'a> Egress<'a> {
    /// The operator may already have the VM online. That grants no authority
    /// to use a website. Bind the reviewed action to the exact session seen
    /// at approval time and never fall back to reconnecting a closed session.
    fn web(
        guest: &'a dyn GuestRuntimeClient,
        auth: &AuthorizedToolCall,
        id: &str,
        seconds: u64,
        owner: Option<&str>,
    ) -> Result<Self> {
        let Some(owner) = owner else {
            return Self::open(guest, auth, id, seconds);
        };
        if !auth.approved_by_human()
            || !matches!(
                auth.proposal().tool_name.as_str(),
                "project_browser" | "project_private"
            )
            || !auth
                .classification()
                .capabilities
                .contains(&rusted_types::Capability::GuestNetworkEgress)
            || !guest.is_host_firewall_enforced()
        {
            return Err("The website operation requires separate approval.");
        }
        guest
            .bind_session_web(owner, id, seconds)
            .map_err(|_| "VM internet changed. Review this operation again.")?;
        Ok(Self {
            guest,
            session: Some((owner.into(), id.into())),
            closed: false,
        })
    }

    /// Arm only for an explicitly approved operation that needs the network.
    pub fn open(
        guest: &'a dyn GuestRuntimeClient,
        auth: &AuthorizedToolCall,
        id: &str,
        seconds: u64,
    ) -> Result<Self> {
        if !auth.approved_by_human()
            || !auth
                .classification()
                .capabilities
                .contains(&rusted_types::Capability::GuestNetworkEgress)
            || !guest.is_host_firewall_enforced()
            || guest.verify_project_egress(false).is_err()
        {
            return Err("The independent guest firewall check failed. Network access is blocked.");
        }
        let lease = Self {
            guest,
            closed: false,
            session: None,
        };
        guest.begin_project_lease(id,seconds)
            .and_then(|_|guest.verify_project_egress(true))
            .map_err(|_|"Could not confirm timed guest access. Check that the updated network helper is installed.")?;
        Ok(lease)
    }

    /// Verify restoration even after a failed download or cancelled operation.
    pub fn close(mut self) -> Result<()> {
        if let Some((owner, run)) = &self.session {
            self.closed = true;
            return self.guest.unbind_session_web(owner, run).map_err(
                |_| "The VM internet session ended. Inspect the guest before continuing.",
            );
        }
        self.guest.try_set_egress_state(NetworkEgressState::Disabled)
            .and_then(|_|self.guest.verify_project_egress(false))
            .map_err(|_|"Guest egress revocation could not be verified. Stop the guest and inspect the host firewall.")?;
        self.closed = true;
        Ok(())
    }
}
impl Drop for Egress<'_> {
    fn drop(&mut self) {
        if !self.closed {
            if let Some((owner, run)) = &self.session {
                let _ = self.guest.unbind_session_web(owner, run);
                return;
            }
            let _ = self
                .guest
                .try_set_egress_state(NetworkEgressState::Disabled);
        }
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

async fn command(
    guest: &dyn GuestRuntimeClient,
    auth: &AuthorizedToolCall,
    req: GuestProcess,
    cancel: &CancellationToken,
) -> Result<CommandReceipt> {
    let ProcessAction::Start {
        recipe,
        seconds,
        output_bytes,
        ref cache,
    } = req.action
    else {
        return Err("Invalid command request.");
    };
    if recipe.cached() != cache.is_some()
        || cache
            .as_ref()
            .is_some_and(|c| !c.valid() || c.run == req.run)
        || recipe.install() && req.index != 0
    {
        return Err("Invalid dependency cache or command order.");
    }
    if cancel.is_cancelled() {
        return Err("Cancelled before guest command.");
    }
    let network = recipe
        .network()
        .then(|| Egress::open(guest, auth, &req.run, seconds))
        .transpose()?;
    let deadline = Duration::from_secs(seconds + 5);
    let response = tokio::select! {
        biased;
        ()=cancel.cancelled()=>None,
        result=tokio::time::timeout(deadline,guest.project_process(req.clone(),deadline))=>result.ok().and_then(|v|v.ok()),
    };
    if let Some(lease) = network {
        lease.close()?;
    }
    let Some(ProcessState::Finished { mut receipt }) = response else {
        let _ = guest
            .project_process(
                GuestProcess {
                    action: ProcessAction::Cancel,
                    ..req
                },
                Duration::from_secs(3),
            )
            .await;
        return Err(
            "Guest command interrupted or the V2 runner is unavailable. Inspect the guest receipt before retrying.",
        );
    };
    if receipt.recipe != recipe
        || receipt.lock.is_some()
        || receipt.cache.as_ref().is_some_and(|c| {
            !c.valid()
                || !recipe.install()
                || recipe.network() && c.run != req.run
                || recipe.cached() && Some(c) != cache.as_ref()
        })
        || recipe.cached() && receipt.exit_code == Some(0) && receipt.cache.is_none()
        || receipt.directory != format!("engineering/{}/source", req.run)
        || receipt.stderr.len() + receipt.stdout.len() > output_bytes
        || receipt.environment.len() > 128
        || (recipe == Recipe::Preview && receipt.exit_code == Some(0)) != receipt.preview.is_some()
    {
        return Err("Invalid guest receipt. No further command was dispatched.");
    }
    receipt.environment = evidence_text(&receipt.environment, 128);
    receipt.stdout = evidence_text(&receipt.stdout, output_bytes);
    receipt.stderr = evidence_text(&receipt.stderr, output_bytes);
    Ok(receipt)
}

/// Supported conditions are deliberately small. Free-form visual and functional
/// requirements remain unverified when no matching observation exists.
async fn observe(
    condition: &str,
    tree: &SourceTree,
    guest: Option<(&dyn GuestRuntimeClient, &str)>,
    receipts: &[CommandReceipt],
) -> Finding {
    let result = |passed, evidence: String| Finding {
        condition: condition.into(),
        passed,
        evidence,
    };
    if let Some(needle) = condition
        .strip_prefix("visible ")
        .filter(|s| !s.trim().is_empty())
    {
        let Some(preview) = receipts.iter().rev().find_map(|r| r.preview.as_deref()) else {
            return result(
                None,
                "Choose the guest preview to check visible text.".into(),
            );
        };
        let matched = preview.visible.contains(needle);
        return result(
            Some(matched),
            format!(
                "Guest viewport {} × {} · {} · PNG SHA-256 {}",
                preview.width,
                preview.height,
                if matched {
                    "Text observed"
                } else {
                    "Text absent from the captured labels"
                },
                preview.screenshot
            ),
        );
    }
    if let Some(needle) = condition
        .strip_prefix("output ")
        .filter(|s| !s.trim().is_empty())
    {
        let found = receipts
            .iter()
            .find(|r| r.exit_code == Some(0) && !r.truncated && r.stdout.contains(needle));
        return if let Some(r) = found {
            result(
                Some(true),
                format!(
                    "Observed in {} output, SHA-256 {}",
                    r.recipe.argv().join(" "),
                    digest(r.stdout.as_bytes())
                ),
            )
        } else if receipts.is_empty() || receipts.iter().any(|r| r.truncated) {
            result(None, "No complete command output to compare.".into())
        } else {
            result(
                Some(false),
                "Expected text missing from the command output.".into(),
            )
        };
    }
    let (name, expected) = if let Some(path) = condition.strip_prefix("file ") {
        (path, None)
    } else if let Some((path, text)) = condition
        .strip_prefix("contains ")
        .and_then(|s| s.split_once(" | "))
        .filter(|(_, s)| !s.is_empty())
    {
        (path, Some(text))
    } else {
        return result(None, "Needs an independent inspection.".into());
    };
    if check_path(name).is_err() {
        return result(
            None,
            "The requested path is outside the project profile.".into(),
        );
    }
    let owned;
    let bytes = if let Some((client, path)) = guest {
        match client
            .read_file(format!("{path}/{name}"), MAX_TREE_BYTES, CHANNEL)
            .await
        {
            Ok(data) if data.len() <= MAX_TREE_BYTES => {
                owned = data;
                owned.as_slice()
            }
            _ => return result(None, "A bounded guest read-back was unavailable.".into()),
        }
    } else if let Some(data) = tree.files().get(name) {
        data
    } else {
        return result(Some(false), "File absent from this checkpoint.".into());
    };
    let matches =
        expected.is_none_or(|needle| std::str::from_utf8(bytes).is_ok_and(|s| s.contains(needle)));
    let origin = if guest.is_some() {
        "Guest read-back"
    } else {
        "Checkpoint"
    };
    result(
        Some(matches),
        format!(
            "{origin} · {name} · {} bytes · SHA-256 {}",
            bytes.len(),
            digest(bytes)
        ),
    )
}

/// Run Git's independent dry run against a private, detached copy of the
/// approved base. The patch is a read-only mount outside the staged tree.
pub async fn check_patch(
    guest: &dyn GuestRuntimeClient,
    p: &Project,
    vault: ProjectVault,
    auth: &AuthorizedToolCall,
    cancel: &CancellationToken,
) -> Result<CommandReceipt> {
    let claim = authorize(p, auth)?;
    let Operation::Apply {
        artifact,
        result,
        git_check: Some(limits),
    } = &claim.operation
    else {
        return Err("This review does not authorize a guest Git check.");
    };
    if limits != &p.task.brief.limits
        || !matches!(guest.egress_state(), NetworkEgressState::Disabled)
        || p.changes.last().is_none_or(|c| {
            c.kind != ChangeKind::Patch
                || c.artifact.sha256 != *artifact
                || c.base != p.current.tree
                || c.result.tree != *result
                || c.accepted.is_some()
        })
    {
        return Err("The patch, base, network state or review scope changed.");
    }
    let run = run_id(claim);
    let hash = artifact.clone();
    let snapshot = p.current.clone();
    let deadline = Instant::now()
        + Duration::from_secs(
            limits
                .runtime_secs
                .saturating_sub(p.task.spent.runtime_secs),
        );
    let stage = async {
        let (base, bytes) = tokio::task::spawn_blocking(move || {
            let tree = vault.source(&snapshot)?;
            Ok::<_, rusted_workspace::project::ProjectError>((
                vault.stage(&tree)?,
                vault.read(&hash)?,
            ))
        })
        .await
        .map_err(|_| "Patch staging interrupted.")?
        .map_err(|_| "The patch or base is unavailable.")?;
        guest
            .transfer_to_guest(base.path(), &format!("engineering/{run}/source"), CHANNEL)
            .await
            .map_err(|_| "Could not stage the patch base.")?;
        guest
            .write_file(
                format!("engineering/{run}/build-home/candidate.patch"),
                bytes,
                true,
                CHANNEL,
            )
            .await
            .map_err(|_| "Could not stage the exact patch.")
    };
    tokio::select! {
        biased;
        ()=cancel.cancelled()=>return Err("Cancelled before the Git check."),
        result=tokio::time::timeout_at(deadline,stage)=>result.map_err(|_|"Git staging timed out.")??,
    }
    let seconds = limits
        .command_secs
        .min(deadline.saturating_duration_since(Instant::now()).as_secs());
    if seconds == 0 {
        return Err("Git check deadline reached.");
    }
    command(
        guest,
        auth,
        GuestProcess {
            run,
            index: 0,
            action: ProcessAction::Start {
                recipe: Recipe::GitApplyCheck,
                cache: None,
                seconds,
                output_bytes: limits.output_bytes,
            },
        },
        cancel,
    )
    .await
}

/// Run this approval's recipes exactly once, stopping at the first failure.
/// With no recipes, compare the immutable local files without starting a guest.
pub async fn run_checks(
    guest: Arc<dyn GuestRuntimeClient>,
    p: &Project,
    vault: ProjectVault,
    auth: AuthorizedToolCall,
    cancel: &CancellationToken,
) -> Result<CheckReport> {
    let claim = authorize(p, &auth)?;
    let Operation::Check {
        recipes,
        limits,
        cache,
    } = &claim.operation
    else {
        return Err("The operation is not a guest check.");
    };
    if recipes != &p.task.brief.checks || limits != &p.task.brief.limits {
        return Err("Check settings changed.");
    }
    let run = run_id(claim);
    let path = format!("engineering/{run}/source");
    let snapshot = p.current.clone();
    let needs_guest = !recipes.is_empty();
    let checkpoints = vault.clone();
    let (tree, stage) = tokio::task::spawn_blocking(move || {
        let tree = vault.source(&snapshot)?;
        let stage = if needs_guest {
            Some(vault.stage(&tree)?)
        } else {
            None
        };
        Ok::<_, rusted_workspace::project::ProjectError>((tree, stage))
    })
    .await
    .map_err(|_| "Staging task interrupted.")?
    .map_err(|_| "Could not verify and stage this checkpoint.")?;
    let deadline = Instant::now()
        + Duration::from_secs(
            limits
                .runtime_secs
                .saturating_sub(p.task.spent.runtime_secs),
        );
    let mut commands = Vec::new();
    let mut screenshot = None;
    if let Some(stage) = stage {
        if !matches!(guest.egress_state(), NetworkEgressState::Disabled) {
            return Err("Checks require the default-denied guest profile.");
        }
        let mut lock = dependencies::preflight(&tree, recipes)?;
        if dependencies::select_cache(&p.reports, recipes, lock.as_ref())?.as_ref()
            != cache.as_ref()
        {
            return Err("Dependency cache changed. Review the check again.");
        }
        tokio::select! {
            biased;
            ()=cancel.cancelled()=>return Err("Cancelled before staging finished."),
            result=guest.transfer_to_guest(stage.path(),&path,CHANNEL)=>result.map_err(|_|"Failed to stage the checkpoint in the guest.")?,
        }
        for (index, recipe) in recipes.iter().copied().enumerate() {
            let seconds = limits
                .command_secs
                .min(deadline.saturating_duration_since(Instant::now()).as_secs());
            if seconds == 0 {
                return Err("Task runtime exhausted. Review the guest before continuing.");
            }
            let req = GuestProcess {
                run: run.clone(),
                index: index as u8,
                action: ProcessAction::Start {
                    recipe,
                    cache: if index == 0 { cache.clone() } else { None },
                    seconds,
                    output_bytes: limits.output_bytes,
                },
            };
            let mut receipt = command(guest.as_ref(), &auth, req, cancel).await?;
            if recipe.install()
                && let Some(mut checked) = lock.take()
            {
                let read =
                    guest.read_file(format!("{path}/{}", checked.name), MAX_TREE_BYTES, CHANNEL);
                if let Ok(Ok(bytes)) = tokio::time::timeout_at(deadline, read).await
                    && bytes.len() <= MAX_TREE_BYTES
                {
                    checked.after = Some(digest(&bytes));
                }
                receipt.lock = Some(Box::new(checked));
            }
            if let Some(preview) = &mut receipt.preview {
                validate_preview(preview, limits.output_bytes)?;
                let bytes = tokio::select! {
                    biased;
                    ()=cancel.cancelled()=>return Err("Cancelled while receiving the screenshot."),
                    response=tokio::time::timeout_at(deadline,guest.read_file(format!("engineering/{run}/preview.png"),MAX_TREE_BYTES,CHANNEL))=>
                        response.map_err(|_|"Preview exceeded the task deadline.")?.map_err(|_|"Guest preview image is unavailable.")?,
                };
                let store = checkpoints.clone();
                let evidence = preview.clone();
                screenshot = Some(
                    tokio::task::spawn_blocking(move || store_preview(&store, &evidence, &bytes))
                        .await
                        .map_err(|_| "Preview verification interrupted.")??,
                );
            }
            let stop = !receipt.successful();
            commands.push(receipt);
            if stop {
                break;
            }
        }
    }
    let mut findings = Vec::new();
    for condition in &p.task.brief.criteria {
        let target = needs_guest.then_some((guest.as_ref(), path.as_str()));
        let finding = tokio::select! {
            biased;
            ()=cancel.cancelled()=>return Err("Cancelled while collecting evidence."),
            result=tokio::time::timeout_at(deadline,observe(condition,&tree,target,&commands))=>result.map_err(|_|"Task deadline reached during observation.")?,
        };
        findings.push(finding);
    }
    Ok(CheckReport {
        approval_id: claim.request.approval_id.clone(),
        task_id: p.task.id.clone(),
        tree: p.current.tree.clone(),
        commands,
        findings,
        screenshot,
        observed_at: now(),
    })
}

/// Revalidate the guest's bounded visible text and metadata before rendering.
pub fn validate_preview(p: &mut Preview, limit: usize) -> Result<()> {
    if !matches!(
        p.entry.as_str(),
        "index.html" | "dist/index.html" | "build/index.html" | "out/index.html"
    ) || p.port < 1024
        || p.visible.len() > limit.min(16384)
        || !rusted_policy::project::is_digest(&p.screenshot)
        || !(160..=2560).contains(&p.width)
        || !(120..=1600).contains(&p.height)
        || rusted_types::privacy::sensitive(&p.visible)
    {
        return Err("Invalid guest viewport receipt.");
    }
    p.visible = evidence_text(&p.visible, limit);
    if let Some(text) = &p.ocr {
        if text.len() > limit.min(4096) || rusted_types::privacy::sensitive(text) {
            return Err("Invalid OCR receipt.");
        }
        p.ocr = Some(evidence_text(text, limit.min(4096)));
    }
    Ok(())
}

fn store_preview(vault: &ProjectVault, p: &Preview, data: &[u8]) -> Result<String> {
    if data.len() > MAX_TREE_BYTES || digest(data) != p.screenshot {
        return Err("Screenshot hash mismatch.");
    }
    let mut reader =
        image::ImageReader::with_format(std::io::Cursor::new(data), image::ImageFormat::Png);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(u32::from(p.width));
    limits.max_image_height = Some(u32::from(p.height));
    limits.max_alloc = Some(48 * 1024 * 1024);
    reader.limits(limits);
    let png = reader
        .decode()
        .map_err(|_| "Malformed or oversized screenshot.")?;
    if png.width() != u32::from(p.width) || png.height() != u32::from(p.height) {
        return Err("Screenshot dimensions changed.");
    }
    vault
        .put(data)
        .map_err(|_| "Cannot save verified preview evidence.")
}
