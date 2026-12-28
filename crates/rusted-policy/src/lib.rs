//! Deterministic Rust policy, capability derivation, risk-tiering, and authorization engine.
//!
//! `rusted-policy` treats every model-generated [`ToolProposal`] as untrusted input.
//! Capabilities and risk tiers are derived exclusively by Rust rules from tool identity
//! and validated arguments, never from model-supplied labels.

use rusted_types::{
    ApprovalDecision, ApprovalRequest, CONTRACT_SCHEMA_VERSION, Capability,
    DEFAULT_APPROVAL_TTL_SECS, DomainError, ErrorCategory, PlanStepId, RiskTier,
    ScaffoldDescriptor, TaskId, ToolProposal,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use thiserror::Error;

pub mod project;

/// Crate metadata preserved for runtime inventory reporting.
pub const SCAFFOLD: ScaffoldDescriptor = ScaffoldDescriptor {
    crate_name: "rusted-policy",
    target_milestone: "M2",
    responsibility: "Deterministic Rust capability checks, risk tiers, and authorization",
};

/// Errors emitted by deterministic policy evaluation.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum PolicyError {
    /// Proposal contract schema version does not match [`CONTRACT_SCHEMA_VERSION`].
    #[error("unsupported tool proposal schema_version {found} (expected {expected})")]
    UnsupportedSchema {
        /// Schema version found on the proposal.
        found: u32,
        /// Expected schema version.
        expected: u32,
    },
    /// Tool name is not in the deterministic allowlist.
    #[error("unknown or disallowed tool '{tool_name}'")]
    UnknownTool {
        /// Disallowed tool name.
        tool_name: String,
    },
    /// Required tool arguments are missing or invalid.
    #[error("invalid arguments for tool '{tool_name}': {reason}")]
    InvalidArguments {
        /// Tool name whose arguments failed validation.
        tool_name: String,
        /// Validation failure reason.
        reason: String,
    },
    /// Approval was not granted for a step requiring human confirmation.
    #[error("approval not granted (decision: {decision:?})")]
    ApprovalNotGranted {
        /// Recorded non-approval decision.
        decision: ApprovalDecision,
    },
    /// Approval request expired before it could be applied.
    #[error("approval '{approval_id}' expired at {expires_at_epoch_secs} (now: {now_epoch_secs})")]
    ApprovalExpired {
        /// Expired approval identifier.
        approval_id: String,
        /// Expiration timestamp in epoch seconds.
        expires_at_epoch_secs: u64,
        /// Current evaluation timestamp in epoch seconds.
        now_epoch_secs: u64,
    },
    /// Approval request does not match the task, step, tool, or arguments being authorized.
    #[error("approval '{approval_id}' scope mismatch: {reason}")]
    ApprovalScopeMismatch {
        /// Mismatched approval identifier.
        approval_id: String,
        /// Specific mismatch reason.
        reason: String,
    },
    /// Approval identifier has already been consumed and cannot be replayed.
    #[error("approval '{approval_id}' has already been consumed (replay rejected)")]
    ApprovalReplayed {
        /// Replayed approval identifier.
        approval_id: String,
    },
    /// Required capability was not granted or was revoked before dispatch.
    #[error("{reason}")]
    CapabilityDenied {
        /// Denial reason.
        reason: String,
    },
}

impl From<PolicyError> for DomainError {
    fn from(value: PolicyError) -> Self {
        match value {
            PolicyError::UnsupportedSchema { .. } | PolicyError::InvalidArguments { .. } => {
                Self::validation(value.to_string())
            }
            PolicyError::ApprovalExpired { .. } => Self::Timeout {
                message: value.to_string(),
            },
            PolicyError::UnknownTool { .. }
            | PolicyError::ApprovalNotGranted { .. }
            | PolicyError::ApprovalScopeMismatch { .. }
            | PolicyError::ApprovalReplayed { .. }
            | PolicyError::CapabilityDenied { .. } => Self::permission_denied(value.to_string()),
        }
    }
}

/// Returns the crate descriptor for runtime inventory reporting.
#[must_use]
pub const fn scaffold_info() -> ScaffoldDescriptor {
    SCAFFOLD
}

/// Deterministic Rust classification of a proposed tool call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClassifiedAction {
    /// Canonical tool name.
    pub tool_name: String,
    /// Capabilities required to execute this action.
    pub capabilities: BTreeSet<Capability>,
    /// Deterministic risk tier assigned by Rust policy.
    pub risk_tier: RiskTier,
    /// Whether the action is safe to retry automatically on transient failures.
    pub idempotent: bool,
    /// Whether explicit human approval is required before execution.
    pub requires_approval: bool,
}

/// Task-scoped capability grants and policy toggles owned by Rust.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PolicyContext {
    /// Capabilities explicitly granted to the current task.
    pub granted_capabilities: BTreeSet<Capability>,
    /// Outbound guest network egress toggle (disabled by default per ADR/security rules).
    pub network_egress_enabled: bool,
    /// Host workspace copy-back toggle (disabled by default).
    pub workspace_copy_back_granted: bool,
    /// Optionally require human review for isolated guest file writes.
    #[serde(default)]
    pub require_guest_write_approval: bool,
    /// Whether high-risk actions require explicit human approval.
    pub require_approval_for_high_risk: bool,
    /// When `true` and `network_egress_enabled` is `false`, proposals requiring
    /// `GuestNetworkEgress` pause for explicit human approval instead of immediate denial.
    #[serde(default)]
    pub allow_network_egress_via_approval: bool,
    /// When `true` alongside `network_egress_enabled`, prototype persistent internet is active
    /// so network-egress actions do not require repeated human approval.
    #[serde(default)]
    pub persistent_network_egress: bool,
    /// Time-to-live (in seconds) for newly issued [`ApprovalRequest`]s.
    #[serde(default = "default_approval_ttl_secs")]
    pub approval_ttl_secs: u64,
}

const fn default_approval_ttl_secs() -> u64 {
    DEFAULT_APPROVAL_TTL_SECS
}

impl Default for PolicyContext {
    /// Returns the minimal R0 policy context (read-only guest observation only).
    fn default() -> Self {
        let mut granted_capabilities = BTreeSet::new();
        granted_capabilities.insert(Capability::GuestRead);
        granted_capabilities.insert(Capability::GuestGuiObserve);
        Self {
            granted_capabilities,
            network_egress_enabled: false,
            workspace_copy_back_granted: false,
            require_guest_write_approval: false,
            require_approval_for_high_risk: true,
            allow_network_egress_via_approval: false,
            persistent_network_egress: false,
            approval_ttl_secs: DEFAULT_APPROVAL_TTL_SECS,
        }
    }
}

impl PolicyContext {
    /// Returns a policy context with standard isolated guest capabilities explicitly granted
    /// (excluding network egress and host workspace copy-back).
    #[must_use]
    pub fn with_standard_guest_capabilities() -> Self {
        let mut ctx = Self::default();
        ctx.granted_capabilities.insert(Capability::GuestShell);
        ctx.granted_capabilities
            .insert(Capability::GuestFilesystemWrite);
        ctx.granted_capabilities.insert(Capability::GuestGuiInput);
        ctx.granted_capabilities.insert(Capability::WorkspaceStage);
        ctx
    }

    /// Grants an additional [`Capability`] to this policy context.
    #[must_use]
    pub fn grant(mut self, capability: Capability) -> Self {
        self.granted_capabilities.insert(capability);
        self
    }
}

/// Policy-minted single-use token proving a [`ToolProposal`] passed deterministic validation and authorization.
///
/// Fields are private and [`Clone`] is intentionally omitted so callers outside `rusted-policy`
/// cannot forge or duplicate an authorized call without going through [`PolicyEngine`].
#[derive(Debug, PartialEq, Eq)]
pub struct AuthorizedToolCall {
    proposal: ToolProposal,
    classification: ClassifiedAction,
    approved_by_human: bool,
}

impl AuthorizedToolCall {
    /// Returns the validated tool proposal.
    #[must_use]
    pub const fn proposal(&self) -> &ToolProposal {
        &self.proposal
    }

    /// Returns the deterministic Rust classification.
    #[must_use]
    pub const fn classification(&self) -> &ClassifiedAction {
        &self.classification
    }

    /// Returns `true` if explicit human approval was recorded for this call.
    #[must_use]
    pub const fn approved_by_human(&self) -> bool {
        self.approved_by_human
    }
}

/// Outcome of deterministic policy evaluation.
#[derive(Debug, PartialEq, Eq)]
pub enum PolicyDecision {
    /// Action is authorized for execution without further confirmation.
    Authorized(AuthorizedToolCall),
    /// Action is structurally valid and within task capabilities, but requires human approval.
    RequiresApproval {
        /// Approval request payload to surface to the operator.
        request: ApprovalRequest,
        /// Deterministic classification of the proposed action.
        classification: ClassifiedAction,
    },
    /// Action is denied by policy and must not be dispatched.
    Denied {
        /// Concise denial reason.
        reason: String,
        /// Structured error category.
        category: ErrorCategory,
        /// Classification, if the tool itself was known.
        classification: Option<ClassifiedAction>,
    },
}

/// Deterministic Rust policy evaluator.
#[derive(Debug, Default, Clone, Copy)]
pub struct PolicyEngine;

impl PolicyEngine {
    /// Classifies an untrusted [`ToolProposal`] strictly from its tool name and validated arguments.
    pub fn classify(proposal: &ToolProposal) -> Result<ClassifiedAction, PolicyError> {
        if proposal.schema_version != CONTRACT_SCHEMA_VERSION {
            return Err(PolicyError::UnsupportedSchema {
                found: proposal.schema_version,
                expected: CONTRACT_SCHEMA_VERSION,
            });
        }

        let mut capabilities = BTreeSet::new();
        if proposal.tool_name.starts_with("project_")
            || proposal.tool_name == "workspace_copy_back"
                && proposal.arguments.contains_key("operation")
        {
            return project::classify(proposal);
        }
        match proposal.tool_name.as_str() {
            "guest_screenshot" | "guest_gui_move" | "guest_gui_wait" => {
                capabilities.insert(Capability::GuestGuiObserve);
                Ok(ClassifiedAction {
                    tool_name: proposal.tool_name.clone(),
                    capabilities,
                    risk_tier: RiskTier::Low,
                    idempotent: true,
                    requires_approval: false,
                })
            }
            "guest_gui_scroll"
            | "guest_gui_click"
            | "guest_gui_double_click"
            | "guest_gui_drag"
            | "guest_gui_type"
            | "guest_gui_press_key"
            | "guest_app_open"
            | "guest_gui_hotkey"
            | "guest_clipboard_read"
            | "guest_clipboard_write" => {
                capabilities.insert(Capability::GuestGuiInput);
                capabilities.insert(Capability::GuestGuiObserve);
                Ok(ClassifiedAction {
                    tool_name: proposal.tool_name.clone(),
                    capabilities,
                    risk_tier: RiskTier::Medium,
                    idempotent: false,
                    requires_approval: false,
                })
            }
            "guest_sheet_verify"
            | "guest_sheet_input"
            | "guest_sheet_open"
            | "guest_control_activate" => {
                let read = proposal.tool_name == "guest_sheet_verify";
                let control = proposal.tool_name == "guest_control_activate";
                if control {
                    require_non_empty_string(proposal, "label")?;
                    require_non_empty_string(proposal, "handle")?;
                } else {
                    require_non_empty_string(proposal, "path")?;
                    if !read {
                        require_non_empty_string(proposal, "desktop_id")?;
                    }
                }
                capabilities.insert(Capability::GuestRead);
                capabilities.insert(Capability::GuestGuiObserve);
                if !read {
                    capabilities.insert(Capability::GuestGuiInput);
                    capabilities.insert(Capability::GuestFilesystemWrite);
                }
                Ok(ClassifiedAction {
                    tool_name: proposal.tool_name.clone(),
                    capabilities,
                    risk_tier: if read {
                        RiskTier::Low
                    } else if control {
                        RiskTier::High
                    } else {
                        RiskTier::Medium
                    },
                    idempotent: read,
                    requires_approval: !read,
                })
            }
            "guest_editor_open"
            | "guest_editor_type"
            | "guest_xedit_open"
            | "guest_xedit_type"
            | "guest_document_open"
            | "guest_document_type" => {
                require_non_empty_string(proposal, "path")?;
                if proposal.tool_name.starts_with("guest_document_") {
                    require_non_empty_string(proposal, "desktop_id")?;
                }
                let typing = matches!(
                    proposal.tool_name.as_str(),
                    "guest_editor_type" | "guest_xedit_type" | "guest_document_type"
                );
                capabilities.insert(Capability::GuestGuiObserve);
                capabilities.insert(Capability::GuestGuiInput);
                capabilities.insert(Capability::GuestRead);
                if typing {
                    require_non_empty_string(proposal, "text")?;
                    capabilities.insert(Capability::GuestFilesystemWrite);
                }
                Ok(ClassifiedAction {
                    tool_name: proposal.tool_name.clone(),
                    capabilities,
                    risk_tier: RiskTier::Medium,
                    idempotent: false,
                    requires_approval: typing,
                })
            }
            "guest_browser_open" => {
                capabilities.insert(Capability::GuestGuiInput);
                capabilities.insert(Capability::GuestGuiObserve);
                let has_url = proposal
                    .arguments
                    .get("url")
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|s| !s.trim().is_empty());
                if has_url {
                    capabilities.insert(Capability::GuestNetworkEgress);
                }
                Ok(ClassifiedAction {
                    tool_name: proposal.tool_name.clone(),
                    capabilities,
                    risk_tier: if has_url {
                        RiskTier::High
                    } else {
                        RiskTier::Medium
                    },
                    idempotent: false,
                    requires_approval: has_url,
                })
            }
            "memory_search" => {
                let query = require_non_empty_string(proposal, "query")?;
                if proposal.arguments.len() != 1 || query.len() > 512 {
                    return Err(PolicyError::InvalidArguments {
                        tool_name: proposal.tool_name.clone(),
                        reason: "expected only a query of at most 512 bytes".into(),
                    });
                }
                capabilities.insert(Capability::GuestGuiObserve);
                Ok(ClassifiedAction {
                    tool_name: proposal.tool_name.clone(),
                    capabilities,
                    risk_tier: RiskTier::Low,
                    idempotent: true,
                    requires_approval: false,
                })
            }
            "plan_manage" | "memory_record_lesson" => {
                capabilities.insert(Capability::GuestGuiObserve);
                Ok(ClassifiedAction {
                    tool_name: proposal.tool_name.clone(),
                    capabilities,
                    risk_tier: RiskTier::Low,
                    idempotent: false,
                    requires_approval: false,
                })
            }
            "memory_promote_lesson" => {
                require_non_empty_string(proposal, "lesson_id")?;
                capabilities.insert(Capability::GuestGuiObserve);
                Ok(ClassifiedAction {
                    tool_name: proposal.tool_name.clone(),
                    capabilities,
                    risk_tier: RiskTier::Medium,
                    idempotent: true,
                    requires_approval: false,
                })
            }
            "guest_fs_read" => {
                require_non_empty_string(proposal, "path")?;
                capabilities.insert(Capability::GuestRead);
                Ok(ClassifiedAction {
                    tool_name: proposal.tool_name.clone(),
                    capabilities,
                    risk_tier: RiskTier::Low,
                    idempotent: true,
                    requires_approval: false,
                })
            }
            "workspace_stage" => {
                require_non_empty_string(proposal, "path")?;
                capabilities.insert(Capability::WorkspaceStage);
                Ok(ClassifiedAction {
                    tool_name: proposal.tool_name.clone(),
                    capabilities,
                    risk_tier: RiskTier::Medium,
                    idempotent: true,
                    requires_approval: false,
                })
            }
            "guest_fs_write" => {
                require_non_empty_string(proposal, "path")?;
                capabilities.insert(Capability::GuestFilesystemWrite);
                Ok(ClassifiedAction {
                    tool_name: proposal.tool_name.clone(),
                    capabilities,
                    risk_tier: RiskTier::Medium,
                    idempotent: false,
                    requires_approval: false,
                })
            }
            "guest_gui_act" => {
                require_non_empty_string(proposal, "action")?;
                capabilities.insert(Capability::GuestGuiInput);
                Ok(ClassifiedAction {
                    tool_name: proposal.tool_name.clone(),
                    capabilities,
                    risk_tier: RiskTier::High,
                    idempotent: false,
                    requires_approval: true,
                })
            }
            "guest_shell" => {
                let command = require_non_empty_string(proposal, "command")?;
                capabilities.insert(Capability::GuestShell);
                let destructive = is_destructive_shell_command(command);
                if destructive {
                    capabilities.insert(Capability::DestructiveAction);
                }
                Ok(ClassifiedAction {
                    tool_name: proposal.tool_name.clone(),
                    capabilities,
                    risk_tier: if destructive {
                        RiskTier::Critical
                    } else {
                        RiskTier::High
                    },
                    idempotent: false,
                    requires_approval: true,
                })
            }
            "guest_network_request" => {
                require_non_empty_string(proposal, "url")?;
                capabilities.insert(Capability::GuestNetworkEgress);
                Ok(ClassifiedAction {
                    tool_name: proposal.tool_name.clone(),
                    capabilities,
                    risk_tier: RiskTier::High,
                    idempotent: false,
                    requires_approval: true,
                })
            }
            "guest_browser_search_images"
            | "guest_browser_search_web"
            | "guest_browser_search_in"
            | "guest_browser_open_in" => {
                if proposal.tool_name.ends_with("_in") {
                    require_non_empty_string(proposal, "desktop_id")?;
                }
                require_non_empty_string(
                    proposal,
                    if proposal.tool_name == "guest_browser_open_in" {
                        "url"
                    } else {
                        "query"
                    },
                )?;
                capabilities.insert(Capability::GuestGuiInput);
                capabilities.insert(Capability::GuestGuiObserve);
                capabilities.insert(Capability::GuestNetworkEgress);
                Ok(ClassifiedAction {
                    tool_name: proposal.tool_name.clone(),
                    capabilities,
                    risk_tier: RiskTier::High,
                    idempotent: false,
                    requires_approval: true,
                })
            }
            "workspace_copy_back" => {
                require_non_empty_string(proposal, "path")?;
                capabilities.insert(Capability::WorkspaceCopyBack);
                Ok(ClassifiedAction {
                    tool_name: proposal.tool_name.clone(),
                    capabilities,
                    risk_tier: RiskTier::High,
                    idempotent: false,
                    requires_approval: true,
                })
            }
            _ => Err(PolicyError::UnknownTool {
                tool_name: proposal.tool_name.clone(),
            }),
        }
    }

    /// Evaluates a [`ToolProposal`] against `context` at timestamp `0` with a derived approval ID.
    #[must_use]
    pub fn evaluate(
        context: &PolicyContext,
        task_id: &TaskId,
        step_id: &PlanStepId,
        proposal: &ToolProposal,
    ) -> PolicyDecision {
        let approval_id = format!("{task_id}:{step_id}:0");
        Self::evaluate_at(context, task_id, step_id, proposal, 0, approval_id)
    }

    /// Evaluates a [`ToolProposal`] against `context` at `now_epoch_secs` and returns an authorization decision.
    #[must_use]
    pub fn evaluate_at(
        context: &PolicyContext,
        task_id: &TaskId,
        step_id: &PlanStepId,
        proposal: &ToolProposal,
        now_epoch_secs: u64,
        approval_id: impl Into<String>,
    ) -> PolicyDecision {
        let classification = match Self::classify(proposal) {
            Ok(classified) => classified,
            Err(err) => {
                let category = match err {
                    PolicyError::UnsupportedSchema { .. }
                    | PolicyError::InvalidArguments { .. } => ErrorCategory::Invalid,
                    PolicyError::ApprovalExpired { .. } => ErrorCategory::Timeout,
                    PolicyError::UnknownTool { .. }
                    | PolicyError::ApprovalNotGranted { .. }
                    | PolicyError::ApprovalScopeMismatch { .. }
                    | PolicyError::ApprovalReplayed { .. }
                    | PolicyError::CapabilityDenied { .. } => ErrorCategory::Denied,
                };
                return PolicyDecision::Denied {
                    reason: err.to_string(),
                    category,
                    classification: None,
                };
            }
        };

        if let Err(PolicyError::CapabilityDenied { reason }) =
            Self::verify_context_capabilities(context, &classification)
        {
            let only_awaiting_egress_approval = context.allow_network_egress_via_approval
                && !context.network_egress_enabled
                && classification
                    .capabilities
                    .contains(&Capability::GuestNetworkEgress)
                && classification.capabilities.iter().all(|cap| {
                    *cap == Capability::GuestNetworkEgress
                        || context.granted_capabilities.contains(cap)
                });
            if !only_awaiting_egress_approval {
                return PolicyDecision::Denied {
                    reason,
                    category: ErrorCategory::Denied,
                    classification: Some(classification),
                };
            }
        }

        let is_persistent_egress_exempt = context.persistent_network_egress
            && !classification.tool_name.starts_with("project_")
            && context.network_egress_enabled
            && context
                .granted_capabilities
                .contains(&Capability::GuestNetworkEgress)
            && classification
                .capabilities
                .contains(&Capability::GuestNetworkEgress)
            && !classification
                .capabilities
                .contains(&Capability::WorkspaceCopyBack);

        let needs_approval = !is_persistent_egress_exempt
            && (classification.requires_approval
                || (context.require_guest_write_approval
                    && classification.tool_name == "guest_fs_write")
                || classification.risk_tier == RiskTier::Critical
                || (context.require_approval_for_high_risk
                    && classification.risk_tier >= RiskTier::High));

        if needs_approval {
            let raw_id = approval_id.into();
            let resolved_id = if raw_id.trim().is_empty() {
                format!("{task_id}:{step_id}:{now_epoch_secs}")
            } else {
                raw_id
            };
            let expires_at_epoch_secs = now_epoch_secs.saturating_add(context.approval_ttl_secs);
            return PolicyDecision::RequiresApproval {
                request: ApprovalRequest {
                    approval_id: resolved_id,
                    task_id: task_id.clone(),
                    step_id: step_id.clone(),
                    tool_name: classification.tool_name.clone(),
                    arguments: proposal.arguments.clone(),
                    risk_tier: classification.risk_tier,
                    capabilities: classification.capabilities.clone(),
                    reason: format!(
                        "tool '{}' classified as {:?} risk requires human approval",
                        classification.tool_name, classification.risk_tier
                    ),
                    expires_at_epoch_secs,
                },
                classification,
            };
        }

        PolicyDecision::Authorized(AuthorizedToolCall {
            proposal: proposal.clone(),
            classification,
            approved_by_human: false,
        })
    }

    /// Verifies that `context` still permits all capabilities required by `classification`.
    pub fn verify_context_capabilities(
        context: &PolicyContext,
        classification: &ClassifiedAction,
    ) -> Result<(), PolicyError> {
        if classification
            .capabilities
            .contains(&Capability::GuestNetworkEgress)
            && !context.network_egress_enabled
        {
            return Err(PolicyError::CapabilityDenied {
                reason: "guest network egress is disabled by default policy".to_string(),
            });
        }

        if classification
            .capabilities
            .contains(&Capability::WorkspaceCopyBack)
            && !context.workspace_copy_back_granted
        {
            return Err(PolicyError::CapabilityDenied {
                reason: "workspace copy-back requires explicit task capability grant".to_string(),
            });
        }

        for capability in &classification.capabilities {
            if !context.granted_capabilities.contains(capability) {
                return Err(PolicyError::CapabilityDenied {
                    reason: format!("missing required task capability: {capability:?}"),
                });
            }
        }

        Ok(())
    }

    /// Mints an [`AuthorizedToolCall`] only if `request` matches scope, is unexpired, has not been
    /// replayed, and carries [`ApprovalDecision::Approved`].
    #[allow(clippy::too_many_arguments)]
    pub fn apply_approval(
        request: &ApprovalRequest,
        task_id: &TaskId,
        step_id: &PlanStepId,
        classification: ClassifiedAction,
        proposal: ToolProposal,
        decision: ApprovalDecision,
        now_epoch_secs: u64,
        consumed_approval_ids: &mut BTreeSet<String>,
    ) -> Result<AuthorizedToolCall, PolicyError> {
        if request.approval_id.trim().is_empty() {
            return Err(PolicyError::ApprovalScopeMismatch {
                approval_id: request.approval_id.clone(),
                reason: "approval_id must not be empty".to_string(),
            });
        }
        if consumed_approval_ids.contains(&request.approval_id) {
            return Err(PolicyError::ApprovalReplayed {
                approval_id: request.approval_id.clone(),
            });
        }
        if request.task_id != *task_id {
            return Err(PolicyError::ApprovalScopeMismatch {
                approval_id: request.approval_id.clone(),
                reason: format!(
                    "task_id mismatch (expected '{}', got '{}')",
                    request.task_id, task_id
                ),
            });
        }
        if request.step_id != *step_id {
            return Err(PolicyError::ApprovalScopeMismatch {
                approval_id: request.approval_id.clone(),
                reason: format!(
                    "step_id mismatch (expected '{}', got '{}')",
                    request.step_id, step_id
                ),
            });
        }
        if request.tool_name != proposal.tool_name || request.tool_name != classification.tool_name
        {
            return Err(PolicyError::ApprovalScopeMismatch {
                approval_id: request.approval_id.clone(),
                reason: format!(
                    "tool_name mismatch (approved '{}', proposed '{}')",
                    request.tool_name, proposal.tool_name
                ),
            });
        }
        if request.arguments != proposal.arguments {
            return Err(PolicyError::ApprovalScopeMismatch {
                approval_id: request.approval_id.clone(),
                reason: "tool arguments do not match approved request".to_string(),
            });
        }
        if request.capabilities != classification.capabilities
            || request.risk_tier != classification.risk_tier
        {
            return Err(PolicyError::ApprovalScopeMismatch {
                approval_id: request.approval_id.clone(),
                reason: "classification does not match approved request".to_string(),
            });
        }
        if request.is_expired_at(now_epoch_secs) {
            return Err(PolicyError::ApprovalExpired {
                approval_id: request.approval_id.clone(),
                expires_at_epoch_secs: request.expires_at_epoch_secs,
                now_epoch_secs,
            });
        }
        if decision != ApprovalDecision::Approved {
            return Err(PolicyError::ApprovalNotGranted { decision });
        }
        consumed_approval_ids.insert(request.approval_id.clone());
        Ok(AuthorizedToolCall {
            proposal,
            classification,
            approved_by_human: true,
        })
    }
}

fn require_non_empty_string<'a>(
    proposal: &'a ToolProposal,
    key: &str,
) -> Result<&'a str, PolicyError> {
    let Some(value) = proposal.arguments.get(key) else {
        return Err(PolicyError::InvalidArguments {
            tool_name: proposal.tool_name.clone(),
            reason: format!("missing required argument '{key}'"),
        });
    };
    let Some(text) = value.as_str() else {
        return Err(PolicyError::InvalidArguments {
            tool_name: proposal.tool_name.clone(),
            reason: format!("argument '{key}' must be a string"),
        });
    };
    if text.trim().is_empty() {
        return Err(PolicyError::InvalidArguments {
            tool_name: proposal.tool_name.clone(),
            reason: format!("argument '{key}' must not be empty"),
        });
    }
    if text.contains('\0') {
        return Err(PolicyError::InvalidArguments {
            tool_name: proposal.tool_name.clone(),
            reason: format!("argument '{key}' must not contain NUL bytes"),
        });
    }
    Ok(text)
}

fn is_destructive_shell_command(command: &str) -> bool {
    let lower = command.to_ascii_lowercase();
    lower.contains("rm -rf")
        || lower.contains("mkfs")
        || lower.contains("dd if=")
        || lower.contains("shutdown")
        || lower.contains("reboot")
        || lower.contains(":(){")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::BTreeMap;

    fn proposal(tool_name: &str, pairs: Vec<(&str, serde_json::Value)>) -> ToolProposal {
        let mut arguments = BTreeMap::new();
        for (k, v) in pairs {
            arguments.insert(k.to_string(), v);
        }
        ToolProposal {
            schema_version: CONTRACT_SCHEMA_VERSION,
            tool_name: tool_name.to_string(),
            arguments,
        }
    }

    #[test]
    fn memory_search_is_bounded_and_observation_only() -> Result<(), PolicyError> {
        let class =
            PolicyEngine::classify(&proposal("memory_search", vec![("query", json!("tabs"))]))?;
        assert!(class.idempotent);
        assert_eq!(
            class.capabilities,
            BTreeSet::from([Capability::GuestGuiObserve])
        );
        for args in [
            vec![],
            vec![("query", json!(" "))],
            vec![("query", json!("q".repeat(513)))],
            vec![("query", json!("tabs")), ("extra", json!(true))],
        ] {
            assert!(PolicyEngine::classify(&proposal("memory_search", args)).is_err());
        }
        Ok(())
    }

    #[test]
    fn policy_ignores_model_self_reported_risk_and_derives_deterministically()
    -> Result<(), Box<dyn std::error::Error>> {
        let context = PolicyContext::with_standard_guest_capabilities();
        let task_id = TaskId::new("task-policy-1")?;
        let step_id = PlanStepId::new("step-1")?;

        // Even if the model claims risk_tier=low, guest_shell must still be High and require approval.
        let shell_prop = proposal(
            "guest_shell",
            vec![("command", json!("ls -la")), ("risk_tier", json!("low"))],
        );
        let decision = PolicyEngine::evaluate(&context, &task_id, &step_id, &shell_prop);
        assert!(matches!(
            decision,
            PolicyDecision::RequiresApproval {
                classification: ClassifiedAction {
                    risk_tier: RiskTier::High,
                    idempotent: false,
                    ..
                },
                ..
            }
        ));

        // Read-only screenshot is Low risk, idempotent, and authorized directly.
        let shot_prop = proposal("guest_screenshot", vec![]);
        let shot_decision = PolicyEngine::evaluate(&context, &task_id, &step_id, &shot_prop);
        assert!(matches!(shot_decision, PolicyDecision::Authorized(_)));

        Ok(())
    }

    #[test]
    fn policy_denies_unknown_tools_and_default_disabled_capabilities()
    -> Result<(), Box<dyn std::error::Error>> {
        let context = PolicyContext::default();
        let task_id = TaskId::new("task-policy-2")?;
        let step_id = PlanStepId::new("step-1")?;

        let unknown = proposal("host_exec", vec![("command", json!("whoami"))]);
        assert!(matches!(
            PolicyEngine::evaluate(&context, &task_id, &step_id, &unknown),
            PolicyDecision::Denied {
                category: ErrorCategory::Denied,
                ..
            }
        ));

        let net = proposal(
            "guest_network_request",
            vec![("url", json!("https://example.com"))],
        );
        assert!(matches!(
            PolicyEngine::evaluate(&context, &task_id, &step_id, &net),
            PolicyDecision::Denied {
                category: ErrorCategory::Denied,
                ..
            }
        ));

        let copy_back = proposal("workspace_copy_back", vec![("path", json!("out.txt"))]);
        assert!(matches!(
            PolicyEngine::evaluate(&context, &task_id, &step_id, &copy_back),
            PolicyDecision::Denied {
                category: ErrorCategory::Denied,
                ..
            }
        ));

        Ok(())
    }

    #[test]
    fn policy_enforces_explicit_approval_to_mint_authorized_call()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut context = PolicyContext::default();
        context
            .granted_capabilities
            .insert(Capability::WorkspaceCopyBack);
        context.workspace_copy_back_granted = true;

        let task_id = TaskId::new("task-policy-3")?;
        let step_id = PlanStepId::new("step-copy")?;
        let prop = proposal("workspace_copy_back", vec![("path", json!("report.md"))]);

        let decision =
            PolicyEngine::evaluate_at(&context, &task_id, &step_id, &prop, 1000, "appr-1");
        let PolicyDecision::RequiresApproval {
            request,
            classification,
        } = decision
        else {
            return Err("expected RequiresApproval".into());
        };
        assert_eq!(
            request.expires_at_epoch_secs,
            1000 + DEFAULT_APPROVAL_TTL_SECS
        );

        let mut consumed = BTreeSet::new();

        // Rejection must fail to mint AuthorizedToolCall.
        assert!(matches!(
            PolicyEngine::apply_approval(
                &request,
                &task_id,
                &step_id,
                classification.clone(),
                prop.clone(),
                ApprovalDecision::Rejected,
                1010,
                &mut consumed,
            ),
            Err(PolicyError::ApprovalNotGranted { .. })
        ));

        // Explicit approval mints AuthorizedToolCall.
        let authorized = PolicyEngine::apply_approval(
            &request,
            &task_id,
            &step_id,
            classification.clone(),
            prop.clone(),
            ApprovalDecision::Approved,
            1010,
            &mut consumed,
        )?;
        assert!(authorized.approved_by_human());

        // Replaying the same approval_id must be rejected.
        assert!(matches!(
            PolicyEngine::apply_approval(
                &request,
                &task_id,
                &step_id,
                classification,
                prop,
                ApprovalDecision::Approved,
                1020,
                &mut consumed,
            ),
            Err(PolicyError::ApprovalReplayed { .. })
        ));

        Ok(())
    }

    #[test]
    fn policy_default_context_is_minimal_r0() -> Result<(), Box<dyn std::error::Error>> {
        let r0 = PolicyContext::default();
        let task_id = TaskId::new("task-r0")?;
        let step_id = PlanStepId::new("step-1")?;

        // Read-only tools are authorized in R0.
        assert!(matches!(
            PolicyEngine::evaluate(
                &r0,
                &task_id,
                &step_id,
                &proposal("guest_screenshot", vec![])
            ),
            PolicyDecision::Authorized(_)
        ));
        assert!(matches!(
            PolicyEngine::evaluate(
                &r0,
                &task_id,
                &step_id,
                &proposal("guest_fs_read", vec![("path", json!("/etc/os-release"))])
            ),
            PolicyDecision::Authorized(_)
        ));

        // Write, shell, GUI input, and staging are denied in R0 until explicitly granted.
        for prop in [
            proposal("guest_fs_write", vec![("path", json!("/tmp/x"))]),
            proposal("guest_shell", vec![("command", json!("ls"))]),
            proposal("guest_gui_act", vec![("action", json!("click"))]),
            proposal("workspace_stage", vec![("path", json!("src"))]),
        ] {
            assert!(matches!(
                PolicyEngine::evaluate(&r0, &task_id, &step_id, &prop),
                PolicyDecision::Denied {
                    category: ErrorCategory::Denied,
                    ..
                }
            ));
        }
        Ok(())
    }

    #[test]
    fn policy_rejects_expired_and_scope_mismatched_approvals()
    -> Result<(), Box<dyn std::error::Error>> {
        let context = PolicyContext::with_standard_guest_capabilities();
        let task_id = TaskId::new("task-policy-4")?;
        let other_task_id = TaskId::new("task-policy-other")?;
        let step_id = PlanStepId::new("step-shell")?;
        let other_step_id = PlanStepId::new("step-other")?;
        let prop = proposal("guest_shell", vec![("command", json!("ls -la"))]);

        let PolicyDecision::RequiresApproval {
            request,
            classification,
        } = PolicyEngine::evaluate_at(&context, &task_id, &step_id, &prop, 500, "appr-scope")
        else {
            return Err("expected RequiresApproval".into());
        };

        let mut consumed = BTreeSet::new();

        // Task mismatch
        assert!(matches!(
            PolicyEngine::apply_approval(
                &request,
                &other_task_id,
                &step_id,
                classification.clone(),
                prop.clone(),
                ApprovalDecision::Approved,
                510,
                &mut consumed,
            ),
            Err(PolicyError::ApprovalScopeMismatch { .. })
        ));

        // Step mismatch
        assert!(matches!(
            PolicyEngine::apply_approval(
                &request,
                &task_id,
                &other_step_id,
                classification.clone(),
                prop.clone(),
                ApprovalDecision::Approved,
                510,
                &mut consumed,
            ),
            Err(PolicyError::ApprovalScopeMismatch { .. })
        ));

        // Argument tampering mismatch
        let tampered_prop = proposal("guest_shell", vec![("command", json!("rm -rf /"))]);
        assert!(matches!(
            PolicyEngine::apply_approval(
                &request,
                &task_id,
                &step_id,
                classification.clone(),
                tampered_prop,
                ApprovalDecision::Approved,
                510,
                &mut consumed,
            ),
            Err(PolicyError::ApprovalScopeMismatch { .. })
        ));

        // Expired approval (at exact expires_at_epoch_secs)
        assert!(matches!(
            PolicyEngine::apply_approval(
                &request,
                &task_id,
                &step_id,
                classification,
                prop,
                ApprovalDecision::Approved,
                request.expires_at_epoch_secs,
                &mut consumed,
            ),
            Err(PolicyError::ApprovalExpired { .. })
        ));

        Ok(())
    }

    #[test]
    fn policy_validates_tool_proposal_schema_and_arguments()
    -> Result<(), Box<dyn std::error::Error>> {
        let context = PolicyContext::default();
        let task_id = TaskId::new("task-schema")?;
        let step_id = PlanStepId::new("step-1")?;

        // Bad schema_version
        let bad_schema = ToolProposal {
            schema_version: CONTRACT_SCHEMA_VERSION + 1,
            tool_name: "guest_screenshot".to_string(),
            arguments: BTreeMap::new(),
        };
        assert!(matches!(
            PolicyEngine::evaluate(&context, &task_id, &step_id, &bad_schema),
            PolicyDecision::Denied {
                category: ErrorCategory::Invalid,
                ..
            }
        ));

        // Missing required argument
        let missing_path = proposal("guest_fs_read", vec![]);
        assert!(matches!(
            PolicyEngine::evaluate(&context, &task_id, &step_id, &missing_path),
            PolicyDecision::Denied {
                category: ErrorCategory::Invalid,
                ..
            }
        ));

        // Wrong argument type
        let non_string_path = proposal("guest_fs_read", vec![("path", json!(42))]);
        assert!(matches!(
            PolicyEngine::evaluate(&context, &task_id, &step_id, &non_string_path),
            PolicyDecision::Denied {
                category: ErrorCategory::Invalid,
                ..
            }
        ));

        // NUL byte in path
        let nul_path = proposal("guest_fs_read", vec![("path", json!("/tmp/a\0b"))]);
        assert!(matches!(
            PolicyEngine::evaluate(&context, &task_id, &step_id, &nul_path),
            PolicyDecision::Denied {
                category: ErrorCategory::Invalid,
                ..
            }
        ));

        Ok(())
    }

    #[test]
    fn policy_gates_guest_browser_search_images_behind_explicit_approval()
    -> Result<(), Box<dyn std::error::Error>> {
        let prop = proposal(
            "guest_browser_search_images",
            vec![("query", json!("honeybees on purple flower"))],
        );
        let class = PolicyEngine::classify(&prop)?;
        assert_eq!(class.risk_tier, RiskTier::High);
        assert!(class.requires_approval);
        assert!(class.capabilities.contains(&Capability::GuestNetworkEgress));
        assert!(class.capabilities.contains(&Capability::GuestGuiInput));
        assert!(class.capabilities.contains(&Capability::GuestGuiObserve));

        let task_id = TaskId::new("task-browser-policy")?;
        let step_id = PlanStepId::new("step-browser-policy")?;

        // Default context denies network egress.
        let default_ctx = PolicyContext::with_standard_guest_capabilities();
        assert!(matches!(
            PolicyEngine::evaluate_at(&default_ctx, &task_id, &step_id, &prop, 200, "apr-deny"),
            PolicyDecision::Denied {
                category: ErrorCategory::Denied,
                ..
            }
        ));

        // When approval-mediated network egress is allowed, policy pauses for human approval.
        let mut approval_ctx = PolicyContext::with_standard_guest_capabilities();
        approval_ctx.allow_network_egress_via_approval = true;
        let PolicyDecision::RequiresApproval {
            request,
            classification,
        } = PolicyEngine::evaluate_at(&approval_ctx, &task_id, &step_id, &prop, 200, "apr-ask")
        else {
            return Err("expected RequiresApproval for guest_browser_search_images".into());
        };
        assert!(
            request
                .capabilities
                .contains(&Capability::GuestNetworkEgress)
        );

        let mut consumed = BTreeSet::new();
        assert!(
            PolicyEngine::apply_approval(
                &request,
                &task_id,
                &step_id,
                classification.clone(),
                prop.clone(),
                ApprovalDecision::Rejected,
                205,
                &mut consumed,
            )
            .is_err()
        );
        let authorized = PolicyEngine::apply_approval(
            &request,
            &task_id,
            &step_id,
            classification,
            prop,
            ApprovalDecision::Approved,
            205,
            &mut consumed,
        )?;
        assert!(authorized.approved_by_human());
        Ok(())
    }

    #[test]
    fn persistent_network_egress_authorizes_network_tools_without_weakening_copy_back()
    -> Result<(), Box<dyn std::error::Error>> {
        let task_id = TaskId::new("task-persist-net")?;
        let step_id = PlanStepId::new("step-persist-net")?;

        let mut ctx = PolicyContext::with_standard_guest_capabilities();
        ctx.network_egress_enabled = true;
        ctx.persistent_network_egress = true;
        ctx.workspace_copy_back_granted = true;
        ctx.granted_capabilities
            .insert(Capability::GuestNetworkEgress);
        ctx.granted_capabilities
            .insert(Capability::WorkspaceCopyBack);

        let browser_prop = proposal(
            "guest_browser_search_images",
            vec![("query", json!("honeybees violet flower red background"))],
        );
        assert!(matches!(
            PolicyEngine::evaluate_at(&ctx, &task_id, &step_id, &browser_prop, 200, "p-1"),
            PolicyDecision::Authorized(_)
        ));

        let net_prop = proposal(
            "guest_network_request",
            vec![("url", json!("https://duckduckgo.com"))],
        );
        assert!(matches!(
            PolicyEngine::evaluate_at(&ctx, &task_id, &step_id, &net_prop, 200, "p-2"),
            PolicyDecision::Authorized(_)
        ));

        // High-risk non-network tools must still require explicit human approval.
        let copy_prop = proposal("workspace_copy_back", vec![("path", json!("out.txt"))]);
        assert!(matches!(
            PolicyEngine::evaluate_at(&ctx, &task_id, &step_id, &copy_prop, 200, "p-3"),
            PolicyDecision::RequiresApproval { .. }
        ));
        Ok(())
    }

    #[test]
    fn visual_gui_browsing_is_authorized_while_url_open_follows_egress_policy()
    -> Result<(), Box<dyn std::error::Error>> {
        let task_id = TaskId::new("task-brave-pol")?;
        let step_id = PlanStepId::new("step-brave-1")?;
        let ctx = PolicyContext::with_standard_guest_capabilities();

        for (tool, args) in [
            (
                "guest_gui_click",
                vec![("x", json!(100)), ("y", json!(200))],
            ),
            ("guest_gui_scroll", vec![("dy", json!(-3))]),
            ("guest_gui_hotkey", vec![("keys", json!(["ctrl", "l"]))]),
            ("guest_app_open", vec![("desktop_id", json!("sample"))]),
            ("guest_browser_open", vec![]),
        ] {
            let prop = proposal(tool, args);
            assert!(
                matches!(
                    PolicyEngine::evaluate_at(&ctx, &task_id, &step_id, &prop, 100, "ok"),
                    PolicyDecision::Authorized(_)
                ),
                "expected {tool} without URL to authorize without approval blocking"
            );
        }

        // Opening external HTTPS URL with default-denied egress must fail closed.
        let nav_prop = proposal(
            "guest_browser_open",
            vec![("url", json!("https://duckduckgo.com"))],
        );
        assert!(matches!(
            PolicyEngine::evaluate_at(&ctx, &task_id, &step_id, &nav_prop, 100, "deny"),
            PolicyDecision::Denied { .. }
        ));
        Ok(())
    }
}
