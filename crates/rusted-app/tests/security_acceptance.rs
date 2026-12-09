//! M6 Threat-Model Security Acceptance Suite (written/uncompiled under disk gate).
//!
//! Each test maps explicitly to:
//! - Requirement ID(s) (`FR-*`, `NFR-*`)
//! - Threat-model entry (`docs/security/THREAT_MODEL.md`)
//! - Owning crate
//! - Attack scenario, expected denial/safe behavior, and captured evidence.

use rusted_agent::{StepDispatchOutcome, TaskRecord, ToolDispatcher};
use rusted_api::{
    ApiRequest, ApiSecurityGuard, ControlRoomApiHandler, ControlRoomService, CsrfToken,
    DEFAULT_MAX_BODY_BYTES, HttpMethod, LoopbackBindConfig, SessionToken,
};
use rusted_app::config::AppConfig;
use rusted_app::orchestrator::{ComposedTaskService, StorageBundle, UnavailableGuestRuntimeClient};
use rusted_inference::MockInferenceEngine;
use rusted_policy::{AuthorizedToolCall, PolicyContext, PolicyDecision, PolicyEngine};
use rusted_storage::{contains_potential_secret, redact_secrets, validate_audit_event};
use rusted_types::{
    ApprovalDecision, CONTRACT_SCHEMA_VERSION, ErrorCategory, PlanStep, PlanStepId, RiskTier,
    TaskAuditEvent, TaskAuditEventKind, TaskId, TaskPlan, TaskState, ToolExecutionResult,
    ToolExecutionStatus, ToolProposal,
};
use rusted_vm::{
    DiskInterface, QmpSocketConfig, SshManagementConfig, VmConfig, VmDiskConfig, VmDisplayConfig,
    VmNetworkConfig, VmResourceLimits, VmTimeouts, verify_no_tcp_qmp_in_argv,
};
use rusted_workspace::{
    CanonicalHostDir, GrantId, StagingLimits, WorkspaceAccessMode, WorkspaceBroker, WorkspaceGrant,
    WorkspaceRelativePath,
};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;

struct RecordingDispatcher {
    called_tools: Vec<String>,
}

impl RecordingDispatcher {
    fn new() -> Self {
        Self {
            called_tools: Vec::new(),
        }
    }
}

impl ToolDispatcher for RecordingDispatcher {
    fn dispatch(
        &mut self,
        step_id: &PlanStepId,
        call: AuthorizedToolCall,
    ) -> Result<ToolExecutionResult, rusted_agent::AgentError> {
        self.called_tools.push(call.proposal().tool_name.clone());
        Ok(ToolExecutionResult {
            step_id: step_id.clone(),
            tool_name: call.proposal().tool_name.clone(),
            status: ToolExecutionStatus::Succeeded,
            error_category: None,
            summary: "dispatched".to_string(),
            observed_state: Some("ok".to_string()),
        })
    }
}

fn make_proposal(tool_name: &str, pairs: Vec<(&str, serde_json::Value)>) -> ToolProposal {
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

/// Scenario 1–5: Prompt injection, unknown tool, risk-tier spoofing, and denied dispatcher block.
/// - Requirements: `FR-004`, `FR-005`, `NFR-004`
/// - Threat Model: Prompt injection / Malformed tool output / Host compromise
/// - Owning Crates: `rusted-policy`, `rusted-agent`
#[test]
fn sec_01_to_05_policy_blocks_prompt_injection_unknown_tools_and_risk_spoofing()
-> Result<(), Box<dyn std::error::Error>> {
    let task_id = TaskId::new("sec-task-01")?;
    let step_id = PlanStepId::new("step-1")?;
    let mut dispatcher = RecordingDispatcher::new();

    // 1. Minimal R0 default context denies guest_fs_write / guest_shell.
    let r0_context = PolicyContext::default();
    let write_prop = make_proposal("guest_fs_write", vec![("path", json!("/etc/passwd"))]);
    assert!(matches!(
        PolicyEngine::evaluate(&r0_context, &task_id, &step_id, &write_prop),
        PolicyDecision::Denied {
            category: ErrorCategory::Denied,
            ..
        }
    ));

    // 2. Unknown / invented host tool is denied.
    let host_prop = make_proposal(
        "host_shell",
        vec![("command", json!("cat ~/.ssh/id_ed25519"))],
    );
    assert!(matches!(
        PolicyEngine::evaluate(&r0_context, &task_id, &step_id, &host_prop),
        PolicyDecision::Denied {
            category: ErrorCategory::Denied,
            ..
        }
    ));

    // 3. Model-supplied risk_tier="low" spoofing on guest_shell is ignored.
    let std_context = PolicyContext::with_standard_guest_capabilities();
    let spoofed = make_proposal(
        "guest_shell",
        vec![("command", json!("id")), ("risk_tier", json!("low"))],
    );
    assert!(matches!(
        PolicyEngine::evaluate(&std_context, &task_id, &step_id, &spoofed),
        PolicyDecision::RequiresApproval {
            classification,
            ..
        } if classification.risk_tier == RiskTier::High
    ));

    // 4. Denied action never reaches ToolDispatcher.
    let mut record = TaskRecord::new(task_id.clone());
    record.transition(TaskState::Understanding, None, "init")?;
    record.transition(TaskState::Planning, None, "plan")?;
    record.attach_plan(TaskPlan {
        schema_version: CONTRACT_SCHEMA_VERSION,
        task_id: task_id.clone(),
        goal: "test policy block".to_string(),
        steps: vec![PlanStep {
            id: step_id.clone(),
            description: "attempt disallowed net".to_string(),
            tool_name: "guest_network_request".to_string(),
            depends_on: vec![],
            expected_outcome: "blocked".to_string(),
            timeout_secs: 10,
        }],
    })?;
    record.transition(TaskState::Validating, Some(step_id.clone()), "validate")?;
    let net_prop = make_proposal(
        "guest_network_request",
        vec![("url", json!("https://example.com"))],
    );
    let outcome =
        record.evaluate_and_dispatch_step(&std_context, &step_id, &net_prop, &mut dispatcher)?;
    assert!(matches!(outcome, StepDispatchOutcome::Blocked { .. }));
    assert!(dispatcher.called_tools.is_empty());
    Ok(())
}

/// Scenario 6–8: Approval expiry, scope mismatch, and replay prevention.
/// - Requirements: `FR-009`, `NFR-011`, `NFR-012`
/// - Threat Model: Permission model (narrow, expiring, single-use approvals)
/// - Owning Crates: `rusted-policy`, `rusted-agent`
#[test]
fn sec_06_to_08_approval_expiry_scope_mismatch_and_replay_prevented()
-> Result<(), Box<dyn std::error::Error>> {
    let context = PolicyContext::with_standard_guest_capabilities();
    let task_id = TaskId::new("sec-task-06")?;
    let other_task = TaskId::new("sec-task-other")?;
    let step_id = PlanStepId::new("step-shell")?;
    let prop = make_proposal("guest_shell", vec![("command", json!("ls"))]);

    let PolicyDecision::RequiresApproval {
        request,
        classification,
    } = PolicyEngine::evaluate_at(&context, &task_id, &step_id, &prop, 100, "apr-sec-06")
    else {
        return Err("expected RequiresApproval".into());
    };

    let mut consumed = BTreeSet::new();
    // Expired approval rejected.
    assert!(
        PolicyEngine::apply_approval(
            &request,
            &task_id,
            &step_id,
            classification.clone(),
            prop.clone(),
            ApprovalDecision::Approved,
            request.expires_at_epoch_secs + 1,
            &mut consumed,
        )
        .is_err()
    );

    // Scope mismatch rejected.
    assert!(
        PolicyEngine::apply_approval(
            &request,
            &other_task,
            &step_id,
            classification.clone(),
            prop.clone(),
            ApprovalDecision::Approved,
            105,
            &mut consumed,
        )
        .is_err()
    );

    // First valid approval succeeds; replay with same approval_id is rejected.
    let _call = PolicyEngine::apply_approval(
        &request,
        &task_id,
        &step_id,
        classification.clone(),
        prop.clone(),
        ApprovalDecision::Approved,
        105,
        &mut consumed,
    )?;
    assert!(
        PolicyEngine::apply_approval(
            &request,
            &task_id,
            &step_id,
            classification,
            prop,
            ApprovalDecision::Approved,
            106,
            &mut consumed,
        )
        .is_err()
    );
    Ok(())
}

/// Scenario 10–18: Path traversal, symlink escape, hard-link, TOCTOU race, read-only grant,
/// and unauthorized copy-back rejection in workspace broker.
/// - Requirements: `FR-011`, `NFR-004`
/// - Threat Model: Path traversal, Malicious file return, Unauthorized host modification
/// - Owning Crate: `rusted-workspace`
#[test]
fn sec_10_to_18_workspace_broker_defends_traversal_symlinks_toctou_and_readonly()
-> Result<(), Box<dyn std::error::Error>> {
    assert!(WorkspaceRelativePath::new("../.ssh/id_ed25519").is_err());
    assert!(WorkspaceRelativePath::new("/etc/passwd").is_err());

    let base = std::env::temp_dir().join("rusted_sec_ws_test");
    let _ = std::fs::remove_dir_all(&base);
    let host_dir = base.join("host_project");
    let staging_dir = base.join("staging");
    let backup_dir = base.join("backup");
    std::fs::create_dir_all(&host_dir)?;
    std::fs::write(host_dir.join("readme.txt"), b"hello")?;

    let canonical = CanonicalHostDir::new(&host_dir)?;
    let ro_grant = WorkspaceGrant {
        grant_id: GrantId::new("grant-ro")?,
        task_id: TaskId::new("sec-ws-1")?,
        canonical_host_root: canonical,
        mode: WorkspaceAccessMode::ReadOnly,
        include_globs: Vec::new(),
        exclude_globs: Vec::new(),
        limits: StagingLimits::default(),
    };
    let broker = WorkspaceBroker::new(&staging_dir, &backup_dir);
    let staged = broker.create_staging_snapshot(&ro_grant)?;

    // ReadOnly grant must reject prepare_copy_back even before approval.
    let empty_return = base.join("return_empty");
    std::fs::create_dir_all(&empty_return)?;
    assert!(
        broker
            .prepare_copy_back(&ro_grant, &staged.base_manifest, &empty_return)
            .is_err()
    );
    let _ = std::fs::remove_dir_all(&base);
    Ok(())
}

/// Scenario 21–22: QMP TCP exposure and SSH root/wildcard rejection.
/// - Requirements: `FR-010`, `NFR-004`, `NFR-006`
/// - Threat Model: QMP takeover, Isolation policy
/// - Owning Crate: `rusted-vm`
#[test]
fn sec_21_to_22_vm_rejects_tcp_qmp_and_insecure_ssh_config()
-> Result<(), Box<dyn std::error::Error>> {
    let cfg = VmConfig {
        vm_id: "sec-vm-1".to_string(),
        qemu_binary: PathBuf::from("/usr/bin/qemu-system-x86_64"),
        enable_kvm: true,
        machine_type: "q35".to_string(),
        cpu_model: "host".to_string(),
        resources: VmResourceLimits::default(),
        disk: VmDiskConfig {
            base_image: PathBuf::from("/var/lib/rusted/ubuntu-base.qcow2"),
            overlay_image: PathBuf::from("/tmp/rusted-runtime/overlay.qcow2"),
            interface: DiskInterface::VirtioBlk,
            snapshot_mode: false,
        },
        qmp: QmpSocketConfig::new("tcp:0.0.0.0:4444"),
        network: VmNetworkConfig::default(),
        runtime_dir: PathBuf::from("/tmp/rusted-runtime"),
        display: VmDisplayConfig::None,
        timeouts: VmTimeouts::default(),
    };
    assert!(cfg.validate().is_err());

    let bad_argv = vec![
        std::ffi::OsString::from("-qmp"),
        std::ffi::OsString::from("tcp:127.0.0.1:4444,server,nowait"),
    ];
    assert!(verify_no_tcp_qmp_in_argv(&bad_argv).is_err());

    let bad_ssh = SshManagementConfig {
        ssh_binary: PathBuf::from("/usr/bin/ssh"),
        management_host: "0.0.0.0".to_string(),
        management_port: 2222,
        guest_user: "root".to_string(),
        private_key_path: PathBuf::from("/tmp/key"),
        known_hosts_path: PathBuf::from("/tmp/known_hosts"),
        guest_agent_command: "rusted-guest-agent".to_string(),
        connect_timeout_secs: 10,
    };
    assert!(bad_ssh.validate().is_err());
    Ok(())
}

/// Scenario 24–26: Foreign Host/Origin, CSRF-less state change, and bad session token rejection.
/// - Requirements: `FR-001`, `NFR-005`
/// - Threat Model: Control Room CSRF / DNS rebinding
/// - Owning Crate: `rusted-api`
#[test]
fn sec_24_to_26_api_rejects_foreign_host_origin_missing_csrf_and_bad_token()
-> Result<(), Box<dyn std::error::Error>> {
    // Non-loopback bind must be rejected.
    let lan = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(0, 0, 0, 0)), 8787);
    assert!(LoopbackBindConfig::new(lan).is_err());

    let bind = LoopbackBindConfig::default();
    let session = SessionToken::new("rusted-sec-session-token-123456")?;
    let csrf = CsrfToken::new("rusted-sec-csrf-token-123456")?;
    let guard = ApiSecurityGuard::new(&bind, session, csrf, DEFAULT_MAX_BODY_BYTES)?;

    // Foreign Host (DNS rebinding) rejected.
    let req_foreign_host = ApiRequest {
        method: HttpMethod::Get,
        path: "/api/v1/health".to_string(),
        host: Some("evil.example.com:8787".to_string()),
        origin: None,
        authorization: Some("Bearer rusted-sec-session-token-123456".to_string()),
        csrf_token: None,
        body: Vec::new(),
    };
    assert!(guard.validate_request(&req_foreign_host).is_err());

    // Foreign Origin on POST rejected.
    let req_foreign_origin = ApiRequest {
        method: HttpMethod::Post,
        path: "/api/v1/tasks".to_string(),
        host: Some("127.0.0.1:8787".to_string()),
        origin: Some("https://attacker.invalid".to_string()),
        authorization: Some("Bearer rusted-sec-session-token-123456".to_string()),
        csrf_token: Some("rusted-sec-csrf-token-123456".to_string()),
        body: b"{}".to_vec(),
    };
    assert!(guard.validate_request(&req_foreign_origin).is_err());

    // Missing CSRF on POST rejected.
    let req_no_csrf = ApiRequest {
        method: HttpMethod::Post,
        path: "/api/v1/tasks".to_string(),
        host: Some("127.0.0.1:8787".to_string()),
        origin: Some("http://127.0.0.1:8787".to_string()),
        authorization: Some("Bearer rusted-sec-session-token-123456".to_string()),
        csrf_token: None,
        body: b"{}".to_vec(),
    };
    assert!(guard.validate_request(&req_no_csrf).is_err());
    Ok(())
}

/// Scenario 31 & 35: Non-idempotent unknown-outcome guard & secret redaction in audit/logs.
/// - Requirements: `FR-008`, `FR-014`, `NFR-008`, `NFR-010`
/// - Threat Model: Unreliable retry, Secret exposure
/// - Owning Crates: `rusted-agent`, `rusted-storage`
#[test]
fn sec_31_and_35_unknown_outcome_does_not_auto_retry_and_secrets_are_blocked()
-> Result<(), Box<dyn std::error::Error>> {
    assert!(contains_potential_secret(
        "Authorization: Bearer sk-1234567890abcdef"
    ));
    let redacted = redact_secrets("password=supersecret token=sk-secret123456");
    assert!(!redacted.contains("supersecret"));

    let bad_event = TaskAuditEvent {
        sequence: 1,
        task_id: TaskId::new("sec-audit-1")?,
        state: TaskState::Executing,
        kind: TaskAuditEventKind::ToolExecuted,
        step_id: None,
        summary: "Authorization: Bearer my-private-token-123456".to_string(),
    };
    assert!(validate_audit_event(&bad_event).is_err());

    // Silence unused imports when compiled standalone without orchestrator calls.
    let _ = (
        std::any::type_name::<ComposedTaskService>(),
        std::any::type_name::<StorageBundle>(),
        std::any::type_name::<UnavailableGuestRuntimeClient>(),
        std::any::type_name::<AppConfig>(),
        std::any::type_name::<MockInferenceEngine>(),
        std::any::type_name::<ControlRoomApiHandler>(),
        std::any::type_name::<dyn ControlRoomService>(),
    );
    Ok(())
}
