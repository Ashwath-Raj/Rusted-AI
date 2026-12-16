//! Live end-to-end acceptance suite for RUSTED AI (CUDA + QEMU/Brave + Control Room).
//!
//! Exercises the real stack with zero mocks:
//! - Real `MistralRsEngine` with local Gemma 4 E2B Q4_K_M GGUF + BF16 vision projector (CUDA)
//! - Real `VmSupervisor` + QEMU/KVM isolated Ubuntu Desktop guest + Brave Browser + SSH + vdagent
//! - Real host-side `NftablesHostFirewall` (`rustedtap0` + `/usr/local/sbin/rusted-ai-egress-ctl`)
//! - Real `PolicyEngine`, `ControlRoomService`, `ComposedTaskService`, SQLite audit/hierarchy store,
//!   Markdown learning memory, and loopback Axum Control Room HTTP endpoints.
//!
//! Run with:
//! `CUDA_HOME=/usr/local/cuda-13.4 CUDARC_CUDA_VERSION=13040 CUDA_COMPUTE_CAP=86 RUSTED_AI_CONFIG=state/vm-runtime/e2b-demo.toml CARGO_BUILD_JOBS=2 cargo test --release -p rusted-app --features cuda --test live_mvp_acceptance --locked -j1 -- --ignored --nocapture`

use rusted_api::{
    ControlRoomService, LoopbackBindConfig, SubmitTaskRequest, TaskInstructionRequest,
    VmDisplayStreamStatus, bind_loopback_listener, serve_on_listener,
};
use rusted_app::ApplicationRuntime;
use rusted_types::{ConversationRole, TaskAuditEventKind, TaskState};
use rusted_vm::{GuestExecRequest, HostEgressFirewall, NetworkEgressState, NftablesHostFirewall};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const LEARN_BRAVE_PROMPT: &str = "Use plan_manage(action='create_subtasks'), call guest_browser_open without a url parameter, call guest_gui_hotkey(keys=['ctrl','l']), inspect the resulting screenshot, and record one verified lesson by calling memory_record_lesson with title, category='navigation', observation, attempt, result, reusable_lesson, verified=true, and confidence=0.9 before giving your final summary.";

const HONEYBEE_BRAVE_PROMPT: &str = "Open Brave Browser using guest_browser_search_images with query='honeybees on violet flower red background', inspect the resulting Brave screenshot visually, scroll down once with guest_gui_scroll(dy=-400) if needed, and report what you visually observe along with the verified https:// URL from the tool output.";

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

async fn wait_for_task_completion(
    service: &dyn ControlRoomService,
    task_id: &rusted_types::TaskId,
    label: &str,
    timeout_secs: u64,
) -> Result<rusted_api::TaskDetailView, Box<dyn std::error::Error>> {
    let mut detail = service.get_task_detail(task_id).await?;
    let deadline = Instant::now() + Duration::from_secs(timeout_secs);
    while Instant::now() < deadline {
        if detail.summary.state.is_terminal() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
        detail = service.get_task_detail(task_id).await?;
    }
    if detail.summary.state != TaskState::Completed {
        println!("[LIVE_MVP:{label}_FAILURE] summary={:?}", detail.summary);
        for ev in &detail.audit_events {
            println!("[LIVE_MVP:{label}_AUDIT] {:?}: {}", ev.kind, ev.summary);
        }
        if let Ok(shots) = service.list_vm_screenshots().await {
            println!("[LIVE_MVP:{label}_SHOTS] count={}", shots.len());
        }
    }
    assert_eq!(
        detail.summary.state,
        TaskState::Completed,
        "{label} did not reach Completed cleanly: terminal_summary={:?}",
        detail.summary.terminal_summary
    );
    Ok(detail)
}

async fn http_get_loopback(
    addr: std::net::SocketAddr,
    host_header: &str,
    path: &str,
    bearer_token: Option<&str>,
) -> Result<String, Box<dyn std::error::Error>> {
    let mut stream = tokio::net::TcpStream::connect(addr).await?;
    let auth_hdr = bearer_token
        .map(|tok| format!("Authorization: Bearer {tok}\r\n"))
        .unwrap_or_default();
    let req = format!(
        "GET {path} HTTP/1.1\r\nHost: {host_header}\r\n{auth_hdr}Connection: close\r\n\r\n",
    );
    stream.write_all(req.as_bytes()).await?;
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).await?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

#[tokio::test]
#[ignore = "requires local Gemma 4 E2B CUDA, provisioned QEMU guest with Brave, spice-vdagent, DNS, rustedtap0, and /usr/local/sbin/rusted-ai-egress-ctl"]
async fn live_mvp_gemma4_e2b_persistent_egress_and_browser_acceptance()
-> Result<(), Box<dyn std::error::Error>> {
    let base_config_path = std::env::var_os("RUSTED_AI_CONFIG")
        .map(PathBuf::from)
        .ok_or("RUSTED_AI_CONFIG must point to a valid Gemma 4 E2B CUDA + VM TOML file (e.g. state/vm-runtime/e2b-demo.toml)")?;
    let base_toml = std::fs::read_to_string(&base_config_path)?;
    let run_stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs();
    let test_root = std::env::temp_dir().join(format!("rusted-live-mvp-{run_stamp}"));
    let _ = std::fs::remove_dir_all(&test_root);
    std::fs::create_dir_all(&test_root)?;
    let db_path = test_root.join("rusted-ai.sqlite3");
    let art_dir = test_root.join("artifacts");
    let isolated_toml = format!(
        "{base_toml}\n\n[limits]\ndefault_tool_timeout_secs = 120\n\n[storage]\ndatabase_path = {:?}\nartifact_dir = {:?}\n",
        db_path.to_string_lossy(),
        art_dir.to_string_lossy()
    );
    let config_path = test_root.join("runtime.toml");
    std::fs::write(&config_path, isolated_toml)?;

    let runtime = ApplicationRuntime::start(Some(&config_path)).await?;
    let outcome = run_live_scenarios(&runtime).await;
    let shutdown_res = runtime.shutdown().await;
    let (learn_task_id, skill_id) = match outcome {
        Ok(ids) => {
            shutdown_res?;
            ids
        }
        Err(err) => {
            let _ = shutdown_res;
            let _ = std::fs::remove_dir_all(&test_root);
            return Err(err);
        }
    };

    // Scenario 5 — Restart persistence verification (SQLite + agent-memory + egress + Brave).
    let runtime2 = ApplicationRuntime::start(Some(&config_path)).await?;
    let restart_res = verify_restart_persistence(&runtime2, &learn_task_id, &skill_id).await;
    let shutdown2_res = runtime2.shutdown().await;
    let _ = std::fs::remove_dir_all(&test_root);
    restart_res?;
    shutdown2_res?;
    Ok(())
}

async fn verify_restart_persistence(
    runtime: &ApplicationRuntime,
    learn_task_id: &rusted_types::TaskId,
    skill_id: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let service = runtime.service();
    let guest_client = runtime.guest_client();

    let persisted_detail = service.get_task_detail(learn_task_id).await?;
    assert_eq!(persisted_detail.summary.state, TaskState::Completed);
    assert!(
        !persisted_detail.subtasks.is_empty(),
        "expected subtasks to survive restart"
    );
    assert!(
        !persisted_detail.audit_events.is_empty(),
        "expected audit events to survive restart"
    );

    let snap = service.get_learning_snapshot().await?;
    assert!(
        snap.reusable_skills.iter().any(|s| s.skill_id == skill_id),
        "expected promoted skill '{skill_id}' to survive restart"
    );
    assert!(
        !snap.temporary_lessons.is_empty(),
        "expected temporary lessons to survive restart"
    );
    let brave_ver = guest_client
        .probe_brave_version(Duration::from_secs(10))
        .await?;
    assert!(brave_ver.to_ascii_lowercase().contains("brave"));
    assert_guest_outbound_allowed(guest_client.as_ref(), "post_restart").await?;
    println!(
        "[LIVE_MVP:RESTART_PERSISTENCE] task_id={} subtasks={} skills={} lessons={} brave={brave_ver}",
        learn_task_id,
        persisted_detail.subtasks.len(),
        snap.reusable_skills.len(),
        snap.temporary_lessons.len()
    );
    Ok(())
}

async fn run_live_scenarios(
    runtime: &ApplicationRuntime,
) -> Result<(rusted_types::TaskId, String), Box<dyn std::error::Error>> {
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

    let service = runtime.service();
    let guest_client = runtime.guest_client();

    let brave_ver = guest_client
        .probe_brave_version(Duration::from_secs(10))
        .await?;
    println!("[LIVE_MVP:BRAVE_VERSION] {brave_ver}");
    assert!(
        brave_ver.to_ascii_lowercase().contains("brave"),
        "expected Brave Browser installed inside guest, got: {brave_ver}"
    );
    assert_guest_outbound_allowed(guest_client.as_ref(), "preflight").await?;

    // Scenario A — Learn Brave Browser visually and promote a Markdown skill.
    let learn_started = Instant::now();
    let learn_summary = service
        .submit_task(SubmitTaskRequest {
            objective: LEARN_BRAVE_PROMPT.to_string(),
            workspace_grant_id: None,
            workspace_mode: None,
        })
        .await?;
    let learn_detail =
        wait_for_task_completion(service.as_ref(), &learn_summary.task_id, "SCENARIO_A", 360)
            .await?;
    println!(
        "[LIVE_MVP:SCENARIO_A] task_id={} elapsed_ms={} subtasks={} gui_actions={} conv_msgs={}",
        learn_summary.task_id,
        learn_started.elapsed().as_millis(),
        learn_detail.subtasks.len(),
        learn_detail.gui_actions.len(),
        learn_detail.conversation.len()
    );
    for event in &learn_detail.audit_events {
        if !event.summary.starts_with("iteration=") {
            println!(
                "[LIVE_MVP:SCENARIO_A_AUDIT] {:?}: {}",
                event.kind, event.summary
            );
        }
    }
    assert!(
        !learn_detail.subtasks.is_empty(),
        "expected hierarchical subtasks persisted for Scenario A"
    );
    assert!(
        learn_detail
            .audit_events
            .iter()
            .any(|e| e.kind == TaskAuditEventKind::ToolExecuted
                && (e.summary.contains("guest_browser_open") || e.summary.contains("guest_gui_"))
                && e.summary.contains("Succeeded")),
        "expected Brave / GUI interaction executed cleanly in Scenario A"
    );

    let mut learning_snap = service.get_learning_snapshot().await?;
    for lesson in &learning_snap.temporary_lessons {
        println!(
            "[LIVE_MVP:LESSON] id={} title={:?} verified={} conf={:.2} refs={:?}",
            lesson.lesson_id,
            lesson.title,
            lesson.verified,
            lesson.confidence,
            lesson.screenshot_refs
        );
    }
    if learning_snap.reusable_skills.is_empty()
        && let Some(lesson) = learning_snap
            .temporary_lessons
            .iter()
            .find(|l| l.verified && !l.screenshot_refs.is_empty())
            .cloned()
    {
        let promoted = service.promote_learning_lesson(&lesson.lesson_id).await?;
        println!(
            "[LIVE_MVP:SCENARIO_A_PROMOTED] skill_id={} v{}",
            promoted.skill_id, promoted.version
        );
        learning_snap = service.get_learning_snapshot().await?;
    }
    println!(
        "[LIVE_MVP:LEARNING] temp_lessons={} reusable_skills={} brave={:?}",
        learning_snap.temporary_lessons.len(),
        learning_snap.reusable_skills.len(),
        learning_snap.overview.detected_browser_version
    );
    assert!(
        !learning_snap.reusable_skills.is_empty(),
        "expected Scenario A to promote at least one verified Brave skill into reusable_skills"
    );
    let promoted_skill_id = learning_snap.reusable_skills[0].skill_id.clone();

    // Scenario 2 — Reuse learned Brave knowledge on a genuinely different task (Cargo --workspace docs).
    let reuse_started = Instant::now();
    let reuse_summary = service
        .submit_task(SubmitTaskRequest {
            objective: "Use Brave to open https://doc.rust-lang.org/cargo/commands/cargo-test.html with guest_browser_open, inspect the resulting screenshot, and explain what --workspace does when running tests along with the official https:// URL.".to_string(),
            workspace_grant_id: None,
            workspace_mode: None,
        })
        .await?;
    let reuse_detail = wait_for_task_completion(
        service.as_ref(),
        &reuse_summary.task_id,
        "SCENARIO_2_REUSE",
        360,
    )
    .await?;
    assert!(
        reuse_detail
            .audit_events
            .iter()
            .any(|e| e.summary.contains("relevant Brave skills:")),
        "expected Scenario 2 to retrieve and record relevant Brave skills before planning"
    );
    let reuse_text = reuse_detail
        .summary
        .terminal_summary
        .as_deref()
        .unwrap_or("");
    let opened_cargo_docs = reuse_detail.gui_actions.iter().any(|g| {
        g.succeeded
            && g.target_summary
                .contains("doc.rust-lang.org/cargo/commands/cargo-test.html")
    });
    assert!(
        reuse_text.contains("https://") || opened_cargo_docs,
        "expected Scenario 2 grounded response or GUI audit to cite/open official https://doc.rust-lang.org/cargo/commands/cargo-test.html, got: {reuse_text:?}"
    );
    assert!(
        reuse_text.contains("workspace"),
        "expected Scenario 2 response to explain --workspace, got: {reuse_text:?}"
    );
    println!(
        "[LIVE_MVP:SCENARIO_2_REUSE] task_id={} elapsed_ms={} artifacts={} gui_actions={}",
        reuse_summary.task_id,
        reuse_started.elapsed().as_millis(),
        reuse_detail.artifacts.len(),
        reuse_detail.gui_actions.len()
    );

    // Scenario B — Visual Honeybee Image Search in Brave Browser.
    let search_started = Instant::now();
    let search_summary = service
        .submit_task(SubmitTaskRequest {
            objective: HONEYBEE_BRAVE_PROMPT.to_string(),
            workspace_grant_id: None,
            workspace_mode: None,
        })
        .await?;
    let search_detail =
        wait_for_task_completion(service.as_ref(), &search_summary.task_id, "SCENARIO_B", 360)
            .await?;
    assert_guest_outbound_allowed(guest_client.as_ref(), "post_scenario_b").await?;
    assert!(
        search_detail
            .audit_events
            .iter()
            .any(|e| e.kind == TaskAuditEventKind::ToolExecuted
                && e.summary.contains("guest_browser_search_images")
                && e.summary.contains("Succeeded")),
        "expected succeeded guest_browser_search_images tool execution"
    );
    let final_summary = search_detail
        .summary
        .terminal_summary
        .as_deref()
        .unwrap_or("");
    assert!(
        !final_summary.trim().is_empty() && final_summary.contains("https://"),
        "expected grounded final response containing real evidence URL, got: {final_summary:?}"
    );
    assert!(
        search_detail
            .conversation
            .iter()
            .any(|m| m.role == ConversationRole::Operator)
            && search_detail
                .conversation
                .iter()
                .any(|m| m.role == ConversationRole::Assistant),
        "expected conversational operator/assistant history persisted"
    );
    println!(
        "[LIVE_MVP:SCENARIO_B] task_id={} elapsed_ms={} artifacts={} gui_actions={} conv_msgs={}",
        search_summary.task_id,
        search_started.elapsed().as_millis(),
        search_detail.artifacts.len(),
        search_detail.gui_actions.len(),
        search_detail.conversation.len()
    );
    assert!(
        !search_detail.artifacts.is_empty(),
        "expected Scenario B screenshot artifacts persisted cleanly"
    );

    // Scenario C/D — Operator Pause / Steer / Resume / Cancel + Persistent Egress.
    let ctrl_summary = service
        .submit_task(SubmitTaskRequest {
            objective: HONEYBEE_BRAVE_PROMPT.to_string(),
            workspace_grant_id: None,
            workspace_mode: None,
        })
        .await?;
    let _ = service.pause_task(&ctrl_summary.task_id).await?;
    let _ = service
        .send_task_instruction(
            &ctrl_summary.task_id,
            TaskInstructionRequest {
                instruction: "Inspect Brave visually before reporting results.".to_string(),
                reconsider: true,
            },
        )
        .await?;
    let _ = service.resume_task(&ctrl_summary.task_id).await?;
    let _ = service.cancel_task(&ctrl_summary.task_id).await?;
    assert_guest_outbound_allowed(guest_client.as_ref(), "post_cancellation").await?;

    // Scenario E — Live Axum Control Room HTTP endpoint & HTML redesign check.
    let bind_cfg = LoopbackBindConfig::new("127.0.0.1:0".parse()?)?;
    let listener = bind_loopback_listener(&bind_cfg).await?;
    let local_addr = listener.local_addr()?;
    let app_state = runtime.control_room_app_state();
    let srv_handle = tokio::spawn(async move {
        let _ = serve_on_listener(listener, app_state).await;
    });
    let configured_host = runtime
        .api_handler()
        .bind_config()
        .socket_addr()
        .to_string();
    let home_http = http_get_loopback(local_addr, &configured_host, "/", None).await?;
    assert!(
        home_http.starts_with("HTTP/1.1 200"),
        "expected HTTP/1.1 200 for '/', got: {}",
        home_http.lines().next().unwrap_or("")
    );
    assert!(home_http.contains(r#"data-activity-tab="chat""#));
    assert!(home_http.contains(r#"data-telemetry="closed""#));
    assert!(home_http.contains(r#"id="activity-learning-pane""#));

    let learning_http = http_get_loopback(
        local_addr,
        &configured_host,
        "/api/v1/learning",
        Some(runtime.session_token_for_desktop()),
    )
    .await?;
    assert!(
        learning_http.starts_with("HTTP/1.1 200"),
        "expected HTTP/1.1 200 for '/api/v1/learning', got: {}",
        learning_http.lines().next().unwrap_or("")
    );
    assert!(learning_http.contains("reusable_skills"));
    srv_handle.abort();
    println!("[LIVE_MVP:CONTROL_ROOM_HTTP] addr={local_addr} status=200");

    // Verify 5-second automatic QMP screenshot scheduler is Live and serving PNGs.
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

    Ok((learn_summary.task_id, promoted_skill_id))
}

#[tokio::test]
#[ignore = "runs a 105-frame (~9m) live 5s QMP screenshot soak test against the isolated QEMU guest"]
async fn live_mvp_105_frame_screenshot_soak() -> Result<(), Box<dyn std::error::Error>> {
    let config_env = std::env::var("RUSTED_AI_CONFIG")
        .map_err(|_| "set RUSTED_AI_CONFIG=state/vm-runtime/e2b-demo.toml")?;
    let base_toml = std::fs::read_to_string(&config_env)?;
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let test_root = PathBuf::from(format!("/tmp/rusted-live-soak-{ts}"));
    let _ = std::fs::remove_dir_all(&test_root);
    std::fs::create_dir_all(&test_root)?;
    let isolated_toml = format!(
        "{base_toml}\n\n[storage]\ndatabase_path = {:?}\nartifact_dir = {:?}\n",
        test_root.join("rusted-soak.sqlite3").to_string_lossy(),
        test_root.join("artifacts").to_string_lossy()
    );
    let config_path = test_root.join("runtime.toml");
    std::fs::write(&config_path, isolated_toml)?;

    let runtime = ApplicationRuntime::start(Some(&config_path)).await?;
    let service = runtime.service();

    let mut seen_ids = std::collections::BTreeSet::new();
    let started = Instant::now();
    while seen_ids.len() < 105 && started.elapsed() < Duration::from_secs(660) {
        let frames = service.list_vm_screenshots().await?;
        for f in &frames {
            seen_ids.insert(f.screenshot_id.clone());
        }
        assert!(
            frames.len() <= 100,
            "100-frame ring exceeded: {}",
            frames.len()
        );
        if seen_ids.len() % 15 == 0 && !seen_ids.is_empty() {
            println!(
                "[LIVE_MVP:SOAK] unique_captures={} ring_len={} elapsed_s={}",
                seen_ids.len(),
                frames.len(),
                started.elapsed().as_secs()
            );
        }
        if seen_ids.len() >= 105 {
            break;
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }

    let final_frames = service.list_vm_screenshots().await?;
    assert!(
        seen_ids.len() >= 105,
        "expected >=105 unique scheduled QMP captures, got {}",
        seen_ids.len()
    );
    assert_eq!(
        final_frames.len(),
        100,
        "expected ring buffer to retain latest 100 frames and evict oldest"
    );
    assert!(
        !final_frames.iter().any(|f| f.screenshot_id == "shot-1"),
        "expected oldest frame shot-1 to be evicted after 105 captures"
    );

    service.clear_vm_screenshots().await?;
    assert!(service.list_vm_screenshots().await?.is_empty());
    let manual = service.capture_vm_screenshot().await?;
    assert!(manual.byte_len > 1_000);
    println!(
        "[LIVE_MVP:SOAK_DONE] unique_captures={} ring_after_clear=1 manual_bytes={}",
        seen_ids.len(),
        manual.byte_len
    );

    let shutdown_res = runtime.shutdown().await;
    let _ = std::fs::remove_dir_all(&test_root);
    shutdown_res?;
    Ok(())
}
