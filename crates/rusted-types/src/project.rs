//! Versioned local engineering projects. The API carries opaque IDs, hashes
//! and review data. No host root, browser credential or shell string is accepted.

use crate::{ApprovalRequest, TaskId, TaskPlan, TaskState};
use serde::{Deserialize, Serialize};

/// Shared by the guest transfer, workspace inspection and reviewed website
/// prompt. A stored archive has additional room for metadata.
pub mod limits {
    /// Largest whole UTF-8 document shown by the compact text editor.
    pub const MAX_EDIT_BYTES: usize = 64 * 1024;
    /// Maximum entries mounted in the workspace sidebar.
    pub const RECENT_PROJECTS: usize = 8;
    /// Maximum results rendered on a directory page.
    pub const PROJECT_PAGE: usize = 20;
    /// Expanded source tree or maximum single browser transfer.
    pub const MAX_TREE_BYTES: usize = 2 * 1024 * 1024;
    /// Archive storage permits headers in addition to payloads.
    pub const MAX_PACKAGE_BYTES: usize = MAX_TREE_BYTES + 256 * 1024;
    /// Maximum number of files sent to the guest.
    pub const MAX_FILES: usize = 256;
    /// Maximum number of slash-separated components per project path.
    pub const MAX_DEPTH: usize = 16;
    /// Guest-only compressed dependencies and registry metadata per reviewed install.
    pub const CACHE_BYTES: u64 = 64 * 1024 * 1024;
    /// Bound directory traversal and hashing work before an offline run.
    pub const CACHE_FILES: u32 = 4096;
}

/// Strictly bounded choices, including on the guest side of the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Recipe {
    /// Check Rust source formatting.
    CargoFmt,
    /// Lint Rust targets with cached dependencies.
    CargoClippy,
    /// Compile a Rust project using its lockfile.
    CargoBuild,
    /// Run locked Rust tests.
    CargoTest,
    /// Fetch locked Cargo dependencies in an approved online step.
    CargoFetch,
    /// Install locked npm packages without lifecycle scripts.
    NpmCi,
    /// Reuse packaged Cargo dependencies from a matching project receipt.
    CargoCached,
    /// Install only from the verified guest cache, without lifecycle scripts.
    NpmCached,
    /// Run the reviewed project lint script.
    NpmLint,
    /// Run the reviewed project build script.
    NpmBuild,
    /// Run the reviewed project test script.
    NpmTest,
    /// Run tests using the guest's pytest installation.
    Pytest,
    /// Run Go unit tests with immutable dependencies.
    GoTest,
    /// Run the reviewed Makefile test target.
    MakeTest,
    /// Run a syntax check on a guest-side project entry file.
    NodeCheck,
    /// Run the sole default Rust binary from a locked project.
    CargoRun,
    /// Run the reviewed Makefile run target.
    MakeRun,
    /// Serve and inspect a built web page on guest loopback.
    Preview,
    /// Internal dry run. Only valid as part of a reviewed unified diff.
    GitApplyCheck,
}

impl Recipe {
    /// Stable form indices. Dependency steps are selected separately and run first.
    pub const ALL: [Self; 18] = [
        Self::CargoFetch,
        Self::CargoFmt,
        Self::CargoClippy,
        Self::CargoBuild,
        Self::CargoTest,
        Self::NpmCi,
        Self::NpmLint,
        Self::NpmBuild,
        Self::NpmTest,
        Self::Pytest,
        Self::GoTest,
        Self::MakeTest,
        Self::NodeCheck,
        Self::CargoRun,
        Self::MakeRun,
        Self::Preview,
        Self::CargoCached,
        Self::NpmCached,
    ];

    /// An immutable executable and argument vector. No shell parsing.
    #[must_use]
    pub const fn argv(self) -> &'static [&'static str] {
        match self {
            Self::CargoFmt => &["cargo", "fmt", "--all", "--", "--check"],
            Self::CargoClippy => &[
                "cargo",
                "clippy",
                "--frozen",
                "--all-targets",
                "--",
                "-D",
                "warnings",
            ],
            Self::CargoBuild => &["cargo", "build", "--frozen"],
            Self::CargoTest => &["cargo", "test", "--frozen"],
            Self::CargoFetch => &["cargo", "fetch", "--locked"],
            Self::NpmCi => &["npm", "ci", "--ignore-scripts", "--no-audit", "--no-fund"],
            Self::CargoCached => &["cargo", "fetch", "--frozen"],
            Self::NpmCached => &[
                "npm",
                "ci",
                "--offline",
                "--ignore-scripts",
                "--no-audit",
                "--no-fund",
            ],
            Self::NpmLint => &["npm", "run", "lint"],
            Self::NpmBuild => &["npm", "run", "build"],
            Self::NpmTest => &["npm", "test"],
            Self::Pytest => &["pytest", "-q"],
            Self::GoTest => &["go", "test", "-mod=readonly", "./..."],
            Self::MakeTest => &["make", "test"],
            Self::NodeCheck => &["node", "--check", "index.js"],
            Self::CargoRun => &["cargo", "run", "--frozen"],
            Self::MakeRun => &["make", "run"],
            Self::Preview => &["rusted-guest-agent", "preview", "index.html"],
            Self::GitApplyCheck => &[
                "git",
                "apply",
                "--check",
                "--whitespace=nowarn",
                "/candidate.patch",
            ],
        }
    }

    /// Only these steps can receive outbound access. All others are offline.
    #[must_use]
    pub const fn network(self) -> bool {
        matches!(self, Self::NpmCi | Self::CargoFetch)
    }

    /// Requires a project-scoped package receipt with the same manifests and lockfile.
    #[must_use]
    pub const fn cached(self) -> bool {
        matches!(self, Self::NpmCached | Self::CargoCached)
    }

    /// Only one dependency operation may run, before any build script.
    #[must_use]
    pub const fn install(self) -> bool {
        self.network() || self.cached()
    }
}

/// User-defined hard caps per engineering objective.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Budgets {
    /// Browser prompt turns.
    pub turns: u16,
    /// Accepted change sets.
    pub patches: u16,
    /// Guest processes.
    pub commands: u16,
    /// Total approved downloaded bytes.
    pub download_bytes: u64,
    /// Seconds of active execution per task.
    pub runtime_secs: u64,
    /// Seconds for one command.
    pub command_secs: u64,
    /// Seconds to wait for a browser result.
    pub browser_secs: u64,
    /// Combined captured bytes per process.
    pub output_bytes: usize,
}

impl Default for Budgets {
    fn default() -> Self {
        Self {
            turns: 4,
            patches: 6,
            commands: 16,
            download_bytes: 8 * 1024 * 1024,
            runtime_secs: 1800,
            command_secs: 90,
            browser_secs: 240,
            output_bytes: 16384,
        }
    }
}

/// Counters accrue before any non-idempotent dispatch.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Spent {
    /// Outbound messages attempted.
    pub turns: u16,
    /// Checkpoints accepted.
    pub patches: u16,
    /// Commands attempted.
    pub commands: u16,
    /// Artifact bytes received.
    pub download_bytes: u64,
    /// Runtime charged to this objective.
    pub runtime_secs: u64,
}

/// User-selected reasoning mode. Selecting a website never grants egress.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reasoning {
    /// Guest tools and available embedded inference.
    #[default]
    Local,
    /// Explicitly selected access through the visible guest browser.
    ChatGptWeb,
}

/// Explicit project instructions and intended acceptance checks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Brief {
    /// Natural language objective.
    pub objective: String,
    /// User-supplied background, constraints and authority rules.
    pub dossier: String,
    /// One observable condition per line.
    pub criteria: Vec<String>,
    /// Commands to execute in this order.
    pub checks: Vec<Recipe>,
    /// Local or connected assistance.
    pub mode: Reasoning,
    /// Hard execution limits.
    #[serde(default)]
    pub limits: Budgets,
    /// Optional allowlist of project-relative paths or directory prefixes ending in /.
    #[serde(default)]
    pub scope: Vec<String>,
}

/// Optional visible website routing details, never credentials.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Conversation {
    /// Human-readable local account label.
    pub account: String,
    /// Dedicated guest browser profile label.
    pub profile: String,
    /// Exact allowlisted conversation URL, empty for a new chat.
    pub url: String,
    /// Explicit choice of a separate, signed-out browser. Absence preserves
    /// account mode, including the exact serialized input of older approvals.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signed_out: Option<SignedOutChat>,
}

/// A signed-out website can keep a conversation at the same URL as a blank
/// editor. Retain digests of the visible exchange, never cookies or session IDs.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedOutChat {
    /// None requires a blank chat. A follow-up requires both visible messages.
    pub previous: Option<Box<VisibleExchange>>,
}

/// SHA-256 digests from one observed, submitted turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VisibleExchange {
    /// Fingerprint of a signed-out chat route. None means the homepage.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
    /// Exact submitted user message.
    pub prompt: String,
    /// Stable assistant reply.
    pub response: String,
}

impl Conversation {
    /// Signed-out profiles are minted for a single project. A caller cannot
    /// reinterpret a missing account label as permission to use a public chat.
    #[must_use]
    pub fn valid_access(&self) -> bool {
        let Some(chat) = &self.signed_out else {
            return !self.account.trim().is_empty() && !self.profile.is_empty();
        };
        let hex = |s: &str, len: usize| {
            s.len() == len
                && s.bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        };
        self.account.is_empty()
            && self.url.is_empty()
            && self
                .profile
                .strip_prefix("guest-")
                .is_some_and(|s| hex(s, 32))
            && chat.previous.as_ref().is_none_or(|pair| {
                hex(&pair.prompt, 64)
                    && hex(&pair.response, 64)
                    && pair.location.as_ref().is_none_or(|id| hex(id, 64))
            })
    }

    /// Profile names live in distinct guest directories for each access mode.
    #[must_use]
    pub fn same_browser(&self, other: &Self) -> bool {
        self.signed_out.is_some() == other.signed_out.is_some()
            && self.profile == other.profile
            && self.account == other.account
    }

    /// Additional check for a temporary website session. In account mode the
    /// exact URL and visible account are independently verified on every step.
    #[must_use]
    pub fn matches_visible(&self, user: Option<&str>, reply: Option<&str>) -> bool {
        self.signed_out
            .as_ref()
            .is_none_or(|chat| match &chat.previous {
                None => user.is_none() && reply.is_none(),
                Some(pair) => user == Some(&pair.prompt) && reply == Some(&pair.response),
            })
    }

    /// A completed chat needs a stable link or a temporary session with an
    /// observed exchange. An empty URL never identifies an account chat.
    #[must_use]
    pub fn can_retrieve(&self, response: &str) -> bool {
        match &self.signed_out {
            None => crate::web::conversation_url(&self.url),
            Some(chat) => chat
                .previous
                .as_ref()
                .is_some_and(|p| p.response == response),
        }
    }
}

/// Input for a new dossier.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewProject {
    /// Local references selected at intake. They are never attached implicitly.
    #[serde(default)]
    pub references: Vec<(String, Vec<u8>)>,
    /// User-facing project name.
    pub name: String,
    /// Opaque, previously configured grant. None creates an isolated blank project.
    pub grant: Option<String>,
    /// Authoritative starting objective.
    pub brief: Brief,
    /// Optional connected channel.
    #[serde(default)]
    pub conversation: Conversation,
}

/// A reference file or download kept in the per-project private store.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectFile {
    /// Display name only.
    pub name: String,
    /// Content address.
    pub sha256: String,
    /// Raw bytes.
    pub size: u64,
    /// Local time of receipt.
    pub received_at: u64,
}

/// Git stage-zero blob identifiers within the workspace grant at intake.
/// These are used for display. Approval always uses the SHA-256 source tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitIndex {
    /// Keyed by granted relative path. The value is a Git object ID.
    pub blobs: std::collections::BTreeMap<String, String>,
    /// Regular files marked executable in the index.
    pub executable: std::collections::BTreeSet<String>,
}

/// Byte-for-byte comparison to the frozen Git index. No Git filters,
/// attributes or ignore rules are executed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct WorktreeStatus {
    /// Tracked files with different raw contents.
    pub modified: Vec<String>,
    /// Present only in the source tree, potentially including ignored files.
    pub untracked: Vec<String>,
    /// In the index but absent from the source tree.
    pub missing: Vec<String>,
}

/// Immutable source snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    /// Canonical source-tree digest.
    pub tree: String,
    /// Private ZIP digest.
    pub archive: String,
    /// Regular files in this snapshot.
    pub files: Vec<String>,
    /// Instructions, scripts and build declarations to review.
    pub inspect: Vec<String>,
    /// Worktree comparison against the original scoped index, if recognized.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<WorktreeStatus>,
    /// Creation time.
    pub created_at: u64,
}

/// The effective change type, independent of the filename extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    /// First archive into an empty tree.
    Base,
    /// Unified diff with exact hunk context.
    Patch,
    /// Changed files overlaid on the current tree.
    Overlay,
    /// Complete archive replacement, including staged removals.
    Replacement,
    /// One path, explicitly selected by the operator.
    File,
    /// Revisit an earlier immutable tree, retaining history.
    Restore,
}

/// A deterministic preview bound to one checkpoint and one exact incoming artifact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeSet {
    /// Originating objective.
    pub task_id: TaskId,
    /// Original bytes and acquisition timestamp.
    pub artifact: ProjectFile,
    /// Origin, e.g. a website response digest or local upload.
    pub source: String,
    /// Effective kind.
    pub kind: ChangeKind,
    /// Required tree before application.
    pub base: String,
    /// Candidate snapshot after a successful dry run.
    pub result: Snapshot,
    /// Exact changes with before/after digests.
    pub changes: Vec<ChangedPath>,
    /// Digest of the complete textual comparison.
    pub diff: String,
    /// Guest-side Git dry run when the VM is available for an incoming patch.
    #[serde(default)]
    pub git_check: Option<CommandReceipt>,
    /// True on acceptance, false on rejection, absent until review.
    pub accepted: Option<bool>,
}

/// One entry in the review manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangedPath {
    /// Relative project path.
    pub path: String,
    /// None for additions.
    pub before: Option<String>,
    /// None for staged deletions.
    pub after: Option<String>,
}

/// Evidence for an individual acceptance condition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    /// Exact operator condition.
    pub condition: String,
    /// True for a match, false for a mismatch, absent when unverified.
    pub passed: Option<bool>,
    /// Independent evidence or reason a check was not possible.
    pub evidence: String,
}

/// Independent observation of a registry install's reviewed lockfile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DependencyLock {
    /// Project-relative lock filename.
    pub name: String,
    /// Digest of the preflighted manifest.
    pub before: String,
    /// Digest of the project's package declarations before execution.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub manifests: String,
    /// Digest read back after the guest command and egress revocation.
    pub after: Option<String>,
}

/// Identity of a bounded package snapshot kept only in the isolated guest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackageCache {
    /// Original installation's guest run. Never an arbitrary path.
    pub run: String,
    /// SHA-256 of each relative path, length and file contents in sorted order.
    pub sha256: String,
    /// Total size in bytes.
    pub bytes: u64,
    /// Count of regular files.
    pub files: u32,
}

impl PackageCache {
    /// Validate the data received over the wire before any filesystem lookup.
    #[must_use]
    pub fn valid(&self) -> bool {
        let hex = |s: &str| {
            s.len() == 64
                && s.bytes()
                    .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        };
        hex(&self.run)
            && hex(&self.sha256)
            && (1..=limits::CACHE_BYTES).contains(&self.bytes)
            && (1..=limits::CACHE_FILES).contains(&self.files)
    }
}

/// Single typed guest command receipt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandReceipt {
    /// Optional sealed registry inputs. Offline reuse must return the exact approved receipt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache: Option<Box<PackageCache>>,
    /// Filled by the controller on approved, locked installs.
    #[serde(default)]
    pub lock: Option<Box<DependencyLock>>,
    /// Visible web evidence for a guest preview only.
    #[serde(default)]
    pub preview: Option<Box<Preview>>,
    /// Exact approved executable and flags.
    pub recipe: Recipe,
    /// Task-specific guest working directory.
    pub directory: String,
    /// Isolated environment identifier.
    pub environment: String,
    /// Exit code, absent on interruption.
    pub exit_code: Option<i32>,
    /// Wall clock measured by the guest.
    pub duration_ms: u64,
    /// Bounded and screened streams.
    pub stdout: String,
    /// Bounded and screened diagnostic stream.
    pub stderr: String,
    /// Whether excess output was discarded.
    pub truncated: bool,
    /// True only on an observed deadline.
    pub timed_out: bool,
}

impl CommandReceipt {
    /// Any dependency step needs evidence of an unchanged, readable lockfile.
    #[must_use]
    pub fn successful(&self) -> bool {
        !self.timed_out
            && self.exit_code == Some(0)
            && (!self.recipe.cached() || self.cache.as_ref().is_some_and(|c| c.valid()))
            && (!self.recipe.install()
                || self
                    .lock
                    .as_ref()
                    .is_some_and(|l| l.after.as_ref() == Some(&l.before)))
    }
}

/// Browser evidence bound to the guest's isolated loopback server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Preview {
    /// Actual TCP port allocated by the guest OS.
    pub port: u16,
    /// Project-relative HTML root.
    pub entry: String,
    /// Visible accessible labels and text within the viewport.
    pub visible: String,
    /// Optional unverified legacy OCR of this screenshot, for local review only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ocr: Option<String>,
    /// Hash of the exact PNG captured from the owned browser window.
    pub screenshot: String,
    /// Captured window width.
    pub width: u16,
    /// Captured window height.
    pub height: u16,
}

/// A completed check attempt for a particular immutable tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckReport {
    /// Policy request for the exact execution, also used for receipt lookup.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub approval_id: String,
    /// Source objective.
    pub task_id: TaskId,
    /// Checked source tree.
    pub tree: String,
    /// Guest command outcomes.
    pub commands: Vec<CommandReceipt>,
    /// Independent condition checks.
    pub findings: Vec<Finding>,
    /// Optional screenshot stored as an integrity-checked PNG.
    pub screenshot: Option<String>,
    /// When observations were taken.
    pub observed_at: u64,
}

/// Visible response state. Ambiguity always pauses further interaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrowserStatus {
    /// Verified account and empty or idle composer.
    Ready,
    /// Sign in by hand.
    SignIn,
    /// Human interaction required.
    Challenge,
    /// Waiting for model generation.
    Generating,
    /// Visible response ended normally.
    Complete,
    /// Refusal or safety warning.
    Refused,
    /// Site returned an error or incomplete generation.
    Incomplete,
    /// Observable controls or account selection do not match.
    Ambiguous,
    /// Cannot reach the reasoning website.
    Offline,
    /// Submission may have occurred. Observe before continuing.
    Uncertain,
}

/// How a structured text response was handled. The archive is constructed
/// locally from the validated files, never represented as a site download.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceReply {
    /// An untrusted, reviewable archive was created and hashed.
    Packaged {
        /// Number of complete files extracted from the response.
        files: u8,
    },
    /// No proposed bytes were admitted to the project vault.
    Rejected,
}

/// A website turn records provenance without importing a browser profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserTurn {
    /// Durable authorization, also the source of the guest run directory.
    #[serde(default)]
    pub approval_id: String,
    /// Approved guest account and profile at the time of this turn.
    #[serde(default)]
    pub account: String,
    /// A temporary browser conversation without a signed-in account.
    #[serde(default)]
    pub signed_out: bool,
    /// Only the digest of a temporary location may leave the guest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temporary_location: Option<String>,
    /// Guest browser profile label, never the browser's private data.
    #[serde(default)]
    pub profile: String,
    /// Unique task and review identity.
    pub task_id: TaskId,
    /// Prompt hash.
    pub prompt: String,
    /// Original per-turn download ceiling. A smaller remaining quota after
    /// an interruption must not make a repeated handoff look like new work.
    #[serde(default)]
    pub approved_bytes: Option<u64>,
    /// Source checkpoint at observation or dispatch.
    pub base: String,
    /// Whether an irreversible submission may have been dispatched.
    pub submitted: bool,
    /// Digest of the most recent visible user message, if observable.
    pub observed_prompt: Option<String>,
    /// Exact uploaded snapshots.
    pub references: Vec<ProjectFile>,
    /// Visible destination.
    pub conversation: String,
    /// Terminal or interrupted state.
    pub status: BrowserStatus,
    /// Visible reply digest.
    pub response: Option<String>,
    /// A bounded visible response excerpt, never an instruction.
    pub excerpt: Option<String>,
    /// Names found in this assistant response.
    pub downloads: Vec<String>,
    /// Only present when the site returned text in lieu of a download.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_reply: Option<SourceReply>,
    /// Verified downloads or the archive derived from a text reply.
    /// No file is applied implicitly.
    pub artifacts: Vec<ProjectFile>,
    /// Metadata only. Invalid or sensitive downloads never enter the vault.
    #[serde(default)]
    pub rejected: Vec<ProjectFile>,
    /// Once a click may have happened, only observation of its inbox is safe.
    #[serde(default)]
    pub collecting: Option<String>,
    /// UTC seconds.
    pub at: u64,
}

/// A bounded, offline consultation with the local model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdviceKind {
    /// Plan the current objective with its acceptance criteria.
    Plan,
    /// Interpret recorded output and suggest a next step.
    Diagnose,
    /// Review the latest guest preview for this checkpoint.
    Vision,
    /// Propose an entire small source file for explicit review.
    Draft,
}

impl AdviceKind {
    /// Short label used consistently in review and history.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Plan => "Plan the work",
            Self::Diagnose => "Explain check results",
            Self::Vision => "Inspect the latest preview",
            Self::Draft => "Draft a file",
        }
    }
}

/// Local input has no facility to name external tools or host paths.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdviceRequest {
    /// Intended role.
    pub purpose: AdviceKind,
    /// Optional follow-up instruction.
    pub question: String,
    /// Single project-relative file for a draft or additional context.
    pub path: Option<String>,
}

/// Process and device measurements for a single accepted model response.
/// Empty samples mean that no reliable measurement was available.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalRunMetrics {
    /// Text input with chat-template overhead, excluding soft image tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_input_tokens: Option<usize>,
    /// The supporting evidence was shortened to fit the local context window.
    #[serde(default)]
    pub condensed_context: bool,
    /// A model was already loaded at the start of this request.
    pub resident_at_start: bool,
    /// Wait for the loader, including validation and a possible initial load.
    pub load_wait_ms: u64,
    /// Time waiting for inference, including prompt processing.
    pub inference_ms: u64,
    /// Process resident set before the request, in KiB.
    pub rss_before_kib: Option<u64>,
    /// Process resident set on return, in KiB.
    pub rss_after_kib: Option<u64>,
    /// High-water mark over this process's lifetime, in KiB.
    pub process_peak_kib: Option<u64>,
    /// Free device memory after CUDA inference, minimum across allowed GPUs.
    pub free_vram_mib: Option<u64>,
}

/// Reproducible local configuration for a single piece of advice. Asset names
/// are relative to the public model layout, never the operator's filesystem.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalModelTrace {
    /// Operator-selected layer count for CUDA. None means automatic or CPU.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_layers: Option<usize>,
    /// Tokenizer and chat template repository and revision.
    pub metadata: String,
    /// Effective tokenizer selected by the pinned loader for the verified files.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokenizer: Option<String>,
    /// Named model, projector, tokenizer, template and configuration digests.
    pub assets: std::collections::BTreeMap<String, String>,
    /// Configured compute backend.
    pub backend: crate::InferenceBackendKind,
    /// Context bound configured for the resident model.
    pub context_length: u32,
    /// Actual serialized SamplingProfile after the role's token ceiling.
    pub sampling: serde_json::Value,
    /// Earlier checkpoints do not include per-request performance samples.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metrics: Option<LocalRunMetrics>,
    /// Runtime counters, when the backend supplied them.
    pub usage: Option<crate::TokenUsage>,
    /// System headroom before requesting the model, excluding swap.
    pub available_before_mib: Option<u64>,
    /// System headroom after obtaining the answer, excluding swap.
    pub available_after_mib: Option<u64>,
}

/// Untrusted model response, kept apart from command and acceptance evidence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Advice {
    /// Source objective.
    pub task_id: TaskId,
    /// Original inputs.
    pub request: AdviceRequest,
    /// Model identity.
    pub model: String,
    /// Captured since V2. Older suggestions lack the detailed runtime record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime: Option<LocalModelTrace>,
    /// Base tree hash.
    pub tree: String,
    /// Source screenshot, when applicable.
    pub screenshot: Option<String>,
    /// Untrusted, bounded plain text.
    pub answer: String,
    /// End-to-end inference latency.
    pub duration_ms: u64,
    /// Observation time.
    pub at: u64,
}

/// Protected steps represented as data. Transfers use content addresses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Operation {
    /// Reviewed personal workflow. Only an exact fingerprint enters policy logs.
    Private {
        /// One bounded visible action.
        purpose: crate::personal::Purpose,
        /// SHA-256 binding of material and any prior proof.
        fingerprint: String,
        /// Maximum lifetime of network access.
        seconds: u64,
    },
    /// Use resident local inference without tools or connectivity.
    Consult {
        /// Exact role, question and optional file.
        request: AdviceRequest,
        /// One optional verified guest preview.
        screenshot: Option<String>,
        /// Absolute upper bound for this request, including load.
        seconds: u64,
    },
    /// Accept a staged change without touching the host tree.
    Apply {
        /// Digest of the input artifact.
        artifact: String,
        /// Resulting source digest.
        result: String,
        /// Authorize one additional offline Git dry run in the isolated guest.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        git_check: Option<Budgets>,
    },
    /// Execute exact fixed recipes in a fresh guest staging directory.
    Check {
        /// Ordered recipe list.
        recipes: Vec<Recipe>,
        /// Bound to this approval only for an explicit offline install.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cache: Option<Box<PackageCache>>,
        /// Guest and task limits.
        limits: Budgets,
    },
    /// Open, submit or reconcile a single website turn.
    Browser {
        /// Visible destination and local profile.
        destination: Conversation,
        /// Give the operator a bounded private browser window, without automation.
        #[serde(default)]
        manual: bool,
        /// Download only a separately reviewed (reply hash, filename) pair.
        #[serde(default)]
        retrieve: Option<(String, String)>,
        /// Previous guest run and exact prompt or reply to inspect without
        /// submitting a second message or activating a second download.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        prior: Option<(String, String)>,
        /// Digest of exact material to send, absent for observation.
        prompt: Option<String>,
        /// Approved attachment names and hashes only.
        references: Vec<ProjectFile>,
        /// Maximum waiting time.
        wait_secs: u64,
        /// Maximum download size.
        max_bytes: u64,
    },
    /// Reviewed host additions and replacements only.
    CopyBack {
        /// Opaque registered grant.
        grant: String,
        /// Original manifest fingerprint.
        manifest: String,
        /// Changed files the operator has reviewed.
        paths: Vec<String>,
    },
    /// Permanently remove only local project records and private blobs.
    Delete,
}

impl Operation {
    /// Whether approval must wait for a working guest. File-only checks,
    /// host transfers and local consultations do not dispatch guest actions.
    #[must_use]
    pub fn needs_guest(&self) -> bool {
        match self {
            Self::Check { recipes, .. } => !recipes.is_empty(),
            Self::Browser { .. } | Self::Private { .. } => true,
            Self::Apply { git_check, .. } => git_check.is_some(),
            Self::Consult { .. } | Self::CopyBack { .. } | Self::Delete => false,
        }
    }
}

/// Durable request with immutable arguments for one exact review.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingOperation {
    /// Validated capability, expiry and step.
    pub request: ApprovalRequest,
    /// Exact logical operation.
    pub operation: Operation,
}

/// One objective in a project. A new objective never mutates a terminal task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineeringTask {
    /// Stable task identity.
    pub id: TaskId,
    /// Per-task instructions.
    pub brief: Brief,
    /// Current lifecycle state.
    pub state: TaskState,
    /// Validated task plan.
    pub plan: TaskPlan,
    /// Explicit resource usage.
    pub spent: Spent,
    /// Terminal outcome or next step.
    pub note: String,
    /// Created UTC seconds.
    pub created_at: u64,
}

/// Persisted project state. Bytes live in a private content-addressed vault.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    /// Optional, operator-only information kept out of engineering handoffs.
    #[serde(default)]
    pub personal: crate::personal::Personal,
    /// Serialization version.
    pub schema_version: u32,
    /// Opaque, random local identity.
    pub id: String,
    /// Project title.
    pub name: String,
    /// Monotonic compare-and-swap version.
    pub revision: u64,
    /// UTC seconds of most recent change.
    pub updated_at: u64,
    /// Opaque workspace grant.
    pub grant: Option<String>,
    /// Fingerprint of the canonical root and grant rules.
    pub grant_digest: Option<String>,
    /// Manifest digest last observed on the host.
    pub host_manifest: Option<String>,
    /// Git branch and commit if available within scope.
    pub git: Option<(String, String)>,
    /// The index is read once, filtered by the grant and never sent to a model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_index: Option<GitIndex>,
    /// Selected reasoning account and visible conversation.
    pub conversation: Conversation,
    /// Dossier references.
    pub references: Vec<ProjectFile>,
    /// Last acknowledged host snapshot for drift detection.
    pub host: Snapshot,
    /// Chronological immutable source history, including the original baseline.
    pub checkpoints: Vec<Snapshot>,
    /// Current validated checkpoint.
    pub current: Snapshot,
    /// Previous objectives and their terminal states.
    pub history: Vec<EngineeringTask>,
    /// Active or latest objective.
    pub task: EngineeringTask,
    /// Received and successfully inspected candidates.
    pub changes: Vec<ChangeSet>,
    /// Reports across iterations.
    pub reports: Vec<CheckReport>,
    /// Visible website observations.
    pub turns: Vec<BrowserTurn>,
    /// Advisory model outputs, never a verified action.
    #[serde(default)]
    pub advice: Vec<Advice>,
    /// Persist screenshot and desktop automation suppression across restarts.
    #[serde(default)]
    pub private_session: bool,
    /// Outstanding reviewed action.
    pub pending: Option<PendingOperation>,
    /// Claim committed before dispatch and cleared only on reconciliation.
    pub in_flight: Option<PendingOperation>,
    /// Preserve evidence when a dispatched action may have succeeded.
    pub uncertain: Option<PendingOperation>,
    /// Whether the operator has paused automation.
    pub paused: bool,
}

impl Project {
    /// Maximum approved payload for one collection given earlier attempts.
    #[must_use]
    pub fn remaining_download(&self) -> u64 {
        self.task
            .brief
            .limits
            .download_bytes
            .saturating_sub(self.task.spent.download_bytes)
            .min(limits::MAX_TREE_BYTES as u64)
    }

    /// A retry can keep the same instructions under a new task ID. A match
    /// here says nothing about the tree that was actually checked.
    #[must_use]
    pub fn report_matches_brief(&self, report: &CheckReport) -> bool {
        report.task_id == self.task.id
            || self
                .history
                .iter()
                .any(|past| past.id == report.task_id && past.brief == self.task.brief)
    }

    /// The most recent evidence for these exact bytes and instructions.
    /// Continuing to delivery creates a new execution ID, but cannot turn
    /// earlier failures or an unrelated task into a verified project.
    #[must_use]
    pub fn matching_report(&self) -> Option<&CheckReport> {
        self.reports
            .iter()
            .rev()
            .find(|r| r.tree == self.current.tree && self.report_matches_brief(r))
    }
}

/// Evidence categories are kept separate even for identical event text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceKind {
    /// Proposed plan or model statement.
    Claim,
    /// What a tool or service reported.
    Execution,
    /// Independently observed state.
    Observation,
    /// User decision on a proposed operation.
    Approval,
    /// Controller state change.
    State,
}

/// Links a decision or receipt to the exact immutable policy request. A receipt
/// identifies the approved attempt, not whether the user's objective passed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", content = "approval_id", rename_all = "snake_case")]
pub enum ReviewUpdate {
    /// Approved and durably claimed before dispatch.
    Approved(String),
    /// Operator declined.
    Rejected(String),
    /// Operator stopped the task before dispatch.
    Cancelled(String),
    /// Replaced by an edited request.
    Superseded(String),
    /// Expiration prevented dispatch.
    Expired(String),
    /// A changed scope or environment prevented dispatch.
    Blocked(String),
    /// The approved operation returned. See the associated evidence for the outcome.
    Recorded(String),
    /// Dispatch was interrupted or the result could not be confirmed.
    Interrupted(String),
    /// The controller reread receipts for an interrupted operation.
    Inspected(String),
}

/// One ordered event committed atomically with its project revision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectEvent {
    /// Checkpoint at the end of this revision. Older journals omit this field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tree: Option<String>,
    /// Scope as evaluated by policy. Private operations contain only their
    /// fingerprint, purpose and time limit, never the actual draft.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<ApprovalRequest>,
    /// Decision or execution link. A revision can resolve one review and
    /// introduce another (e.g. an accepted patch leads to a check request).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<ReviewUpdate>,
    /// Monotonic project revision.
    pub revision: u64,
    /// Objective at the time of the event.
    pub task_id: TaskId,
    /// UTC seconds.
    pub at: u64,
    /// Terminal or current lifecycle state.
    pub state: TaskState,
    /// Evidence category.
    pub kind: EvidenceKind,
    /// Bounded and screened event.
    pub note: String,
}

/// Inexpensive project navigation record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectSummary {
    /// Project ID.
    pub id: String,
    /// Title.
    pub name: String,
    /// Current state.
    pub state: TaskState,
    /// Most recent activity.
    pub updated_at: u64,
    /// Project revision.
    pub revision: u64,
}

impl From<&Project> for ProjectSummary {
    fn from(p: &Project) -> Self {
        Self {
            id: p.id.clone(),
            name: p.name.clone(),
            state: p.task.state,
            updated_at: p.updated_at,
            revision: p.revision,
        }
    }
}

/// Additional material selected for a single visible website turn. A file
/// index is resolved against the current immutable, revision-bound manifest.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HandoffSelection {
    /// Optional operator instructions for this turn only.
    pub note: String,
    /// Explicit current source file indices, never arbitrary disk paths.
    pub sources: Vec<usize>,
    /// Send the most recent accepted diff for the current tree.
    pub diff: bool,
    /// Send the latest verified preview PNG for the current objective.
    pub screenshot: bool,
    /// Replace a pending, unconsumed send review. Always issues a new review ID.
    pub replaces: Option<String>,
}

/// A direct local edit of one file. Missing original digest means create
/// exclusively. A matching digest is mandatory for an existing path.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EditedFile {
    /// Project-relative name, checked again by the vault.
    pub path: String,
    /// Exact checkpoint opened in the editor.
    pub base: String,
    /// SHA-256 of the unmodified bytes, before browser newline conversion.
    pub original: Option<String>,
    /// The complete document, never a shell command.
    pub text: String,
}

/// Text that can round-trip through a plain HTML textarea. A file with no
/// line breaks defaults to LF if more lines are added.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum LineEnding {
    /// Unix line breaks.
    #[default]
    Lf,
    /// Windows line breaks.
    CrLf,
}

impl LineEnding {
    /// Mixed endings, concealed controls and credential-bearing documents
    /// must never be rewritten through a normalized browser form.
    #[must_use]
    pub fn detect(text: &str) -> Option<Self> {
        if text.len() > limits::MAX_EDIT_BYTES
            || crate::privacy::sensitive(text)
            || text.chars().any(|c| {
                (c.is_control() && !matches!(c, '\t' | '\r' | '\n'))
                    || matches!(c, '\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
            })
        {
            return None;
        }
        if !text.contains('\r') {
            return Some(Self::Lf);
        }
        (!text.split("\r\n").any(|line| line.contains(['\r', '\n']))).then_some(Self::CrLf)
    }
}

/// Presentation-only state. A rejected draft can be shown in the same
/// response without persisting it in the project, evidence or URLs.
#[derive(Debug, Clone, Default)]
pub struct TextEditor {
    /// Whether to show the editing form in place of the read-only preview.
    pub open: bool,
    /// Digest of the current file, absent on a new file.
    pub original: Option<String>,
    /// The saved source format, independent of browser normalization.
    pub ending: LineEnding,
    /// Only a screened, revision-matched draft following a validation error.
    pub retry: Option<EditedFile>,
}

/// Exact, revision-scoped action requested by a local operator. External inputs
/// never supply policy capabilities, evidence states or host filesystem paths.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum ProjectAction {
    /// Local profile management and private browser actions.
    Private {
        /// Single operation scoped to the current revision.
        request: crate::personal::PrivateCommand,
    },
    /// Request local help with a plan, diagnosis, draft or image.
    Consult(AdviceRequest),
    /// Continue with the already staged files and an updated brief.
    Continue {
        /// Next task instructions.
        brief: Brief,
        /// Reuse or explicitly change the selected conversation.
        conversation: Conversation,
    },
    /// Stage a reference locally. No implied consent to upload.
    Reference {
        /// Bare file name.
        name: String,
        /// Bounded reference bytes.
        bytes: Vec<u8>,
    },
    /// Stage a full-file text edit against the currently displayed revision.
    EditText(EditedFile),
    /// Stage a ZIP, unified diff or a single reviewed source file.
    Import {
        /// Original bare file name.
        name: String,
        /// Complete bounded bytes.
        bytes: Vec<u8>,
        /// Required current tree hash.
        base: String,
        /// Explicit full-tree replacement.
        replace: bool,
        /// For a single file only, its intended relative path.
        path: Option<String>,
    },
    /// Review returning to a prior checkpoint.
    Restore {
        /// A project-local snapshot identity.
        tree: String,
    },
    /// Stage the selected build and acceptance checks.
    Check,
    /// Read the receipts for this project's interrupted check without replay.
    InspectCheck,
    /// Prepare one exact message to the visible website.
    Send {
        /// Only user-selected reference hashes.
        references: Vec<String>,
        /// Optional evidence and instructions specific to this turn.
        #[serde(default)]
        context: HandoffSelection,
    },
    /// Inspect the conversation without authorizing a submission.
    Observe,
    /// Open the guest browser for manual sign-in under a bounded network lease.
    SignIn,
    /// Drop the cached local model when no request or other task needs it.
    ReleaseModel,
    /// Operator confirmed that private guest windows have been closed.
    ReleaseBrowser,
    /// Fetch a specific, previously observed file.
    Retrieve {
        /// Recorded assistant response.
        response: String,
        /// An exact visible name.
        name: String,
    },
    /// Inspect a previously saved browser artifact against its original base.
    StageDownload {
        /// Hash from the recorded browser response.
        artifact: String,
    },
    /// Prepare a host workspace transfer.
    CopyBack,
    /// Prepare scoped data removal.
    Delete,
    /// One-time affirmative decision.
    Approve {
        /// Review nonce and step.
        approval_id: String,
    },
    /// Decline an exact operation.
    Reject {
        /// Review nonce and step.
        approval_id: String,
    },
    /// Stop automation for manual takeover.
    Pause,
    /// Resume only after checking current state.
    Resume,
    /// Terminate a task and retain its last known evidence.
    Cancel,
    /// Explicitly acknowledge an unknown outcome after an independent inspection.
    Reconcile {
        /// Operator's observation. This is never an automatic verification.
        observation: String,
    },
}

/// A revision cursor keeps navigation stable as new events arrive.
pub const HISTORY_PAGE: u64 = 40;

/// A directory filter groups the latest task states by the next useful step.
/// Filtering never changes a task, its approval or its verification status.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum ProjectFilter {
    /// Include every state.
    #[default]
    All,
    /// A scoped decision is pending.
    Review,
    /// No operation is currently running.
    Ready,
    /// Work has been queued or claimed.
    Active,
    /// A task is blocked, expired, failed or incomplete.
    Attention,
    /// The current task was completed with evidence.
    Verified,
    /// The current task was cancelled.
    Cancelled,
}

impl From<TaskState> for ProjectFilter {
    fn from(state: TaskState) -> Self {
        use TaskState::*;
        match state {
            AwaitingApproval => Self::Review,
            Planning => Self::Ready,
            Queued | Understanding | Validating | Executing | Observing | Verifying
            | Recovering => Self::Active,
            Blocked | PartiallyCompleted | Failed | TimedOut => Self::Attention,
            Completed => Self::Verified,
            Cancelled => Self::Cancelled,
        }
    }
}

/// Navigation options for the directory and individual project pages.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ProjectQuery {
    /// Open a new or existing source file in the local editor.
    pub edit: bool,
    /// Server-rendered pages can skip unneeded evidence. API callers always
    /// receive the complete project and cannot set this optimization hint.
    #[serde(skip)]
    pub page_only: bool,
    /// Request periodic status updates for this page while a claim runs.
    pub watch: bool,
    /// Newest revision to display on a history page. Exports and JSON project
    /// responses remain complete regardless of the selected page.
    pub through: Option<u64>,
    /// One-based verification run on the Checks page. Omit for current evidence.
    pub run: Option<usize>,
    /// Most recent one-based entry on the displayed group of local suggestions.
    pub advice_through: Option<usize>,
    /// Most recent one-based entry on the displayed group of browser turns.
    pub turns_through: Option<usize>,
    /// Literal project name, ID or file path fragment on the corresponding page.
    pub search: Option<String>,
    /// Filter the directory only by the latest task state.
    pub status: ProjectFilter,
    /// One-based directory page.
    pub page: Option<usize>,
    /// Optional current file to inspect.
    pub file: Option<String>,
    /// Select an earlier change's diff by index.
    pub change: Option<usize>,
    /// Current section in the server-rendered view.
    pub tab: Option<String>,
}

/// Safe to expose locally. Contains no model directory or host filename.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalReadiness {
    /// Presence check only, independent of the admission digest check.
    pub files_present: bool,
    /// Configured compute provider.
    pub backend: crate::InferenceBackendKind,
    /// Maximum context shared by text and image requests.
    pub context_length: u32,
    /// Configured idle timeout for cached inference. Zero keeps the model loaded.
    #[serde(default)]
    pub idle_unload_secs: u64,
    /// Observed available memory, excluding swap.
    pub available_mib: Option<u64>,
    /// RAM required before load.
    pub required_mib: u64,
    /// GPU requirement when CUDA is selected.
    pub gpu_mib: Option<u64>,
    /// Advisory free VRAM sampled for Handoff. Never grants model admission.
    #[serde(default)]
    pub available_gpu_mib: Option<u64>,
    /// Optional requested layer count when offloading to CUDA.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_layers: Option<usize>,
    /// Optional local playback assets present, even before the first report.
    pub playback: bool,
}

/// A server-rendered directory page. Queries are never saved in a project.
#[derive(Debug, Clone)]
pub struct ProjectDirectory {
    /// Trimmed search terms.
    pub search: String,
    /// Current state group.
    pub status: ProjectFilter,
    /// Counts after text search and before status filtering or pagination.
    pub counts: std::collections::BTreeMap<ProjectFilter, usize>,
    /// Number of projects matching both filters.
    pub matches: usize,
    /// One-based page number.
    pub page: usize,
    /// Only the current page's summaries.
    pub items: Vec<ProjectSummary>,
}

/// Local permission state for the status panel. This is not a connectivity
/// probe, a firewall verdict or an authorization to issue any operation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum GuestInternet {
    /// No project internet access is currently requested.
    #[default]
    Idle,
    /// A guest network profile is requested. Reachability can still fail.
    Requested,
    /// The baseline configuration cannot enforce project access.
    SetupRequired,
    /// A human enabled public outbound access for this guest session.
    Manual,
    /// Disconnection has not been verified. Automation remains blocked.
    Unconfirmed,
    /// A firewall change is being verified.
    Changing,
}

/// The operator may grant or end one interactive VM internet session.
/// This is intentionally absent from the model tool and project action schemas.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VmInternetAction {
    /// Authorize all guest programs to reach the public internet.
    Connect,
    /// End the current manual grant and verify denial.
    Disconnect,
}

/// Project page inputs assembled behind the application service.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProjectView {
    /// A local edit can only be proposed through the normal review path.
    #[serde(skip)]
    pub editor: Option<TextEditor>,
    /// Present only on the server-rendered directory.
    #[serde(skip)]
    pub directory: Option<ProjectDirectory>,
    /// Presentation only. API and export responses retain every check report.
    #[serde(skip)]
    pub run: Option<usize>,
    /// Selected change index on the server-rendered comparison page.
    #[serde(skip)]
    pub change: Option<usize>,
    /// Literal path search for the server-rendered source list.
    #[serde(skip)]
    pub file_search: String,
    /// Last item in the visible group of local suggestions.
    #[serde(skip)]
    pub advice_through: Option<usize>,
    /// Last item in the visible group of reviewed website turns.
    #[serde(skip)]
    pub turns_through: Option<usize>,
    /// Ephemeral form contents after local transcription or a validation error.
    #[serde(skip)]
    pub draft: Option<NewProject>,
    /// Locally configured speech input model, if enabled.
    pub speech: Option<String>,
    /// The exact text eligible for operator-requested playback.
    pub spoken_summary: Option<String>,
    /// A freshly synthesized, revision-checked summary. Included only in the
    /// response to the user's playback request, never in JSON or storage.
    #[serde(skip)]
    pub playback: Option<Vec<u8>>,
    /// Lightweight sidebar rows.
    pub projects: Vec<ProjectSummary>,
    /// Opaque named workspace grants and whether copy-back is possible.
    pub grants: Vec<(String, bool)>,
    /// Currently selected project.
    pub selected: Option<Project>,
    /// Ordered event history.
    pub events: Vec<ProjectEvent>,
    /// Complete or explicitly bounded preview.
    pub diff: String,
    /// Text of the requested file, never a host path.
    pub file: Option<(String, String)>,
    /// Exact proposed outbound prompt or local handoff.
    pub handoff: String,
    /// Guest available for approved actions.
    pub vm_ready: bool,
    /// Permission state on this page load, never serialized to exports.
    #[serde(skip)]
    pub guest_internet: GuestInternet,
    /// Reject stale Connect forms, including a replay after disconnection.
    #[serde(skip)]
    pub internet_revision: u64,
    /// Model actually loaded.
    pub inference_ready: bool,
    /// Optional local model readiness and resource constraints.
    #[serde(default)]
    pub local: Option<LocalReadiness>,
    /// Server-selected view.
    pub tab: String,
    /// Enable page updates only when explicitly requested in the browser.
    #[serde(skip)]
    pub watch: bool,
    /// Optional safe validation feedback.
    pub notice: Option<String>,
}

/// An authenticated download returned by the project service.
pub struct ProjectDownload {
    /// Safe, derived filename.
    pub filename: String,
    /// Complete, integrity-checked payload.
    pub bytes: Vec<u8>,
    /// Response media type selected by the server.
    pub media_type: &'static str,
}

/// One pre-authorized guest recipe or reconciliation request. The working
/// directory is derived by the guest from the run ID, never supplied as a path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GuestProcess {
    /// Isolated run ID, a lowercase digest of the one-use approval.
    pub run: String,
    /// Ordered command slot.
    pub index: u8,
    /// Operation, including cancellation and read-only reconciliation.
    pub action: ProcessAction,
}

/// Requests supported by the guest project runner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum ProcessAction {
    /// Run a fixed command once.
    Start {
        /// A closed executable and argument vector.
        recipe: Recipe,
        /// Only a cached dependency recipe may reference a prior run.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cache: Option<Box<PackageCache>>,
        /// Command timeout, also enforced by the guest.
        seconds: u64,
        /// Combined output cap.
        output_bytes: usize,
    },
    /// Request termination of only this process.
    Cancel,
    /// Read the durable guest-side receipt.
    Inspect,
}

/// An interrupted process cannot be assumed to have failed or passed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum ProcessState {
    /// Complete stored result including the exit code when available.
    Finished {
        /// Screened command receipt.
        receipt: CommandReceipt,
    },
    /// A write-ahead marker exists and no receipt has been recorded.
    Uncertain,
    /// No durable record exists on this guest.
    Absent,
    /// The runner has been asked to stop.
    CancelRequested,
}
