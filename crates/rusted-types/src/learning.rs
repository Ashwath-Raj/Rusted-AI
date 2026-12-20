//! Brave Browser self-improvement and Markdown memory governance contracts.

use crate::{DomainError, TaskId};
use serde::{Deserialize, Serialize};

/// Category grouping reusable Brave Browser interaction skills.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillCategory {
    /// Address bar, back/forward, reload, URL entry.
    Navigation,
    /// Opening, closing, and switching browser tabs/windows.
    TabsAndWindows,
    /// Search engine queries and result recognition.
    Search,
    /// Visual image-search navigation and candidate verification.
    ImageSearch,
    /// Viewport scrolling and pagination.
    Scrolling,
    /// Permission prompts, cookie banners, certificate/security dialogs.
    Permissions,
    /// Handling failed loads, popups, and unexpected layout changes.
    ErrorRecovery,
    /// Download prompts and policy-gated download safety.
    DownloadSafety,
    /// Context menus, zoom, link copying, visual target grounding.
    VisualInteraction,
}

impl SkillCategory {
    /// Returns the canonical kebab-case file stem under `browser/brave/`.
    #[must_use]
    pub const fn file_stem(self) -> &'static str {
        match self {
            Self::Navigation => "navigation",
            Self::TabsAndWindows => "tabs-and-windows",
            Self::Search => "search",
            Self::ImageSearch => "search-and-images",
            Self::Scrolling => "scrolling",
            Self::Permissions => "permissions-and-security",
            Self::ErrorRecovery => "error-recovery",
            Self::DownloadSafety => "download-safety",
            Self::VisualInteraction => "visual-interaction",
        }
    }

    /// Returns the human-readable category heading.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Navigation => "Brave Navigation",
            Self::TabsAndWindows => "Tabs and Windows",
            Self::Search => "Search",
            Self::ImageSearch => "Image Search",
            Self::Scrolling => "Scrolling",
            Self::Permissions => "Browser Permissions",
            Self::ErrorRecovery => "Error Recovery",
            Self::DownloadSafety => "Download Safety",
            Self::VisualInteraction => "Visual Interaction",
        }
    }
}

/// Governance lifecycle status of a learning note.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryNoteStatus {
    /// Recorded in scratch Markdown during task execution; awaiting validation/promotion.
    Temporary,
    /// Verified and promoted into reusable Brave knowledge.
    Promoted,
    /// Rejected by validation, prompt-injection/secret checks, or operator review.
    Rejected,
    /// Previously promoted lesson rolled back to an earlier version.
    RolledBack,
}

/// Temporary Markdown lesson recorded from an observed browser interaction.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TemporaryLesson {
    /// Stable lesson identifier.
    pub lesson_id: String,
    /// Source task ID, if recorded inside a task.
    pub task_id: Option<TaskId>,
    /// Short descriptive title.
    pub title: String,
    /// Target Brave skill category.
    pub category: SkillCategory,
    /// What the agent visually observed on screen.
    pub observation: String,
    /// Interaction attempted (hotkey, click description, etc.).
    pub attempt: String,
    /// Observed visual outcome.
    pub result: String,
    /// Concrete reusable takeaway.
    pub reusable_lesson: String,
    /// Whether post-action visual observation confirmed success.
    pub verified: bool,
    /// Detected Brave browser version (or UI state tag).
    pub browser_version: Option<String>,
    /// Applicable UI state (e.g. `new_tab`, `image_results`, `dialog`).
    pub ui_state: Option<String>,
    /// Supporting screenshot IDs.
    #[serde(default)]
    pub screenshot_refs: Vec<String>,
    /// Normalized confidence (`0.0..=1.0`).
    pub confidence: f32,
    /// Governance status.
    pub status: MemoryNoteStatus,
    /// Relative path under `state/agent-memory/`.
    pub markdown_path: String,
    /// Full rendered Markdown document text.
    pub markdown_body: String,
    /// Creation timestamp (UTC epoch seconds).
    pub created_at_epoch_secs: u64,
    /// Last modification timestamp (UTC epoch seconds).
    pub updated_at_epoch_secs: u64,
}

impl TemporaryLesson {
    /// Validates basic structural invariants on a temporary lesson.
    pub fn validate(&self) -> Result<(), DomainError> {
        if self.lesson_id.trim().is_empty() {
            return Err(DomainError::validation("lesson_id must not be empty"));
        }
        if self.title.trim().is_empty()
            || self.observation.trim().is_empty()
            || self.attempt.trim().is_empty()
            || self.result.trim().is_empty()
            || self.reusable_lesson.trim().is_empty()
        {
            return Err(DomainError::validation(
                "lesson must include title, observation, attempt, result, and reusable_lesson",
            ));
        }
        if !self.confidence.is_finite() || !(0.0..=1.0).contains(&self.confidence) {
            return Err(DomainError::validation(
                "lesson confidence must be between 0.0 and 1.0",
            ));
        }
        Ok(())
    }
}

/// Immutable snapshot saved prior to updating a reusable skill so operators can roll back.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillVersionSnapshot {
    /// Version number captured in this snapshot.
    pub version: u32,
    /// Lesson text at `version`.
    pub lesson: String,
    /// Evidence list at `version`.
    pub evidence: Vec<String>,
    /// Confidence at `version`.
    pub confidence: f32,
    /// Timestamp when this version was recorded.
    pub recorded_at_epoch_secs: u64,
}

/// Validated, versioned reusable skill loaded by future Brave tasks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReusableSkill {
    /// Stable skill identifier.
    pub skill_id: String,
    /// Short skill title.
    pub title: String,
    /// Skill category grouping.
    pub category: SkillCategory,
    /// Verified reusable instruction.
    pub lesson: String,
    /// Screenshot, task, and version evidence strings.
    #[serde(default)]
    pub evidence: Vec<String>,
    /// Monotonic version (`1`, `2`, ...).
    pub version: u32,
    /// Normalized confidence (`0.0..=1.0`).
    pub confidence: f32,
    /// Applicable Brave version, if known.
    pub browser_version: Option<String>,
    /// Timestamp of last successful verification.
    pub last_verified_epoch_secs: u64,
    /// Source/verifying task identifiers.
    #[serde(default)]
    pub related_task_ids: Vec<TaskId>,
    /// Relative Markdown file path under `state/agent-memory/`.
    pub markdown_path: String,
    /// Prior versions preserved for operator rollback.
    #[serde(default)]
    pub previous_versions: Vec<SkillVersionSnapshot>,
}

/// Overview summary surfaced in the Control Room Learning & Memory panel.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LearningOverview {
    /// Target browser profile (always `"Brave"`).
    pub browser_profile: String,
    /// Detected Brave version inside the guest VM, if probed.
    pub detected_browser_version: Option<String>,
    /// Number of verified lessons (including promoted lessons).
    pub validated_lessons_count: usize,
    /// Number of unpromoted temporary observations.
    pub temporary_observations_count: usize,
    /// Number of active reusable skills.
    pub reusable_skills_count: usize,
    /// UTC epoch seconds of the most recent learning change.
    pub last_learning_update_epoch_secs: Option<u64>,
    /// Active learning session identifier or task objective, if any.
    pub active_learning_session: Option<String>,
}

/// Evidence about a visual workflow, never a set of inputs to replay.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GridLayout {
    /// Guest display size in pixels.
    pub display: (u32, u32),
    /// Bounding span of the first detected row, excluding individual targets.
    pub span: (u32, u32),
    /// First row top and height.
    pub row: (u32, u32),
}

impl GridLayout {
    /// Layout engines distribute a few leftover pixels between pictures. Keep
    /// this below the six-pixel separator used by the row detector.
    #[must_use]
    pub fn same_grid(&self, other: &Self) -> bool {
        self.display == other.display
            && self.span.0.abs_diff(other.span.0) <= 4
            && self.span.1.abs_diff(other.span.1) <= 4
            && self.row.0.abs_diff(other.row.0) <= 4
            && self.row.1.abs_diff(other.row.1) <= 4
    }
}

/// Outcome of comparing a new observation to an earlier layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LayoutCheck {
    /// No successful example was available.
    New,
    /// The version or visual landmarks differed. Scanned the entire frame.
    Changed,
    /// A saved layout narrowed the scan and fresh landmarks agreed.
    Reused,
    /// The current browser version could not be established.
    Unavailable,
}

/// Rust-generated observation saved alongside a task's verification evidence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GridObservation {
    /// Detected executable version for this run.
    pub browser_version: Option<String>,
    /// Observed layout signature.
    pub layout: GridLayout,
    /// Whether a previous observation was usable.
    pub check: LayoutCheck,
    /// Earlier task supplying the checked layout, when applicable.
    pub source: Option<TaskId>,
    /// Isolated, verified preview artifact.
    pub evidence: String,
}

/// State observed immediately before one guest input. No window titles or pixels.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WindowStamp {
    /// Executable metadata from the guest process.
    pub revision: String,
    /// Screen dimensions.
    pub display: (u32, u32),
    /// Active client size.
    pub size: (u32, u32),
    /// Window manager flags.
    pub flags: Vec<String>,
    /// Coarse, quantized visual landmarks within the client.
    pub landmarks: Vec<u8>,
}

/// One checked step, with no typed text or coordinates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppStep {
    /// Required prior state.
    pub before: WindowStamp,
    /// Input tool name.
    pub tool: String,
    /// Only a validated keyboard shortcut can be retained as an argument.
    pub shortcut: Vec<String>,
    /// Checked ordinal and label digest for a visually identified menu.
    #[serde(default)]
    pub menu: Option<MenuItem>,
    /// Digest of a semantic action's role and label. Never a live handle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control_digest: Option<String>,
}

/// A menu landmark. The original label and click coordinates are never persisted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MenuItem {
    /// Zero-based position in the visible menu row.
    pub index: usize,
    /// Number of items when observed.
    pub count: usize,
    /// Digest of the confirmed menu label.
    pub digest: String,
}

/// Verified guest application workflow derived from successful task evidence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppWorkflow {
    /// Registered browser paired with the document app, if discovered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser: Option<String>,
    /// Window class, independent of title and per-session window ID.
    pub application: String,
    /// Digest of the normalized objective.
    pub intent: String,
    /// Checked action sequence.
    pub actions: Vec<AppStep>,
    /// Last comparison with a prior example.
    pub check: LayoutCheck,
    /// Compared task.
    pub source: Option<TaskId>,
    /// Final screenshot reference.
    pub evidence: String,
}

/// A bounded projection of durable completed task records. No prompts or arguments.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkflowTrace {
    /// Original task, for drill-down and provenance.
    pub task_id: TaskId,
    /// Completion time.
    pub updated_at_epoch_secs: u64,
    /// Successful tool names in dispatch order.
    pub steps: Vec<String>,
    /// Only present for a visually verified photo workflow.
    pub grid: Option<GridObservation>,
    /// Optional, backward-compatible application learning evidence.
    #[serde(default)]
    pub desktop: Option<AppWorkflow>,
}

/// Combined overview, temporary notes, and reusable skills returned by the API.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LearningMemorySnapshot {
    /// Aggregate learning metrics.
    pub overview: LearningOverview,
    /// Temporary and recently governed Markdown lessons.
    pub temporary_lessons: Vec<TemporaryLesson>,
    /// Persistent reusable Brave skills.
    pub reusable_skills: Vec<ReusableSkill>,
    /// Recent completed workflows, newest first.
    pub workflows: Vec<WorkflowTrace>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temporary_lesson_validates_bounds() -> Result<(), Box<dyn std::error::Error>> {
        let mut lesson = TemporaryLesson {
            lesson_id: "lesson-1".to_string(),
            task_id: None,
            title: "Focus address bar".to_string(),
            category: SkillCategory::Navigation,
            observation: "Address bar at top of Brave window".to_string(),
            attempt: "Pressed Ctrl+L".to_string(),
            result: "Address bar highlighted".to_string(),
            reusable_lesson: "Use Ctrl+L to focus Brave address bar before typing URLs".to_string(),
            verified: true,
            browser_version: Some("Brave 1.x".to_string()),
            ui_state: Some("browser_window".to_string()),
            screenshot_refs: vec!["shot-1".to_string()],
            confidence: 0.92,
            status: MemoryNoteStatus::Temporary,
            markdown_path: "scratch/sess-1/temporary-lessons.md".to_string(),
            markdown_body: "# Focus address bar".to_string(),
            created_at_epoch_secs: 100,
            updated_at_epoch_secs: 100,
        };
        lesson.validate()?;
        lesson.confidence = 1.5;
        assert!(lesson.validate().is_err());
        Ok(())
    }
}
