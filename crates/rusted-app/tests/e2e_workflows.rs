//! M6 Representative End-to-End Workflow Scenarios (written/uncompiled under disk gate).
//!
//! Covers:
//! 1. Read-only guest inspection.
//! 2. Create/modify a file in the task-scoped guest workspace.
//! 3. Observe and verify the change.
//! 4. Produce a workspace diff.
//! 5. Reject copy-back and verify host remains unchanged.
//! 6. Approve copy-back and verify exact host file hash.
//! 7. Attempt unauthorized host access and verify denial.
//! 8. Request network capability and verify approval gating.
//! 9. Cancel an active task and verify persisted cancellation.
//! 10. Simulate VM loss and verify recovery/unknown-outcome handling.

use rusted_agent::{StepDispatchOutcome, TaskRecord, ToolDispatcher};
use rusted_api::{ControlRoomService, SubmitTaskRequest};
use rusted_app::config::AppConfig;
use rusted_app::orchestrator::{ComposedTaskService, StorageBundle, UnavailableGuestRuntimeClient};
use rusted_inference::{InferenceEngineConfig, MockInferenceEngine};
use rusted_policy::{AuthorizedToolCall, PolicyContext, PolicyDecision, PolicyEngine};
use rusted_types::{
    ApprovalDecision, CONTRACT_SCHEMA_VERSION, Capability, ErrorCategory, InferenceBackendKind,
    PlanStep, PlanStepId, TaskId, TaskPlan, TaskState, ToolExecutionResult, ToolExecutionStatus,
    ToolProposal,
};
use rusted_workspace::{
    CanonicalHostDir, ContentHash, GrantId, StagingLimits, WorkspaceAccessMode, WorkspaceBroker,
    WorkspaceGrant,
};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

struct WorkflowDispatcher {
    fail_unknown: bool,
}

impl ToolDispatcher for WorkflowDispatcher {
    fn dispatch(
        &mut self,
        step_id: &PlanStepId,
        call: AuthorizedToolCall,
    ) -> Result<ToolExecutionResult, rusted_agent::AgentError> {
        let status = if self.fail_unknown {
            ToolExecutionStatus::UnknownOutcome
        } else {
            ToolExecutionStatus::Succeeded
        };
        Ok(ToolExecutionResult {
            step_id: step_id.clone(),
            tool_name: call.proposal().tool_name.clone(),
            status,
            error_category: if self.fail_unknown {
                Some(ErrorCategory::UnknownOutcome)
            } else {
                None
            },
            summary: format!("executed {}", call.proposal().tool_name),
            observed_state: if self.fail_unknown {
                None
            } else {
                Some("verified state".to_string())
            },
        })
    }
}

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

/// Workflows 1–3 & 7–8 & 10: Read-only inspection, denied host access, network approval gating,
/// and VM loss -> UnknownOutcome observe-first handling.
#[test]
fn e2e_01_07_08_10_inspection_denial_network_gating_and_vm_loss()
-> Result<(), Box<dyn std::error::Error>> {
    let task_id = TaskId::new("e2e-task-1")?;
    let step_shot = PlanStepId::new("step-shot")?;
    let step_net = PlanStepId::new("step-net")?;
    let mut record = TaskRecord::new(task_id.clone());
    record.transition(TaskState::Understanding, None, "parsed")?;
    record.transition(TaskState::Planning, None, "planned")?;
    record.attach_plan(TaskPlan {
        schema_version: CONTRACT_SCHEMA_VERSION,
        task_id: task_id.clone(),
        goal: "Inspect guest and gate network".to_string(),
        steps: vec![
            PlanStep {
                id: step_shot.clone(),
                description: "Read-only screenshot".to_string(),
                tool_name: "guest_screenshot".to_string(),
                depends_on: vec![],
                expected_outcome: "Screenshot captured".to_string(),
                timeout_secs: 15,
            },
            PlanStep {
                id: step_net.clone(),
                description: "Request approved network".to_string(),
                tool_name: "guest_network_request".to_string(),
                depends_on: vec![step_shot.clone()],
                expected_outcome: "HTTP 200 observed".to_string(),
                timeout_secs: 15,
            },
        ],
    })?;

    // Workflow 1: Read-only guest_screenshot succeeds under minimal R0 context.
    let r0 = PolicyContext::default();
    let mut dispatcher = WorkflowDispatcher {
        fail_unknown: false,
    };
    record.transition(
        TaskState::Validating,
        Some(step_shot.clone()),
        "validate shot",
    )?;
    let shot_out = record.evaluate_and_dispatch_step(
        &r0,
        &step_shot,
        &proposal("guest_screenshot", vec![]),
        &mut dispatcher,
    )?;
    assert!(matches!(shot_out, StepDispatchOutcome::Observing(_)));
    record.record_observation_and_verify(&step_shot, true, "screenshot observed", true)?;

    // Workflow 7: Unauthorized host_exec is denied without reaching dispatcher.
    let host_decision = PolicyEngine::evaluate(
        &r0,
        &task_id,
        &step_net,
        &proposal("host_exec", vec![("command", json!("ls /"))]),
    );
    assert!(matches!(host_decision, PolicyDecision::Denied { .. }));

    // Workflow 8: Network capability requires explicit enablement + human approval.
    let mut net_ctx = PolicyContext::with_standard_guest_capabilities();
    net_ctx
        .granted_capabilities
        .insert(Capability::GuestNetworkEgress);
    net_ctx.network_egress_enabled = true;
    record.transition(
        TaskState::Validating,
        Some(step_net.clone()),
        "validate net",
    )?;
    let net_out = record.evaluate_and_dispatch_step(
        &net_ctx,
        &step_net,
        &proposal(
            "guest_network_request",
            vec![("url", json!("https://example.com"))],
        ),
        &mut dispatcher,
    )?;
    assert!(matches!(net_out, StepDispatchOutcome::AwaitingApproval(_)));

    // Workflow 10: Simulate VM loss (UnknownOutcome) upon approval -> transitions to Observing, not auto-retry.
    let mut vm_lost_dispatcher = WorkflowDispatcher { fail_unknown: true };
    let lost_out = record.resolve_approval_and_dispatch(
        &net_ctx,
        ApprovalDecision::Approved,
        Some("approved for e2e".to_string()),
        &mut vm_lost_dispatcher,
    )?;
    assert!(matches!(lost_out, StepDispatchOutcome::Observing(_)));
    assert_eq!(record.state(), TaskState::Observing);
    assert_eq!(record.retry_count(&step_net), 0);
    Ok(())
}

/// Workflows 2–6: Guest workspace staging, diff generation, rejected copy-back (host unchanged),
/// and approved copy-back with exact SHA-256 verification.
#[test]
fn e2e_02_to_06_workspace_diff_reject_and_approved_copy_back()
-> Result<(), Box<dyn std::error::Error>> {
    let base = std::env::temp_dir().join("rusted_e2e_ws");
    let _ = std::fs::remove_dir_all(&base);
    let host_dir = base.join("host");
    let staging_dir = base.join("staging");
    let return_dir = base.join("returned");
    let backup_dir = base.join("backup");
    std::fs::create_dir_all(&host_dir)?;
    std::fs::create_dir_all(&return_dir)?;
    std::fs::write(host_dir.join("notes.txt"), b"original\n")?;

    let task_id = TaskId::new("e2e-ws-1")?;
    let step_id = PlanStepId::new("step-copy")?;
    let grant = WorkspaceGrant {
        grant_id: GrantId::new("e2e-grant")?,
        task_id: task_id.clone(),
        canonical_host_root: CanonicalHostDir::new(&host_dir)?,
        mode: WorkspaceAccessMode::ReadWriteStaged,
        include_globs: Vec::new(),
        exclude_globs: Vec::new(),
        limits: StagingLimits::default(),
    };
    let broker = WorkspaceBroker::new(&staging_dir, &backup_dir);
    let staged = broker.create_staging_snapshot(&grant)?;

    // Guest modifies notes.txt and creates output.txt in return_dir.
    std::fs::write(return_dir.join("notes.txt"), b"updated by guest\n")?;
    std::fs::write(return_dir.join("output.txt"), b"new artifact\n")?;

    let proposal_cb = broker.prepare_copy_back(&grant, &staged.base_manifest, &return_dir)?;
    assert!(!proposal_cb.diff.added.is_empty());
    assert!(!proposal_cb.diff.modified.is_empty());

    // Workflow 5: Rejected copy-back leaves host unchanged.
    let mut ctx = PolicyContext::with_standard_guest_capabilities();
    ctx.granted_capabilities
        .insert(Capability::WorkspaceCopyBack);
    ctx.workspace_copy_back_granted = true;
    let prop = proposal("workspace_copy_back", vec![("path", json!("notes.txt"))]);
    let PolicyDecision::RequiresApproval {
        request,
        classification,
    } = PolicyEngine::evaluate_at(&ctx, &task_id, &step_id, &prop, 100, "apr-e2e-copy")
    else {
        return Err("expected RequiresApproval for copy-back".into());
    };
    let mut consumed = BTreeSet::new();
    assert!(
        PolicyEngine::apply_approval(
            &request,
            &task_id,
            &step_id,
            classification.clone(),
            prop.clone(),
            ApprovalDecision::Rejected,
            105,
            &mut consumed,
        )
        .is_err()
    );
    assert_eq!(std::fs::read(host_dir.join("notes.txt"))?, b"original\n");

    // Workflow 6: Approved copy-back updates host and matches expected SHA-256.
    let authorized = PolicyEngine::apply_approval(
        &request,
        &task_id,
        &step_id,
        classification,
        prop,
        ApprovalDecision::Approved,
        106,
        &mut consumed,
    )?;
    let _receipt = broker.apply_copy_back(
        &grant,
        &proposal_cb.suggested_plan,
        &return_dir,
        &authorized,
    )?;
    let host_bytes = std::fs::read(host_dir.join("notes.txt"))?;
    assert_eq!(host_bytes, b"updated by guest\n");
    assert_eq!(
        ContentHash::from_bytes(&host_bytes),
        ContentHash::from_bytes(b"updated by guest\n")
    );
    let _ = std::fs::remove_dir_all(&base);
    Ok(())
}

/// Workflow 9: Cancel an active task through ControlRoomService and verify persisted cancellation.
#[tokio::test]
async fn e2e_09_cancel_active_task_persists_cancelled_state()
-> Result<(), Box<dyn std::error::Error>> {
    let config = AppConfig::default();
    let inference = Arc::new(MockInferenceEngine::new(
        InferenceEngineConfig::with_defaults(
            std::path::PathBuf::from("models/gemma4-e2b/gemma-4-E2B-it-Q4_K_M.gguf"),
            std::path::PathBuf::from("models/gemma4-e2b/mmproj-gemma-4-E2B-it-BF16.gguf"),
            std::path::PathBuf::from("models/gemma4-e2b/metadata"),
            InferenceBackendKind::Cpu,
        ),
        "ok",
    ));
    let guest_client = Arc::new(UnavailableGuestRuntimeClient::new(false));
    let storage = StorageBundle::in_memory();
    let service =
        ComposedTaskService::new(config, inference, guest_client, storage.clone(), false)?;

    let summary = service
        .submit_task(SubmitTaskRequest {
            objective: "Long running task to cancel".to_string(),
            workspace_grant_id: None,
            workspace_mode: None,
        })
        .await?;
    let cancelled = service.cancel_task(&summary.task_id).await?;
    assert_eq!(cancelled.state, TaskState::Cancelled);

    let persisted = storage.tasks.get_task(&summary.task_id).await?;
    assert!(matches!(
        persisted,
        Some(t) if t.state == TaskState::Cancelled
    ));
    Ok(())
}
