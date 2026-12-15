//! Live end-to-end acceptance test for RUSTED AI MVP (Prompts 1–3).
//!
//! Exercises the real stack with zero mocks:
//! - Real `MistralRsEngine` with local Gemma 4 12B Q4_K_M GGUF + BF16 vision projector
//! - Real `VmSupervisor` + QEMU/KVM isolated Ubuntu Desktop guest + SSH transport
//! - Real host-side `NftablesHostFirewall` (`rustedtap0` + `/usr/local/sbin/rusted-ai-egress-ctl`)
//! - Real `PolicyEngine`, `ControlRoomService`, `ComposedTaskService`, and SQLite audit store
//!
//! Run with:
//! `RUSTED_AI_CONFIG=/path/to/12b-cuda.toml cargo test --release -p rusted-app --features cuda --test live_mvp_acceptance --locked -j1 -- --ignored --nocapture`

use rusted_api::{ControlRoomService, SubmitApprovalRequest, SubmitTaskRequest};
use rusted_app::ApplicationRuntime;
use rusted_storage::ArtifactKind;
use rusted_types::{ApprovalDecision, Capability, TaskAuditEventKind, TaskState};
use rusted_vm::{GuestExecRequest, HostEgressFirewall, NetworkEgressState, NftablesHostFirewall};
use std::path::PathBuf;
use std::time::{Duration, Instant};

const BENCHMARK_PROMPT: &str =
    "Find images of honeybees on violet flowers with red in the background.";

async fn assert_guest_outbound_blocked(
    guest_client: &dyn rusted_vm::GuestRuntimeClient,
    phase: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    assert_eq!(
        guest_client.egress_state(),
        NetworkEgressState::Disabled,
        "expected transport egress Disabled during phase={phase}"
    );
    let fw_status = NftablesHostFirewall::default().probe_status()?;
    assert_eq!(
        fw_status, "deny",
        "expected host nftables firewall to report 'deny' during phase={phase}"
    );
    let resp = guest_client
        .exec_guest_command(
            &GuestExecRequest {
                program: "curl".to_string(),
                args: vec![
                    "-fsS".to_string(),
                    "--max-time".to_string(),
                    "4".to_string(),
                    "https://duckduckgo.com".to_string(),
                ],
                working_dir: None,
                max_output_bytes: 4096,
            },
            Duration::from_secs(10),
        )
        .await?;
    assert_ne!(
        resp.exit_code, 0,
        "guest outbound curl unexpectedly succeeded during phase={phase}"
    );
    Ok(())
}

async fn run_single_benchmark_cycle(
    runtime: &ApplicationRuntime,
    run_index: usize,
) -> Result<(), Box<dyn std::error::Error>> {
    let service = runtime.service();
    let guest_client = runtime.guest_client();

    assert_guest_outbound_blocked(
        guest_client.as_ref(),
        &format!("run{run_index}_pre_approval"),
    )
    .await?;

    let started = Instant::now();
    let summary = service
        .submit_task(SubmitTaskRequest {
            objective: BENCHMARK_PROMPT.to_string(),
            workspace_grant_id: None,
            workspace_mode: None,
        })
        .await?;

    // Wait for real Gemma 4 inference to propose guest_browser_search_images and pause for approval.
    let mut detail = service.get_task_detail(&summary.task_id).await?;
    let approval_deadline = Instant::now() + Duration::from_secs(240);
    while Instant::now() < approval_deadline {
        if detail.summary.state == TaskState::AwaitingApproval && !detail.approvals.is_empty() {
            break;
        }
        assert!(
            !detail.summary.state.is_terminal(),
            "run {run_index} terminated prematurely in {:?} before approval: {:?}",
            detail.summary.state,
            detail.summary.terminal_summary
        );
        tokio::time::sleep(Duration::from_millis(500)).await;
        detail = service.get_task_detail(&summary.task_id).await?;
    }
    assert_eq!(
        detail.summary.state,
        TaskState::AwaitingApproval,
        "run {run_index} did not pause in AwaitingApproval"
    );
    let pending = detail
        .approvals
        .iter()
        .find(|a| a.request.tool_name == "guest_browser_search_images")
        .ok_or("expected pending approval for guest_browser_search_images")?;
    assert!(
        pending
            .request
            .capabilities
            .contains(&Capability::GuestNetworkEgress)
    );
    assert_guest_outbound_blocked(
        guest_client.as_ref(),
        &format!("run{run_index}_while_awaiting_approval"),
    )
    .await?;

    // Real Control Room human approval.
    service
        .submit_approval(SubmitApprovalRequest {
            task_id: summary.task_id.clone(),
            step_id: pending.request.step_id.clone(),
            decision: ApprovalDecision::Approved,
            reviewer_note: Some(format!("live MVP acceptance run {run_index}")),
        })
        .await?;

    // Wait for Firefox launch, screenshot capture, vision verification, and completion.
    let mut completed = service.get_task_detail(&summary.task_id).await?;
    let completion_deadline = Instant::now() + Duration::from_secs(360);
    while Instant::now() < completion_deadline {
        if completed.summary.state.is_terminal() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
        completed = service.get_task_detail(&summary.task_id).await?;
    }
    assert_eq!(
        completed.summary.state,
        TaskState::Completed,
        "run {run_index} did not complete cleanly: terminal_summary={:?}",
        completed.summary.terminal_summary
    );

    // Post-completion revocation must block guest outbound traffic again.
    assert_guest_outbound_blocked(
        guest_client.as_ref(),
        &format!("run{run_index}_post_completion"),
    )
    .await?;

    // Audit & artifact completeness assertions.
    assert!(
        completed
            .audit_events
            .iter()
            .any(|e| e.kind == TaskAuditEventKind::InferenceRequest)
    );
    assert!(
        completed
            .audit_events
            .iter()
            .any(|e| e.kind == TaskAuditEventKind::InferenceResponse)
    );
    assert!(
        completed
            .audit_events
            .iter()
            .any(|e| e.kind == TaskAuditEventKind::PolicyEvaluated
                && e.summary.contains("egress enabled"))
    );
    assert!(
        completed
            .audit_events
            .iter()
            .any(|e| e.kind == TaskAuditEventKind::PolicyEvaluated
                && e.summary.contains("egress revoked"))
    );
    assert!(
        completed
            .audit_events
            .iter()
            .any(|e| e.kind == TaskAuditEventKind::ApprovalRecorded)
    );
    assert!(
        completed
            .audit_events
            .iter()
            .any(|e| e.kind == TaskAuditEventKind::ToolExecuted)
    );
    assert!(
        completed
            .artifacts
            .iter()
            .any(|a| a.kind == ArtifactKind::Screenshot)
    );
    assert!(
        completed
            .summary
            .terminal_summary
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
    );

    println!(
        "[LIVE_MVP:RUN_{run_index}] task_id={} elapsed_ms={} artifacts={} audit_events={}",
        summary.task_id,
        started.elapsed().as_millis(),
        completed.artifacts.len(),
        completed.audit_events.len()
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires local Gemma 4 12B CUDA, provisioned QEMU guest, rustedtap0, and /usr/local/sbin/rusted-ai-egress-ctl"]
async fn live_mvp_end_to_end_twice_and_egress_revocation_matrix()
-> Result<(), Box<dyn std::error::Error>> {
    let config_path = std::env::var_os("RUSTED_AI_CONFIG")
        .map(PathBuf::from)
        .ok_or("RUSTED_AI_CONFIG must point to a valid 12B CUDA + VM TOML file")?;

    let runtime = ApplicationRuntime::start(Some(&config_path)).await?;
    assert!(
        runtime.guest_client().is_host_firewall_enforced(),
        "live acceptance requires host-enforced nftables firewall"
    );

    // Execute the full live benchmark twice from a clean start.
    run_single_benchmark_cycle(&runtime, 1).await?;
    run_single_benchmark_cycle(&runtime, 2).await?;

    // Verify revocation on approval rejection.
    let service = runtime.service();
    let guest_client = runtime.guest_client();
    let rej_summary = service
        .submit_task(SubmitTaskRequest {
            objective: BENCHMARK_PROMPT.to_string(),
            workspace_grant_id: None,
            workspace_mode: None,
        })
        .await?;
    let mut rej_detail = service.get_task_detail(&rej_summary.task_id).await?;
    for _ in 0..480 {
        if rej_detail.summary.state == TaskState::AwaitingApproval
            && !rej_detail.approvals.is_empty()
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
        rej_detail = service.get_task_detail(&rej_summary.task_id).await?;
    }
    let rej_pending = rej_detail
        .approvals
        .iter()
        .find(|a| a.request.tool_name == "guest_browser_search_images")
        .ok_or("expected pending approval in rejection check")?;
    service
        .submit_approval(SubmitApprovalRequest {
            task_id: rej_summary.task_id.clone(),
            step_id: rej_pending.request.step_id.clone(),
            decision: ApprovalDecision::Rejected,
            reviewer_note: Some("verify egress remains blocked on rejection".to_string()),
        })
        .await?;
    assert_guest_outbound_blocked(guest_client.as_ref(), "post_rejection").await?;

    // Verify revocation on cancellation after approval.
    let cancel_summary = service
        .submit_task(SubmitTaskRequest {
            objective: BENCHMARK_PROMPT.to_string(),
            workspace_grant_id: None,
            workspace_mode: None,
        })
        .await?;
    let mut cancel_detail = service.get_task_detail(&cancel_summary.task_id).await?;
    for _ in 0..480 {
        if cancel_detail.summary.state == TaskState::AwaitingApproval
            && !cancel_detail.approvals.is_empty()
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
        cancel_detail = service.get_task_detail(&cancel_summary.task_id).await?;
    }
    let cancel_pending = cancel_detail
        .approvals
        .iter()
        .find(|a| a.request.tool_name == "guest_browser_search_images")
        .ok_or("expected pending approval in cancellation check")?;
    service
        .submit_approval(SubmitApprovalRequest {
            task_id: cancel_summary.task_id.clone(),
            step_id: cancel_pending.request.step_id.clone(),
            decision: ApprovalDecision::Approved,
            reviewer_note: Some("approve then cancel to verify host revocation".to_string()),
        })
        .await?;
    let _ = service.cancel_task(&cancel_summary.task_id).await;
    assert_guest_outbound_blocked(guest_client.as_ref(), "post_cancellation").await?;

    runtime.shutdown().await?;
    Ok(())
}
