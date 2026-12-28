//! Visible browser protocol for the guest. Callers cannot supply executable
//! names, arbitrary navigation targets, discovery selectors, keys or coordinates.
use crate::project::{BrowserStatus, Conversation, ProjectFile};
use serde::{Deserialize, Serialize};

/// A single bounded step. Only the approved browser adapter constructs one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BrowserStep {
    /// Hash of the operation claim, used for isolated files and deduplication.
    pub run: String,
    /// Dedicated browser identity and exact target.
    pub destination: Conversation,
    /// Requested visible interaction.
    pub step: Interaction,
}

/// One interaction with the normal browser.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "step", rename_all = "snake_case", deny_unknown_fields)]
pub enum Interaction {
    /// A narrowly scoped personal action on a separately validated origin.
    Private {
        /// Exact draft and reviewed intent.
        request: Box<crate::personal::PrivateStep>,
    },
    /// Open a fresh visible browser window.
    Open,
    /// No submission or download. Inspect the active page.
    Inspect,
    /// Recover a visible conversation from an earlier, possibly sent turn.
    Reconcile {
        /// Previous dispatch digest, bound to the reviewed operation.
        run: String,
        /// Exact prior prompt digest to match before adopting a new URL.
        prompt: String,
    },
    /// Select an already staged attachment with the visible chooser.
    Attach {
        /// Source with digest and size checked in the guest.
        file: ProjectFile,
    },
    /// Insert into the empty, focused editor and verify by read-back.
    Fill {
        /// The exact approved plain text.
        prompt: String,
    },
    /// Recheck the editor, recipient and file list, then click once.
    Submit {
        /// Hash of the approved plain text.
        digest: String,
        /// Every expected attachment.
        files: Vec<ProjectFile>,
    },
    /// Click one link associated with a completed response.
    Download {
        /// Hash of the fully observed assistant contribution.
        response: String,
        /// Visible filename. Must still be unique in that contribution.
        name: String,
    },
    /// Verify a staged download after the browser has finished writing.
    Collect {
        /// Exact name recorded at activation.
        name: String,
        /// Remaining download quota.
        max_bytes: u64,
    },
    /// Read a previously activated inbox without a new link activation.
    InspectDownload {
        /// Earlier reviewed guest run.
        run: String,
        /// Reply containing the activated link.
        response: String,
        /// Approved download name.
        name: String,
        /// Remaining download quota.
        max_bytes: u64,
    },
}

/// Upper limit on an entire visible source response, including JSON escapes.
pub const MAX_SOURCE_TEXT_BYTES: usize = 48 * 1024;
/// Small signed-out repairs can return a few complete source files as text.
pub const MAX_SOURCE_FILES: usize = 8;

/// Recognize a single data envelope. Do not search through surrounding
/// prose or interpret snippets as an instruction. Markdown renderers may
/// expose either the code contents or the literal enclosing fence.
#[must_use]
pub fn source_object(text: &str) -> Option<&str> {
    let outer = text.trim();
    let json = if let Some(body) = outer
        .strip_prefix("```json\n")
        .or_else(|| outer.strip_prefix("```\n"))
    {
        body.strip_suffix("\n```")?.trim()
    } else {
        outer
    };
    (json.starts_with('{')
        && json.ends_with('}')
        && json.contains("\"base\"")
        && json.contains("\"files\""))
    .then_some(json)
}

/// Only reviewed operational facts leave the accessibility adapter.
/// No password, cookie, URL parameters, title or browser profile data.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PageState {
    /// Personal pages return a classification only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub private: Option<crate::personal::Observation>,
    /// If set the controller must pause or wait before doing anything else.
    pub status: Option<BrowserStatus>,
    /// Verified public conversation URL, empty for the new-chat page.
    pub url: String,
    /// Digest of an observed signed-out chat address. Never a navigation target.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temporary_location: Option<String>,
    /// Browser, account identity and destination were rechecked this step.
    pub matched: bool,
    /// SHA-256 of the visible editor text for exact pre-submit comparison.
    pub editor: Option<String>,
    /// Names of visible pending attachments.
    pub attached: Vec<String>,
    /// The last verified submitted prompt digest when visible.
    pub last_user: Option<String>,
    /// Last visible assistant message digest.
    pub reply: Option<String>,
    /// Bounded, redacted visible excerpt, explicitly untrusted.
    pub excerpt: Option<String>,
    /// Ephemeral, complete source object for a download-free, signed-out
    /// reply. Never persisted, sent to the UI, or parsed as a tool call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_text: Option<String>,
    /// Names of candidate files in the most recent response.
    pub downloads: Vec<String>,
    /// True only when the expected submit control is enabled.
    pub can_send: bool,
    /// True only if the requested interaction was actually issued.
    pub activated: bool,
    /// A completed file, available in the run-specific inbox.
    pub file: Option<ProjectFile>,
}

/// Only a normal, stable ChatGPT conversation URL may be persisted. In
/// particular, strip nothing from an unexpected login or redirect URL.
#[must_use]
pub fn conversation_url(url: &str) -> bool {
    url.strip_prefix("https://chatgpt.com/c/")
        .is_some_and(|id| {
            (1..=100).contains(&id.len())
                && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

/// File picker paths are constructed by the operator, never by web content.
#[must_use]
pub fn plain_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 180
        && name.trim() == name
        && !name.starts_with(['.', '-'])
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._- ()".contains(&b))
        && !crate::privacy::sensitive(name)
}
