//! Live QEMU/KVM + SSH + XFCE + QMP screenshot verification test (Phase 3 & 4).
//!
//! Run explicitly when the Ubuntu Desktop guest overlay and `rustedtap0` are provisioned:
//! `cargo test -p rusted-app --test live_vm_verification --locked -j1 -- --ignored --nocapture`

use rusted_api::ControlRoomService;
use rusted_app::ApplicationRuntime;
use rusted_vm::{GuestExecRequest, GuiAction, MouseButton};
use std::path::PathBuf;
use std::time::{Duration, Instant};

#[tokio::test]
#[ignore = "requires provisioned Ubuntu Desktop QCOW2 overlay, rustedtap0, and SSH keys"]
async fn live_vm_supervisor_shell_gui_and_screenshot_e2e() -> Result<(), Box<dyn std::error::Error>>
{
    let temp_dir = std::env::temp_dir().join("rusted_live_vm_verify");
    let _ = std::fs::remove_dir_all(&temp_dir);
    std::fs::create_dir_all(&temp_dir)?;

    let cwd = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .ok_or("missing workspace root")?
        .to_path_buf();
    let cfg_path = temp_dir.join("runtime.toml");
    let db_path = temp_dir.join("rusted.sqlite");
    let artifact_dir = temp_dir.join("artifacts");
    let qmp_socket = PathBuf::from("/run/user/1000/rusted-ai-prod.qmp");
    let _ = std::fs::remove_file(&qmp_socket);

    let toml_cfg = format!(
        r#"schema_version = 1

[vm]
vm_id = "rusted-guest-prod"
qemu_binary = "qemu-system-x86_64"
guest_image_path = "{base}"
overlay_image_path = "{overlay}"
runtime_dir = "{runtime_dir}"
qmp_socket_path = "{qmp}"
snapshot_mode = false
network_egress_enabled = false
memory_mb = 3072
vcpus = 2
startup_timeout_secs = 180
shutdown_timeout_secs = 20

[storage]
database_path = "{db}"
artifact_dir = "{artifacts}"
"#,
        base = cwd.join("vm/ubuntu-desktop-guest.qcow2").display(),
        overlay = cwd.join("state/vm-runtime/guest-overlay.qcow2").display(),
        runtime_dir = cwd.join("state/vm-runtime").display(),
        qmp = qmp_socket.display(),
        db = db_path.display(),
        artifacts = artifact_dir.display(),
    );
    std::fs::write(&cfg_path, toml_cfg)?;

    let boot_start = Instant::now();
    let runtime = ApplicationRuntime::start(Some(&cfg_path)).await?;
    let boot_secs = boot_start.elapsed().as_secs_f64();
    println!("METRIC vm_boot_to_ready_secs={boot_secs:.3}");

    let health = runtime.service().health().await?;
    assert!(health.vm_ready, "expected vm_ready = true");

    let client = runtime.guest_client();

    // Phase 4A: Shell
    let shell_start = Instant::now();
    let uname_res = client
        .exec_guest_command(
            &GuestExecRequest {
                program: "uname".to_string(),
                args: vec!["-a".to_string()],
                working_dir: None,
                max_output_bytes: 4096,
            },
            Duration::from_secs(10),
        )
        .await?;
    let shell_rtt_ms = shell_start.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(uname_res.exit_code, 0);
    assert!(uname_res.stdout.contains("Linux"));
    println!(
        "PASS shell_uname exit={} rtt_ms={shell_rtt_ms:.2} stdout={:?}",
        uname_res.exit_code,
        uname_res.stdout.trim()
    );

    let id_res = client
        .exec_guest_command(
            &GuestExecRequest {
                program: "id".to_string(),
                args: vec![],
                working_dir: Some(".".to_string()),
                max_output_bytes: 1024,
            },
            Duration::from_secs(10),
        )
        .await?;
    assert_eq!(id_res.exit_code, 0);
    assert!(id_res.stdout.contains("rusted"));
    println!("PASS shell_id stdout={:?}", id_res.stdout.trim());

    let pwd_res = client
        .exec_guest_command(
            &GuestExecRequest {
                program: "pwd".to_string(),
                args: vec![],
                working_dir: Some(".".to_string()),
                max_output_bytes: 1024,
            },
            Duration::from_secs(10),
        )
        .await?;
    assert_eq!(pwd_res.exit_code, 0);
    assert!(pwd_res.stdout.trim().ends_with("/home/rusted/workspace"));
    println!("PASS shell_pwd stdout={:?}", pwd_res.stdout.trim());

    let timeout_res = client
        .exec_guest_command(
            &GuestExecRequest {
                program: "sleep".to_string(),
                args: vec!["5".to_string()],
                working_dir: None,
                max_output_bytes: 1024,
            },
            Duration::from_secs(1),
        )
        .await;
    assert!(timeout_res.is_err(), "expected 1s timeout on sleep 5");
    println!("PASS shell_timeout err={:?}", timeout_res.err());

    // Wait briefly for LightDM/XFCE X11 session to settle after boot.
    let mut x11_ready = false;
    for _ in 0..20 {
        let chk = client
            .exec_guest_command(
                &GuestExecRequest {
                    program: "pgrep".to_string(),
                    args: vec![
                        "-u".to_string(),
                        "rusted".to_string(),
                        "xfce4-session".to_string(),
                    ],
                    working_dir: None,
                    max_output_bytes: 512,
                },
                Duration::from_secs(5),
            )
            .await;
        if let Ok(r) = chk
            && r.exit_code == 0
        {
            x11_ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    assert!(x11_ready, "XFCE session did not become active in guest");

    // Phase 4B + 4C: GUI input + QMP Screenshot
    let cycle_start = Instant::now();
    client
        .send_gui_action(&GuiAction::Move { x: 200, y: 200 }, Duration::from_secs(10))
        .await?;
    client
        .send_gui_action(
            &GuiAction::Click {
                button: MouseButton::Left,
                x: 200,
                y: 200,
            },
            Duration::from_secs(10),
        )
        .await?;
    client
        .send_gui_action(
            &GuiAction::KeyPress {
                key: "Return".to_string(),
            },
            Duration::from_secs(10),
        )
        .await?;
    client
        .send_gui_action(
            &GuiAction::TypeText {
                text: "rusted-ai-ok".to_string(),
            },
            Duration::from_secs(10),
        )
        .await?;

    let shot_start = Instant::now();
    let shot = client
        .capture_screenshot(8 * 1024 * 1024, Duration::from_secs(10))
        .await?;
    let shot_ms = shot_start.elapsed().as_secs_f64() * 1000.0;
    let cycle_ms = cycle_start.elapsed().as_secs_f64() * 1000.0;

    assert!(shot.bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
    let decoded = image::load_from_memory_with_format(&shot.bytes, image::ImageFormat::Png)?;
    assert!(decoded.width() > 0 && decoded.height() > 0);
    println!(
        "PASS gui_and_screenshot width={} height={} png_bytes={} shot_ms={shot_ms:.2} cycle_ms={cycle_ms:.2}",
        decoded.width(),
        decoded.height(),
        shot.bytes.len()
    );

    runtime.shutdown().await?;
    let _ = std::fs::remove_dir_all(&temp_dir);
    Ok(())
}
