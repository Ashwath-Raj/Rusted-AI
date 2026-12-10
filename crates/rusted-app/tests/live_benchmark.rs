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
    let sampling = SamplingProfile {
        temperature: 0.0,
        max_tokens: 4,
        ..SamplingProfile::default()
    };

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

#[cfg(feature = "cuda")]
#[derive(Debug, Clone)]
struct GpuTelemetrySample {
    mem_used_mib: u64,
    mem_free_mib: u64,
    util_pct: u64,
    temp_c: u64,
    power_w: f64,
}

#[cfg(feature = "cuda")]
fn sample_gpu_telemetry() -> Option<GpuTelemetrySample> {
    let out = Command::new("nvidia-smi")
        .args([
            "--query-gpu=memory.used,memory.free,utilization.gpu,temperature.gpu,power.draw",
            "--format=csv,noheader,nounits",
        ])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let line = String::from_utf8_lossy(&out.stdout);
    let parts: Vec<&str> = line.trim().split(',').map(str::trim).collect();
    if parts.len() < 5 {
        return None;
    }
    Some(GpuTelemetrySample {
        mem_used_mib: parts[0].parse().ok()?,
        mem_free_mib: parts[1].parse().ok()?,
        util_pct: parts[2].parse().ok()?,
        temp_c: parts[3].parse().ok()?,
        power_w: parts[4].parse().ok()?,
    })
}

#[cfg(feature = "cuda")]
#[tokio::test]
#[ignore = "runs live CUDA Gemma 4 E2B-it GPU telemetry benchmark and writes CUDA JSON/Markdown reports"]
async fn run_cuda_inference_and_system_benchmark() -> Result<(), Box<dyn std::error::Error>> {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    let home = std::env::var("HOME")?;
    let model_path = PathBuf::from(&home).join("models/gemma4-e2b/gemma-4-E2B-it-Q4_K_M.gguf");
    let mmproj_path =
        PathBuf::from(&home).join("models/gemma4-e2b/mmproj-gemma-4-E2B-it-BF16.gguf");
    let tokenizer_dir = PathBuf::from(&home).join("models/gemma4-e2b/metadata");

    let gpu_layers = std::env::var("RUSTED_GPU_LAYERS")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .unwrap_or(20);
    let total_layers: usize = 35;
    let cpu_layers = total_layers.saturating_sub(gpu_layers);

    let baseline = sample_gpu_telemetry().ok_or("failed reading baseline nvidia-smi")?;

    let mut cfg = InferenceEngineConfig::with_defaults(
        model_path,
        mmproj_path,
        tokenizer_dir,
        InferenceBackendKind::Cuda,
    );
    cfg.context_length = 2048;
    cfg.max_num_seqs = 1;
    cfg.gpu_layers = Some(gpu_layers);

    let engine = MistralRsEngine::new(cfg)?;

    let env_profile = EnvironmentProfile {
        os_and_kernel: read_uname_sr(),
        cpu_model: read_cpu_model(),
        total_ram_mib: 14_336,
        gpu_name: Some("NVIDIA GeForce RTX 3050 6GB Laptop GPU".to_string()),
        gpu_vram_mib: Some(6144),
        nvidia_driver_version: Some("595.99.02".to_string()),
        cuda_toolkit_version: Some("13.1.115 (nvcc V13.1.115, sm_86)".to_string()),
        rust_toolchain: "rustc 1.100.0 (0ef1bc386 2026-11-09)".to_string(),
        mistralrs_revision: "465191d0b0a7e2432d327b0de06204ab3f94d3a2".to_string(),
        model_id: "google/gemma-4-E2B-it (Q4_K_M + BF16 mmproj)".to_string(),
        model_sha256: "71e6e8cb64a76da1a734fb8f6ba389d2784950d9902f5e87244fca0a15190c94"
            .to_string(),
        projector_sha256: "04125f8e2a1135824e48064c32157356704e6681a9f3af669af321a3c70c39d7"
            .to_string(),
        context_length: 2048,
        sampling_profile_id: format!(
            "deterministic-t0-max16-no-think-gpu{gpu_layers}-cpu{cpu_layers}"
        ),
        vm_profile_id: "vm-frozen-not-running".to_string(),
    };
    let mut suite_builder = BenchmarkSuite::new("gemma4-e2b-cuda-rtx3050", env_profile);

    // Start 500ms GPU telemetry sampler
    let stop_flag = Arc::new(AtomicBool::new(false));
    let stop_clone = Arc::clone(&stop_flag);
    let telemetry_handle = std::thread::spawn(move || {
        let mut samples = Vec::new();
        while !stop_clone.load(Ordering::Relaxed) {
            if let Some(s) = sample_gpu_telemetry() {
                samples.push(s);
            }
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
        samples
    });

    // 1. Cold CUDA model load
    let load_start = Instant::now();
    let status = engine.load().await?;
    assert_eq!(status.backend, InferenceBackendKind::Cuda);
    let load_ms = load_start.elapsed().as_secs_f64() * 1000.0;
    let load_secs = load_ms / 1000.0;
    suite_builder.record_sample(BenchmarkMetricKind::ModelColdLoadMs, load_ms);
    println!(
        "CUDA_BENCH cold_load_secs={load_secs:.3} reported_ms={:?} gpu_layers={gpu_layers} cpu_layers={cpu_layers}",
        status.load_time_ms
    );

    // 2. Deterministic warm-up request
    let warmup_sampling = SamplingProfile {
        temperature: 0.0,
        max_tokens: 8,
        ..SamplingProfile::default()
    };
    let warmup_req = InferenceRequest::new(
        None,
        vec![InferenceMessage::text(
            InferenceRole::User,
            "Reply with OK.",
        )],
        warmup_sampling,
    )
    .with_timeout_secs(120)
    .with_enable_thinking(false);
    let _ = engine.infer(warmup_req).await?;

    // 3. Five measured warm samples with 16-token decode budget
    let sampling = SamplingProfile {
        temperature: 0.0,
        max_tokens: 16,
        ..SamplingProfile::default()
    };

    let mut ttft_samples = Vec::new();
    let mut warm_samples = Vec::new();
    let mut tok_s_samples = Vec::new();
    let mut token_counts = Vec::new();

    for run_idx in 0..5 {
        let req = InferenceRequest::new(
            None,
            vec![InferenceMessage::text(
                InferenceRole::User,
                "Explain in two short sentences what a Rust memory-safe operating system harness does.",
            )],
            sampling.clone(),
        )
        .with_timeout_secs(240)
        .with_enable_thinking(false);

        let mut stream = engine.infer_stream(req).await?;
        let t0 = Instant::now();
        let mut first_tok_ms = None;
        let mut completion_tokens = 0_u64;
        while let Some(item) = stream.recv().await {
            let chunk = item?;
            if !chunk.delta.is_empty() && first_tok_ms.is_none() {
                first_tok_ms = Some(t0.elapsed().as_secs_f64() * 1000.0);
            }
            if chunk.is_final {
                completion_tokens = chunk.usage.map_or(1, |u| u.completion_tokens.max(1) as u64);
                break;
            }
        }
        let total_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let ttft_ms = first_tok_ms.unwrap_or(total_ms);
        let decode_ms = (total_ms - ttft_ms).max(1.0);
        let decode_tok_s =
            (completion_tokens.saturating_sub(1).max(1) as f64) / (decode_ms / 1000.0);

        suite_builder.record_sample(BenchmarkMetricKind::TimeToFirstVisibleTokenMs, ttft_ms);
        suite_builder.record_sample(BenchmarkMetricKind::WarmModelExecutionMs, total_ms);
        suite_builder.record_sample(
            BenchmarkMetricKind::TokenDecodeThroughputTokPerSec,
            decode_tok_s,
        );
        ttft_samples.push(ttft_ms);
        warm_samples.push(total_ms);
        tok_s_samples.push(decode_tok_s);
        token_counts.push(completion_tokens);

        println!(
            "CUDA_BENCH warm_run={} ttft_ms={ttft_ms:.2} total_ms={total_ms:.2} tokens={completion_tokens} decode_tok_s={decode_tok_s:.3}",
            run_idx + 1,
        );
    }

    stop_flag.store(true, Ordering::Relaxed);
    let gpu_samples = telemetry_handle.join().unwrap_or_default();
    let peak_rss_mib = read_proc_vm_hwm_mib();

    let peak_vram_mib = gpu_samples
        .iter()
        .map(|s| s.mem_used_mib)
        .max()
        .unwrap_or(baseline.mem_used_mib);
    let min_vram_free_mib = gpu_samples
        .iter()
        .map(|s| s.mem_free_mib)
        .min()
        .unwrap_or(baseline.mem_free_mib);
    let peak_gpu_util_pct = gpu_samples.iter().map(|s| s.util_pct).max().unwrap_or(0);
    let peak_temp_c = gpu_samples
        .iter()
        .map(|s| s.temp_c)
        .max()
        .unwrap_or(baseline.temp_c);
    let peak_power_w = gpu_samples
        .iter()
        .map(|s| s.power_w)
        .fold(baseline.power_w, f64::max);

    let suite = suite_builder.finalize();

    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .ok_or("missing workspace root")?
        .to_path_buf();
    let bench_dir = repo_root.join("state/artifacts/benchmarks");
    std::fs::create_dir_all(&bench_dir)?;

    let json_path = bench_dir.join("cuda-benchmark-report.json");
    let md_path = bench_dir.join("cuda-benchmark-report.md");

    let json_payload = serde_json::json!({
        "suite": suite,
        "cuda_config": {
            "backend": "Cuda",
            "attention_backend": "Standard (PagedAttention v1/v2; FlashInfer stubbed)",
            "context_length": 2048,
            "max_num_seqs": 1,
            "prefix_cache_disabled": true,
            "gpu_layers": gpu_layers,
            "cpu_layers": cpu_layers,
            "total_layers": total_layers
        },
        "raw_samples": {
            "cold_model_load_secs": load_secs,
            "first_token_latency_ms": ttft_samples,
            "warm_inference_latency_ms": warm_samples,
            "completion_tokens": token_counts,
            "decode_throughput_tok_per_sec": tok_s_samples,
            "peak_host_rss_mib": peak_rss_mib,
            "vram_before_load_used_mib": baseline.mem_used_mib,
            "vram_before_load_free_mib": baseline.mem_free_mib,
            "peak_gpu_vram_used_mib": peak_vram_mib,
            "min_gpu_vram_remaining_mib": min_vram_free_mib,
            "peak_gpu_utilization_pct": peak_gpu_util_pct,
            "peak_gpu_temp_c": peak_temp_c,
            "peak_gpu_power_w": peak_power_w,
            "telemetry_sample_count": gpu_samples.len()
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
        r#"# RUSTED AI — CUDA (RTX 3050 SM 8.6) Inference Benchmark Report

- **Backend:** CUDA (`InferenceBackendKind::Cuda`, Standard PagedAttention, `max_num_seqs=1`, `prefix_cache_n=None`)
- **Layer Placement:** `{gpu_layers}` GPU layers (`cuda[0]`), `{cpu_layers}` CPU layers (`{total_layers}` total)
- **OS / Kernel:** `{os}`
- **CPU:** `{cpu}`
- **GPU / Driver / CUDA Toolkit:** `NVIDIA GeForce RTX 3050 6GB Laptop GPU` (`sm_86`, `6144 MiB`), driver `595.99.02`, `nvcc 13.1.115`
- **Rust Toolchain:** `rustc 1.100.0 (0ef1bc386 2026-11-09)`
- **mistral.rs Revision:** `465191d0b0a7e2432d327b0de06204ab3f94d3a2` (with local `patches/mistralrs-paged-attn` Standard PagedAttention)
- **Model:** `gemma-4-E2B-it-Q4_K_M.gguf` (`sha256: 71e6e8cb64a76da1a734fb8f6ba389d2784950d9902f5e87244fca0a15190c94`)
- **Projector:** `mmproj-gemma-4-E2B-it-BF16.gguf` (`sha256: 04125f8e2a1135824e48064c32157356704e6681a9f3af669af321a3c70c39d7`)

## Measured Results (n=5 warm samples, max_tokens=16)

| Metric | Measurement |
|---|---|
| CUDA cold model load | `{load_secs:.3} s` |
| CUDA first-token latency (median / p95) | `{ttft_med:.2} ms` / `{ttft_p95:.2} ms` |
| CUDA warm inference latency (median / p95) | `{warm_med:.2} ms` / `{warm_p95:.2} ms` |
| CUDA decode throughput (median / p95) | `{tok_med:.3} tok/s` / `{tok_p95:.3} tok/s` |
| Peak process RSS (`VmHWM`) | `{peak_rss_mib} MiB` |
| GPU VRAM before load (used / free) | `{vram_before_used} MiB` / `{vram_before_free} MiB` |
| Peak GPU VRAM used / remaining | `{peak_vram_mib} MiB` / `{min_vram_free_mib} MiB` |
| Peak GPU utilization / temp / power | `{peak_gpu_util_pct}%` / `{peak_temp_c} °C` / `{peak_power_w:.2} W` |
| Context length | `2048 tokens` |
"#,
        os = suite.environment.os_and_kernel,
        cpu = suite.environment.cpu_model,
        ttft_med = ttft_stat.median,
        ttft_p95 = ttft_stat.p95,
        warm_med = warm_stat.median,
        warm_p95 = warm_stat.p95,
        tok_med = tok_stat.median,
        tok_p95 = tok_stat.p95,
        vram_before_used = baseline.mem_used_mib,
        vram_before_free = baseline.mem_free_mib,
    );
    std::fs::write(&md_path, md)?;
    println!("WROTE {} and {}", json_path.display(), md_path.display());

    Ok(())
}
