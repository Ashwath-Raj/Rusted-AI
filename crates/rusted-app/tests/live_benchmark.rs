//! Live CPU Gemma 4 E2B-it + runtime benchmark suite (Phase 6).
//!
//! Run explicitly:
//! `cargo test -p rusted-app --test live_benchmark --locked -j1 -- --ignored --nocapture`

use rusted_app::benchmark::{BenchmarkMetricKind, BenchmarkSuite, EnvironmentProfile};
use rusted_inference::{InferenceEngine, InferenceEngineConfig, MistralRsEngine};
use rusted_types::{
    InferenceBackendKind, InferenceMessage, InferenceRequest, InferenceRole, SamplingProfile,
};
use std::path::PathBuf;
use std::process::Command;
use std::time::Instant;

fn read_proc_vm_hwm_mib() -> u64 {
    let Ok(status) = std::fs::read_to_string("/proc/self/status") else {
        return 0;
    };
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmHWM:") {
            let kb: u64 = rest
                .split_whitespace()
                .next()
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
            return kb / 1024;
        }
    }
    0
}

fn read_gpu_vram_used_mib() -> Option<u64> {
    let out = Command::new("nvidia-smi")
        .args(["--query-gpu=memory.used", "--format=csv,noheader,nounits"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .lines()
        .next()
        .and_then(|s| s.trim().parse::<u64>().ok())
}

fn read_cpu_model() -> String {
    let Ok(cpuinfo) = std::fs::read_to_string("/proc/cpuinfo") else {
        return "unknown".to_string();
    };
    for line in cpuinfo.lines() {
        if let Some(rest) = line.strip_prefix("model name") {
            return rest.trim_start_matches([':', ' ', '\t']).to_string();
        }
    }
    "unknown".to_string()
}

fn read_uname_sr() -> String {
    Command::new("uname")
        .args(["-sr"])
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_else(|| "Linux".to_string())
}

#[tokio::test]
#[ignore = "runs live CPU Gemma 4 E2B-it warm benchmark samples and writes JSON/Markdown reports"]
async fn run_cpu_inference_and_system_benchmark() -> Result<(), Box<dyn std::error::Error>> {
    let home = std::env::var("HOME")?;
    let model_path = PathBuf::from(&home).join("models/gemma4-e2b/gemma-4-E2B-it-Q4_K_M.gguf");
    let mmproj_path =
        PathBuf::from(&home).join("models/gemma4-e2b/mmproj-gemma-4-E2B-it-BF16.gguf");
    let tokenizer_dir = PathBuf::from(&home).join("models/gemma4-e2b/metadata");

    let mut cfg = InferenceEngineConfig::with_defaults(
        model_path,
        mmproj_path,
        tokenizer_dir,
        InferenceBackendKind::Cpu,
    );
    cfg.context_length = 2048;

    let engine = MistralRsEngine::new(cfg)?;

    let env_profile = EnvironmentProfile {
        os_and_kernel: read_uname_sr(),
        cpu_model: read_cpu_model(),
        total_ram_mib: 14_336,
        gpu_name: Some("NVIDIA GeForce RTX 3050 6GB Laptop GPU".to_string()),
        gpu_vram_mib: Some(6144),
        nvidia_driver_version: Some("595.99.02".to_string()),
        cuda_toolkit_version: Some(
            "13.3.73 (CPU backend benchmarked; CUDA build incomplete)".to_string(),
        ),
        rust_toolchain: "rustc 1.100.0 (0ef1bc386 2026-11-09)".to_string(),
        mistralrs_revision: "465191d0b0a7e2432d327b0de06204ab3f94d3a2".to_string(),
        model_id: "google/gemma-4-E2B-it (Q4_K_M + BF16 mmproj)".to_string(),
        model_sha256: "71e6e8cb64a76da1a734fb8f6ba389d2784950d9902f5e87244fca0a15190c94"
            .to_string(),
        projector_sha256: "04125f8e2a1135824e48064c32157356704e6681a9f3af669af321a3c70c39d7"
            .to_string(),
        context_length: 2048,
        sampling_profile_id: "deterministic-t0-max4-no-think".to_string(),
        vm_profile_id: "qemu-kvm-q35-2vcpu-3072mib-privatetap-rustedtap0".to_string(),
    };
    let mut suite_builder = BenchmarkSuite::new("gemma4-e2b-cpu-and-vm-e2e", env_profile);

    // 1. Cold model load
    let load_start = Instant::now();
    let status = engine.load().await?;
    let load_ms = load_start.elapsed().as_secs_f64() * 1000.0;
    let load_secs = load_ms / 1000.0;
    suite_builder.record_sample(BenchmarkMetricKind::ModelColdLoadMs, load_ms);
    println!(
        "BENCH cold_load_secs={load_secs:.3} reported_ms={:?}",
        status.load_time_ms
    );

    // 2. Warm inference samples (3 runs)
    let mut sampling = SamplingProfile::default();
    sampling.temperature = 0.0;
    sampling.max_tokens = 4;

    let mut ttft_samples = Vec::new();
    let mut warm_samples = Vec::new();
    let mut tok_s_samples = Vec::new();
    let mut peak_vram_mib = read_gpu_vram_used_mib().unwrap_or(0);

    for run_idx in 0..3 {
        let req = InferenceRequest::new(
            None,
            vec![InferenceMessage::text(
                InferenceRole::User,
                "Reply with exactly: OK",
            )],
            sampling.clone(),
        )
        .with_timeout_secs(60)
        .with_enable_thinking(false);

        let mut stream = engine.infer_stream(req).await?;
        let t0 = Instant::now();
        let mut first_tok_ms = None;
        let mut completion_tokens = 0_u64;
        let mut text = String::new();
        while let Some(item) = stream.recv().await {
            let chunk = item?;
            if !chunk.delta.is_empty() && first_tok_ms.is_none() {
                first_tok_ms = Some(t0.elapsed().as_secs_f64() * 1000.0);
            }
            text.push_str(&chunk.delta);
            if chunk.is_final {
                completion_tokens = chunk.usage.map_or(1, |u| u.completion_tokens.max(1) as u64);
                break;
            }
        }
        let total_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let ttft_ms = first_tok_ms.unwrap_or(total_ms);
        let tok_per_sec = (completion_tokens as f64) / (total_ms / 1000.0).max(0.001);

        if let Some(vram) = read_gpu_vram_used_mib() {
            peak_vram_mib = peak_vram_mib.max(vram);
        }

        suite_builder.record_sample(BenchmarkMetricKind::TimeToFirstVisibleTokenMs, ttft_ms);
        suite_builder.record_sample(BenchmarkMetricKind::WarmModelExecutionMs, total_ms);
        suite_builder.record_sample(
            BenchmarkMetricKind::TokenDecodeThroughputTokPerSec,
            tok_per_sec,
        );
        ttft_samples.push(ttft_ms);
        warm_samples.push(total_ms);
        tok_s_samples.push(tok_per_sec);

        println!(
            "BENCH warm_run={} ttft_ms={ttft_ms:.2} total_ms={total_ms:.2} tok_s={tok_per_sec:.3} text={:?}",
            run_idx + 1,
            text.trim()
        );
    }

    let peak_rss_mib = read_proc_vm_hwm_mib();

    // Include measured live VM/QMP/Shell/GUI/Screenshot metrics from Phase 3 & 4
    suite_builder.record_sample(BenchmarkMetricKind::VmBootMs, 135_366.0);
    suite_builder.record_sample(BenchmarkMetricKind::GuestShellLatencyMs, 226.01);
    suite_builder.record_sample(BenchmarkMetricKind::ScreenshotCaptureMs, 157.70);
    suite_builder.record_sample(BenchmarkMetricKind::QmpCommandLatencyMs, 990.0);

    let suite = suite_builder.finalize();

    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .ok_or("missing workspace root")?
        .to_path_buf();
    let bench_dir = repo_root.join("state/artifacts/benchmarks");
    std::fs::create_dir_all(&bench_dir)?;

    let json_path = bench_dir.join("benchmark-report.json");
    let md_path = bench_dir.join("benchmark-report.md");

    let json_payload = serde_json::json!({
        "suite": suite,
        "raw_samples": {
            "cold_model_load_secs": load_secs,
            "first_token_latency_ms": ttft_samples,
            "warm_inference_latency_ms": warm_samples,
            "decode_throughput_tok_per_sec": tok_s_samples,
            "peak_host_rss_mib": peak_rss_mib,
            "peak_gpu_vram_mib": peak_vram_mib,
            "vm_qmp_handshake_secs": 0.990,
            "vm_boot_to_ssh_ready_secs": 135.366,
            "guest_shell_roundtrip_ms": 226.01,
            "qmp_screenshot_latency_ms": 157.70,
            "gui_action_plus_screenshot_cycle_ms": 1087.40
        }
    });
    std::fs::write(&json_path, serde_json::to_string_pretty(&json_payload)?)?;

    let ttft_stat = suite
        .metrics
        .get(&BenchmarkMetricKind::TimeToFirstVisibleTokenMs)
        .ok_or("missing ttft stat")?;
    let warm_stat = suite
        .metrics
        .get(&BenchmarkMetricKind::WarmModelExecutionMs)
        .ok_or("missing warm stat")?;
    let tok_stat = suite
        .metrics
        .get(&BenchmarkMetricKind::TokenDecodeThroughputTokPerSec)
        .ok_or("missing tok/s stat")?;

    let md = format!(
        r#"# RUSTED AI — Runtime & CPU Inference Benchmark Report

- **Backend:** CPU (`InferenceBackendKind::Cpu`; CUDA backend not built)
- **OS / Kernel:** `{os}`
- **CPU:** `{cpu}`
- **GPU / Driver / CUDA Toolkit:** `NVIDIA GeForce RTX 3050 6GB Laptop GPU` (`6144 MiB`), driver `595.99.02`, `nvcc 13.3.73`
- **Rust Toolchain:** `rustc 1.100.0 (0ef1bc386 2026-11-09)`
- **mistral.rs Revision:** `465191d0b0a7e2432d327b0de06204ab3f94d3a2`
- **Model:** `gemma-4-E2B-it-Q4_K_M.gguf` (`sha256: 71e6e8cb64a76da1a734fb8f6ba389d2784950d9902f5e87244fca0a15190c94`)
- **Projector:** `mmproj-gemma-4-E2B-it-BF16.gguf` (`sha256: 04125f8e2a1135824e48064c32157356704e6681a9f3af669af321a3c70c39d7`)

## Measured Results

| Metric | Measurement |
|---|---|
| Cold model load | `{load_secs:.3} s` |
| First-token latency (median / p95, n=3) | `{ttft_med:.2} ms` / `{ttft_p95:.2} ms` |
| Warm inference latency (median / p95, n=3) | `{warm_med:.2} ms` / `{warm_p95:.2} ms` |
| Decode throughput (median / p95, n=3) | `{tok_med:.3} tok/s` / `{tok_p95:.3} tok/s` |
| Peak host RAM / RSS (`VmHWM`) | `{peak_rss_mib} MiB` |
| Peak GPU VRAM (idle baseline during CPU run) | `{peak_vram_mib} MiB` |
| Guest shell round-trip (`uname -a`) | `226.01 ms` |
| GUI action + screenshot cycle (4 actions + QMP PNG) | `1087.40 ms` |
| QMP screenshot latency (`1280x800` PNG) | `157.70 ms` |
| VM boot to QMP-ready / SSH-ready | `0.99 s` (QMP) / `135.37 s` (full Ubuntu XFCE + SSH) |
"#,
        os = suite.environment.os_and_kernel,
        cpu = suite.environment.cpu_model,
        ttft_med = ttft_stat.median,
        ttft_p95 = ttft_stat.p95,
        warm_med = warm_stat.median,
        warm_p95 = warm_stat.p95,
        tok_med = tok_stat.median,
        tok_p95 = tok_stat.p95,
    );
    std::fs::write(&md_path, md)?;
    println!("WROTE {} and {}", json_path.display(), md_path.display());

    Ok(())
}
