//! Live end-to-end acceptance test for RUSTED AI prototype MVP.
//!
//! Exercises the real stack with zero mocks:
//! - Real `MistralRsEngine` with local Gemma 4 E2B Q4_K_M GGUF + BF16 vision projector
//! - Real `VmSupervisor` + QEMU/KVM isolated Ubuntu Desktop guest + SSH transport + `qemu-vdagent`
//! - Real host-side `NftablesHostFirewall` (`rustedtap0` + `/usr/local/sbin/rusted-ai-egress-ctl`)
//! - Real `PolicyEngine`, `ControlRoomService`, `ComposedTaskService`, and SQLite audit store
//!
//! Run with:
//! `CUDA_HOME=/usr/local/cuda-13.4 CUDARC_CUDA_VERSION=13040 RUSTED_AI_CONFIG=state/vm-runtime/e2b-demo.toml cargo test --release -p rusted-app --features cuda --test live_mvp_acceptance --locked -j1 -- --ignored --nocapture`

use rusted_api::{ControlRoomService, SubmitTaskRequest, VmDisplayStreamStatus};
use rusted_app::ApplicationRuntime;
use rusted_types::{TaskAuditEventKind, TaskState};
use rusted_vm::{GuestExecRequest, HostEgressFirewall, NetworkEgressState, NftablesHostFirewall};
use std::path::PathBuf;
use std::time::{Duration, Instant};

const BENCHMARK_PROMPT: &str = "Open the browser in your isolated Ubuntu desktop and search for images of honeybees on violet flowers with red in the background. Visually inspect the screenshot results and include the verified https:// search URL from the tool output in your final response.";

async fn assert_guest_outbound_allowed(
    guest_client: &dyn rusted_vm::GuestRuntimeClient,
    phase: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    assert!(
        matches!(
            guest_client.egress_state(),
            NetworkEgressState::Enabled { .. }
        ),
        "expected transport egress Enabled during phase={phase}, got {:?}",
        guest_client.egress_state()
    );
    let fw_status = NftablesHostFirewall::default().probe_status()?;
    assert_eq!(
        fw_status, "allow",
        "expected host nftables firewall to report 'allow' during phase={phase}"
    );
    let dns_resp = guest_client
        .exec_guest_command(
            &GuestExecRequest {
                program: "getent".to_string(),
                args: vec!["hosts".to_string(), "duckduckgo.com".to_string()],
                working_dir: None,
                max_output_bytes: 4096,
            },
            Duration::from_secs(15),
        )
        .await?;
    assert_eq!(
        dns_resp.exit_code, 0,
        "guest DNS resolution failed during phase={phase}: {}",
        dns_resp.stderr
    );
    let curl_resp = guest_client
        .exec_guest_command(
            &GuestExecRequest {
                program: "curl".to_string(),
                args: vec![
                    "-I".to_string(),
                    "-fsS".to_string(),
                    "--max-time".to_string(),
                    "20".to_string(),
                    "https://duckduckgo.com".to_string(),
                ],
                working_dir: None,
                max_output_bytes: 4096,
            },
            Duration::from_secs(25),
        )
        .await?;
    assert_eq!(
        curl_resp.exit_code, 0,
        "guest outbound curl failed during phase={phase}: {}",
        curl_resp.stderr
    );
    Ok(())
}

async fn run_single_benchmark_cycle(
    runtime: &ApplicationRuntime,
    run_index: usize,
) -> Result<(), Box<dyn std::error::Error>> {
    let service = runtime.service();
    let guest_client = runtime.guest_client();

    assert_guest_outbound_allowed(guest_client.as_ref(), &format!("run{run_index}_pre_task"))
        .await?;

    let started = Instant::now();
    let summary = service
        .submit_task(SubmitTaskRequest {
            objective: BENCHMARK_PROMPT.to_string(),
            workspace_grant_id: None,
            workspace_mode: None,
        })
        .await?;

    // Wait for real Gemma 4 E2B inference + persistent-egress browser workflow completion.
    let mut completed = service.get_task_detail(&summary.task_id).await?;
    let completion_deadline = Instant::now() + Duration::from_secs(360);
    while Instant::now() < completion_deadline {
        if completed.summary.state.is_terminal() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
        completed = service.get_task_detail(&summary.task_id).await?;
    }
    if completed.summary.state != TaskState::Completed {
        println!(
            "[LIVE_MVP:FAILURE_DETAIL] run={} summary={:?}",
            run_index, completed.summary
        );
        for ev in &completed.audit_events {
            println!("[LIVE_MVP:AUDIT] {:?}: {}", ev.kind, ev.summary);
        }
        if let Ok(shots) = service.list_vm_screenshots().await {
            println!("[LIVE_MVP:SHOTS_AT_FAILURE] count={}", shots.len());
        }
    }
    assert_eq!(
        completed.summary.state,
        TaskState::Completed,
        "run {run_index} did not complete cleanly: terminal_summary={:?}",
        completed.summary.terminal_summary
    );

    // Persistent prototype egress must remain enabled and reachable after task completion.
    assert_guest_outbound_allowed(
        guest_client.as_ref(),
        &format!("run{run_index}_post_completion"),
    )
    .await?;

    // Audit & grounded-evidence completeness assertions.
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
            .any(|e| e.kind == TaskAuditEventKind::ToolExecuted
                && e.summary.contains("guest_browser_search_images")
                && e.summary.contains("Succeeded")),
        "expected succeeded guest_browser_search_images tool execution"
    );
    let final_summary = completed.summary.terminal_summary.as_deref().unwrap_or("");
    assert!(
        !final_summary.trim().is_empty() && final_summary.contains("https://"),
        "expected grounded final response containing real evidence URL, got: {final_summary:?}"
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
#[ignore = "requires local Gemma 4 E2B CUDA, provisioned QEMU guest with spice-vdagent and DNS, rustedtap0, and /usr/local/sbin/rusted-ai-egress-ctl"]
async fn live_mvp_gemma4_e2b_persistent_egress_and_browser_acceptance()
-> Result<(), Box<dyn std::error::Error>> {
    let config_path = std::env::var_os("RUSTED_AI_CONFIG")
        .map(PathBuf::from)
        .ok_or("RUSTED_AI_CONFIG must point to a valid Gemma 4 E2B CUDA + VM TOML file (e.g. state/vm-runtime/e2b-demo.toml)")?;

    let runtime = ApplicationRuntime::start(Some(&config_path)).await?;
    assert!(
        runtime.config().vm.network_egress_enabled,
        "prototype MVP acceptance expects vm.network_egress_enabled = true"
    );
    assert!(
        runtime.guest_client().is_host_firewall_enforced(),
        "live acceptance requires host-enforced nftables firewall"
    );
    let model_load_started = Instant::now();
    let load_status = runtime.inference().load().await?;
    println!(
        "[LIVE_MVP:INFERENCE_LOADED] backend={:?} model={} loaded={} elapsed_ms={}",
        load_status.backend,
        load_status.model_path,
        load_status.loaded,
        model_load_started.elapsed().as_millis()
    );
    assert!(
        runtime.inference().status().loaded,
        "expected Gemma 4 E2B inference engine loaded"
    );

    // Execute the full live Gemma 4 E2B + guest browser benchmark.
    run_single_benchmark_cycle(&runtime, 1).await?;

    // Verify persistent egress stays enabled after task cancellation as well.
    let service = runtime.service();
    let guest_client = runtime.guest_client();
    let cancel_summary = service
        .submit_task(SubmitTaskRequest {
            objective: BENCHMARK_PROMPT.to_string(),
            workspace_grant_id: None,
            workspace_mode: None,
        })
        .await?;
    let _ = service.cancel_task(&cancel_summary.task_id).await;
    assert_guest_outbound_allowed(guest_client.as_ref(), "post_cancellation").await?;

    // Wait briefly so at least two 5-second automatic QMP ticks have completed cleanly.
    tokio::time::sleep(Duration::from_secs(6)).await;
    let health = service.health().await?;
    assert!(health.vm_ready, "expected vm_ready=true while live");
    assert_eq!(health.capture_interval_secs, 5);
    assert_eq!(
        health.display_stream_status,
        VmDisplayStreamStatus::Live,
        "expected automatic 5s QMP screenshot scheduler Live, got {:?}",
        health.display_stream_status
    );
    let screenshots = service.list_vm_screenshots().await?;
    assert!(
        screenshots.len() >= 2 && screenshots.len() <= 100,
        "expected >=2 scheduled screenshots in 100-frame buffer, got {}",
        screenshots.len()
    );
    assert!(
        screenshots.iter().any(|s| s.source == "scheduler"),
        "expected at least one source='scheduler' QMP screenshot"
    );
    let latest_bytes = service
        .get_vm_screenshot(&screenshots[0].screenshot_id)
        .await?;
    assert!(
        latest_bytes.bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        "expected valid PNG magic bytes for latest scheduled QMP screenshot"
    );
    println!(
        "[LIVE_MVP:SCHEDULER] status={:?} interval={}s screenshots={} latest_id={} latest_bytes={}",
        health.display_stream_status,
        health.capture_interval_secs,
        screenshots.len(),
        screenshots[0].screenshot_id,
        latest_bytes.bytes.len()
    );

    runtime.shutdown().await?;
    Ok(())
}
