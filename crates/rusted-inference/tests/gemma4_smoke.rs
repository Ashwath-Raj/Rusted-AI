//! Hardware smoke tests for local Gemma 4 E2B-it Q4_K_M GGUF + BF16 vision projector.
//!
//! Required environment variables for `#[ignore]` live-model tests:
//! - `RUSTED_MODEL_PATH`: path to `gemma-4-E2B-it-Q4_K_M.gguf` (default relative: `models/gemma4-e2b/gemma-4-E2B-it-Q4_K_M.gguf`)
//! - `RUSTED_MMPROJ_PATH`: path to `mmproj-gemma-4-E2B-it-BF16.gguf` (default relative: `models/gemma4-e2b/mmproj-gemma-4-E2B-it-BF16.gguf`)
//! - `RUSTED_TOKENIZER_DIR`: path to local directory containing `config.json` and `tokenizer.json` (default relative: `models/gemma4-e2b/metadata`)
//!
//! Optional diagnostic override:
//! - `RUSTED_SMOKE_TIMEOUT_SECS`: per-request timeout in seconds (default: `60`)
//!
//! Example invocation (CPU):
//! `RUSTED_MODEL_PATH=/path/to/gemma4-e2b/gemma-4-E2B-it-Q4_K_M.gguf RUSTED_MMPROJ_PATH=/path/to/gemma4-e2b/mmproj-gemma-4-E2B-it-BF16.gguf RUSTED_TOKENIZER_DIR=/path/to/gemma4-e2b/metadata cargo test -p rusted-inference --test gemma4_smoke -- --ignored --nocapture`

use image::{DynamicImage, ImageFormat as ImgFmt, Rgba, RgbaImage};
use rusted_inference::{
    InferenceEngine, InferenceEngineConfig, InferenceError, MistralRsEngine,
    ToolCallStreamAccumulator,
};
use rusted_types::{
    DEFAULT_GEMMA4_GGUF_FILENAME, DEFAULT_GEMMA4_MMPROJ_FILENAME, DEFAULT_MAX_DECODED_IMAGE_BYTES,
    DEFAULT_MAX_IMAGE_DIMENSION, DEFAULT_STREAM_CHANNEL_CAPACITY, ImageFormat, ImageInput,
    InferenceBackendKind, InferenceMessage, InferenceRequest, InferenceRole, SamplingProfile,
    ToolChoiceMode, ToolDefinition,
};
use std::ffi::OsString;
use std::io::Cursor;
use std::path::PathBuf;
use std::time::Instant;

const ENV_MODEL_PATH: &str = "RUSTED_MODEL_PATH";
const ENV_MMPROJ_PATH: &str = "RUSTED_MMPROJ_PATH";
const ENV_TOKENIZER_DIR: &str = "RUSTED_TOKENIZER_DIR";
const ENV_SMOKE_TIMEOUT_SECS: &str = "RUSTED_SMOKE_TIMEOUT_SECS";

fn selected_backend() -> InferenceBackendKind {
    if cfg!(feature = "cuda") {
        InferenceBackendKind::Cuda
    } else {
        InferenceBackendKind::Cpu
    }
}

fn smoke_timeout_secs() -> Result<u64, String> {
    match std::env::var(ENV_SMOKE_TIMEOUT_SECS) {
        Ok(raw) => raw.trim().parse::<u64>().map_err(|err| {
            format!("invalid {ENV_SMOKE_TIMEOUT_SECS}='{raw}': expected positive integer seconds ({err})")
        }),
        Err(_) => Ok(60),
    }
}

fn hardware_config_from_env<F>(mut lookup: F) -> Result<InferenceEngineConfig, String>
where
    F: FnMut(&str) -> Option<OsString>,
{
    let model_os = lookup(ENV_MODEL_PATH).filter(|v| !v.is_empty());
    let mmproj_os = lookup(ENV_MMPROJ_PATH).filter(|v| !v.is_empty());
    let tokenizer_os = lookup(ENV_TOKENIZER_DIR).filter(|v| !v.is_empty());

    let mut missing = Vec::new();
    if model_os.is_none() {
        missing.push(format!(
            "{ENV_MODEL_PATH} (path to {DEFAULT_GEMMA4_GGUF_FILENAME})"
        ));
    }
    if mmproj_os.is_none() {
        missing.push(format!(
            "{ENV_MMPROJ_PATH} (path to {DEFAULT_GEMMA4_MMPROJ_FILENAME}, co-located with {ENV_MODEL_PATH})"
        ));
    }
    if tokenizer_os.is_none() {
        missing.push(format!(
            "{ENV_TOKENIZER_DIR} (directory containing offline config.json and tokenizer.json)"
        ));
    }

    if !missing.is_empty() {
        return Err(format!(
            "missing required Gemma 4 smoke-test environment configuration:\n  - {}\nSet all three variables before running `--ignored` hardware smoke tests.",
            missing.join("\n  - ")
        ));
    }

    let model_path = PathBuf::from(model_os.unwrap_or_default());
    let mmproj_path = PathBuf::from(mmproj_os.unwrap_or_default());
    let tokenizer_dir = PathBuf::from(tokenizer_os.unwrap_or_default());

    Ok(InferenceEngineConfig {
        model_path,
        mmproj_path,
        tokenizer_dir,
        backend: selected_backend(),
        context_length: 2048,
        max_image_bytes: 16 * 1024 * 1024,
        max_image_dimension: DEFAULT_MAX_IMAGE_DIMENSION,
        max_decoded_image_bytes: DEFAULT_MAX_DECODED_IMAGE_BYTES,
        stream_channel_capacity: DEFAULT_STREAM_CHANNEL_CAPACITY,
        default_timeout_secs: 180,
        default_sampling: SamplingProfile {
            max_tokens: 64,
            ..SamplingProfile::default()
        },
        max_num_seqs: 1,
        gpu_layers: std::env::var("RUSTED_GPU_LAYERS")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok()),
    })
}

fn hardware_config() -> Result<InferenceEngineConfig, String> {
    hardware_config_from_env(|key| std::env::var_os(key))
}

fn extract_diagnostic_stage(err: &InferenceError) -> &str {
    let text = match err {
        InferenceError::Timeout { message } | InferenceError::Cancelled { message } => {
            message.as_str()
        }
        _ => return "non_timeout_error",
    };
    if let Some(rest) = text.split("stage=").nth(1) {
        rest.split([' ', ']', ',']).next().unwrap_or("unknown")
    } else {
        "unspecified"
    }
}

fn make_synthetic_red_png_bytes() -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let img = RgbaImage::from_pixel(64, 64, Rgba([220, 20, 20, 255]));
    let dynamic = DynamicImage::ImageRgba8(img);
    let mut buf = Vec::new();
    dynamic.write_to(&mut Cursor::new(&mut buf), ImgFmt::Png)?;
    Ok(buf)
}

#[test]
fn smoke_config_reports_actionable_diagnostic_when_env_vars_missing() {
    let err = hardware_config_from_env(|_| None).err().unwrap_or_default();
    assert!(err.contains(ENV_MODEL_PATH));
    assert!(err.contains(ENV_MMPROJ_PATH));
    assert!(err.contains(ENV_TOKENIZER_DIR));
    assert!(err.contains("config.json"));
}

#[tokio::test]
#[ignore = "requires local Gemma 4 Q4_K_M GGUF, BF16 mmproj, and local config.json/tokenizer.json"]
async fn gemma4_smoke_load_and_offline_metadata() -> Result<(), Box<dyn std::error::Error>> {
    let config = hardware_config()?;
    let engine = MistralRsEngine::new(config)?;
    let first_start = Instant::now();
    let status = engine.load().await?;
    let first_wall_ms = first_start.elapsed().as_millis();

    // Verify single-flight idempotency on already-loaded real model.
    let second_start = Instant::now();
    let cached_status = engine.load().await?;
    let second_wall_ms = second_start.elapsed().as_millis();

    println!(
        "[SMOKE:LOAD] backend={:?} first_load_ms={} reported_load_ms={:?} idempotent_reload_ms={}",
        status.backend, first_wall_ms, status.load_time_ms, second_wall_ms
    );
    assert!(status.loaded);
    assert_eq!(status, cached_status);
    Ok(())
}

#[tokio::test]
#[ignore = "requires local Gemma 4 Q4_K_M GGUF, BF16 mmproj, and local config.json/tokenizer.json"]
async fn gemma4_smoke_text_generation() -> Result<(), Box<dyn std::error::Error>> {
    let config = hardware_config()?;
    let timeout_secs = smoke_timeout_secs()?;
    let backend = config.backend;
    let sampling = SamplingProfile {
        temperature: 0.0,
        max_tokens: 4,
        ..config.default_sampling.clone()
    };
    let engine = MistralRsEngine::new(config)?;

    println!("[SMOKE:TEXT] stage=model_load backend={backend:?} starting");
    let load_start = Instant::now();
    let status = engine.load().await?;
    println!(
        "[SMOKE:TEXT] stage=model_load_complete backend={:?} load_elapsed_ms={} reported_load_ms={:?}",
        status.backend,
        load_start.elapsed().as_millis(),
        status.load_time_ms
    );

    let text_req = InferenceRequest::new(
        None,
        vec![InferenceMessage::text(
            InferenceRole::User,
            "Reply exactly OK.",
        )],
        sampling,
    )
    .with_enable_thinking(false)
    .with_timeout_secs(timeout_secs);

    let request_start = Instant::now();
    let mut rx = match engine.infer_stream(text_req).await {
        Ok(receiver) => receiver,
        Err(err) => {
            let stage = extract_diagnostic_stage(&err);
            println!(
                "[SMOKE:TEXT:ERROR] backend={backend:?} failure_stage={stage} prep_elapsed_ms={} err={err}",
                request_start.elapsed().as_millis()
            );
            return Err(err.into());
        }
    };
    let request_prep_ms = request_start.elapsed().as_millis();
    println!(
        "[SMOKE:TEXT] stage=request_prepared_and_channel_ready backend={backend:?} enable_thinking=false request_prep_ms={request_prep_ms} timeout_secs={timeout_secs}"
    );

    let stream_wait_start = Instant::now();
    let mut first_chunk_ms: Option<u128> = None;
    let mut first_visible_content_ms: Option<u128> = None;
    let mut first_chunk_instant: Option<Instant> = None;
    let mut chunks_received: usize = 0;
    let mut accumulated = String::new();
    let mut final_usage = None;
    let mut final_reason = None;

    while let Some(item) = rx.recv().await {
        match item {
            Ok(chunk) => {
                chunks_received = chunks_received.saturating_add(1);
                if first_chunk_ms.is_none() {
                    first_chunk_ms = Some(request_start.elapsed().as_millis());
                    first_chunk_instant = Some(Instant::now());
                }
                if first_visible_content_ms.is_none() && !chunk.delta.is_empty() {
                    first_visible_content_ms = Some(request_start.elapsed().as_millis());
                }
                if !chunk.delta.is_empty() {
                    accumulated.push_str(&chunk.delta);
                }
                if chunk.usage.is_some() {
                    final_usage = chunk.usage;
                }
                if chunk.finish_reason.is_some() {
                    final_reason = chunk.finish_reason.clone();
                }
                println!(
                    "[SMOKE:TEXT:CHUNK] idx={chunks_received} elapsed_ms={} is_final={} finish_reason={:?} delta_bytes={}",
                    request_start.elapsed().as_millis(),
                    chunk.is_final,
                    chunk.finish_reason,
                    chunk.delta.len()
                );
            }
            Err(err) => {
                let stage = extract_diagnostic_stage(&err);
                println!(
                    "[SMOKE:TEXT:ERROR] backend={backend:?} failure_stage={stage} request_prep_ms={request_prep_ms} stream_wait_ms={} total_elapsed_ms={} first_chunk_ms={first_chunk_ms:?} first_visible_content_ms={first_visible_content_ms:?} chunks_received={chunks_received} partial_bytes={} err={err}",
                    stream_wait_start.elapsed().as_millis(),
                    request_start.elapsed().as_millis(),
                    accumulated.len()
                );
                return Err(err.into());
            }
        }
    }

    let total_generation_ms = request_start.elapsed().as_millis();
    let completion_tokens = final_usage
        .map(|u| u.completion_tokens)
        .unwrap_or(chunks_received);
    let decode_window_secs = first_chunk_instant
        .map(|t| t.elapsed().as_secs_f64())
        .unwrap_or(0.0);
    let decode_tok_per_sec = if decode_window_secs > 0.0 && completion_tokens > 1 {
        ((completion_tokens - 1) as f64) / decode_window_secs
    } else if total_generation_ms > 0 {
        (completion_tokens as f64) / (total_generation_ms as f64 / 1000.0)
    } else {
        0.0
    };

    println!(
        "[SMOKE:TEXT:SUMMARY] backend={backend:?} stage=completed request_prep_ms={request_prep_ms} first_chunk_ms={first_chunk_ms:?} first_visible_content_ms={first_visible_content_ms:?} total_generation_ms={total_generation_ms} completion_tokens={completion_tokens} usage={final_usage:?} decode_tok_per_sec={decode_tok_per_sec:.2} finish_reason={final_reason:?} content_bytes={} non_empty={}",
        accumulated.len(),
        !accumulated.trim().is_empty()
    );
    assert_eq!(accumulated.trim(), "OK");
    Ok(())
}

/// Validates vision projector input using a synthetic 64x64 solid red PNG.
/// Note: Synthetic image validation is distinct from actual Ubuntu desktop screenshot
/// testing (scheduled for M4 once QEMU guest display capture is wired).
#[tokio::test]
#[ignore = "requires local Gemma 4 Q4_K_M GGUF, BF16 mmproj, and local config.json/tokenizer.json"]
async fn gemma4_smoke_synthetic_image_input() -> Result<(), Box<dyn std::error::Error>> {
    let config = hardware_config()?;
    let timeout_secs = smoke_timeout_secs()?;
    let backend = config.backend;
    let sampling = SamplingProfile {
        temperature: 0.0,
        max_tokens: 32,
        ..config.default_sampling.clone()
    };
    let engine = MistralRsEngine::new(config)?;
    let load_start = Instant::now();
    engine.load().await?;
    let load_ms = load_start.elapsed().as_millis();

    let prep_start = Instant::now();
    let png_bytes = make_synthetic_red_png_bytes()?;
    let encoded_bytes = png_bytes.len();
    let img_input = ImageInput::new(ImageFormat::Png, png_bytes, 1024 * 1024)?;
    let prep_ms = prep_start.elapsed().as_millis();

    let vision_req = InferenceRequest::new(
        None,
        vec![InferenceMessage::with_images(
            InferenceRole::User,
            "What is the dominant color in this synthetic test image? Answer in one short sentence.",
            vec![img_input],
        )],
        sampling,
    )
    .with_enable_thinking(false)
    .with_timeout_secs(timeout_secs);

    let start = Instant::now();
    let vision_resp = match engine.infer(vision_req).await {
        Ok(resp) => resp,
        Err(err) => {
            let stage = extract_diagnostic_stage(&err);
            println!(
                "[SMOKE:VISION:ERROR] backend={backend:?} failure_stage={stage} elapsed_ms={} err={err}",
                start.elapsed().as_millis()
            );
            return Err(err.into());
        }
    };
    println!(
        "[SMOKE:VISION:SYNTHETIC] backend={backend:?} image_dims=64x64 encoded_bytes={encoded_bytes} prep_ms={prep_ms} load_ms={load_ms} latency_ms={} usage={:?} content_bytes={}",
        vision_resp.latency_ms,
        vision_resp.usage,
        vision_resp.content.len()
    );
    assert!(
        vision_resp.content.to_ascii_lowercase().contains("red"),
        "expected vision response to identify red (content_bytes={})",
        vision_resp.content.len()
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires local Gemma 4 Q4_K_M GGUF, BF16 mmproj, and local config.json/tokenizer.json"]
async fn gemma4_smoke_structured_tool_output() -> Result<(), Box<dyn std::error::Error>> {
    let config = hardware_config()?;
    let timeout_secs = smoke_timeout_secs()?;
    let backend = config.backend;
    let sampling = SamplingProfile {
        temperature: 0.0,
        max_tokens: 64,
        ..config.default_sampling.clone()
    };
    let engine = MistralRsEngine::new(config)?;
    let load_start = Instant::now();
    engine.load().await?;
    let load_ms = load_start.elapsed().as_millis();

    let weather_tool = ToolDefinition::new(
        "lookup_weather",
        "Returns current weather conditions for a city.",
        serde_json::json!({
            "type": "object",
            "properties": {
                "city": { "type": "string" }
            },
            "required": ["city"]
        }),
    );

    let tool_req = InferenceRequest::new(
        None,
        vec![InferenceMessage::text(
            InferenceRole::User,
            "Call lookup_weather with city set to \"Tokyo\".",
        )],
        sampling,
    )
    .with_tools(vec![weather_tool])
    .with_tool_choice(ToolChoiceMode::Named("lookup_weather".to_string()))
    .with_enable_thinking(false)
    .with_timeout_secs(timeout_secs);

    let start = Instant::now();
    let mut rx = engine.infer_stream(tool_req).await?;

    let mut acc = ToolCallStreamAccumulator::new();
    let mut chunks_received: usize = 0;
    let mut tool_delta_count: usize = 0;
    let mut final_proposals = Vec::new();
    let mut final_usage = None;
    let mut final_reason = None;

    while let Some(item) = rx.recv().await {
        let chunk = item?;
        chunks_received = chunks_received.saturating_add(1);
        for tc_delta in &chunk.tool_call_deltas {
            tool_delta_count = tool_delta_count.saturating_add(1);
            acc.push_delta(tc_delta)?;
        }
        if chunk.usage.is_some() {
            final_usage = chunk.usage;
        }
        if chunk.finish_reason.is_some() {
            final_reason = chunk.finish_reason.clone();
        }
        if !chunk.tool_proposals.is_empty() {
            final_proposals = chunk.tool_proposals;
        }
        println!(
            "[SMOKE:TOOL:CHUNK] idx={chunks_received} elapsed_ms={} is_final={} tool_deltas={} text_bytes={} finish_reason={:?}",
            start.elapsed().as_millis(),
            chunk.is_final,
            chunk.tool_call_deltas.len(),
            chunk.delta.len(),
            chunk.finish_reason
        );
    }

    assert!(
        acc.has_calls(),
        "expected native tool_call_deltas from stream (chunks_received={chunks_received})"
    );
    let (raw_calls, validated_from_acc) = acc.finalize_and_validate(&["lookup_weather"])?;

    println!(
        "[SMOKE:TOOL:SUMMARY] backend={backend:?} load_ms={load_ms} total_ms={} chunks={chunks_received} tool_deltas={tool_delta_count} raw_calls={} validated={} adapter_proposals={} finish_reason={final_reason:?} usage={final_usage:?}",
        start.elapsed().as_millis(),
        raw_calls.len(),
        validated_from_acc.len(),
        final_proposals.len()
    );

    assert_eq!(validated_from_acc, final_proposals);
    let proposal = validated_from_acc
        .first()
        .ok_or("expected at least one validated native tool proposal")?;
    assert_eq!(proposal.tool_name, "lookup_weather");
    assert_eq!(
        proposal.arguments.get("city").and_then(|v| v.as_str()),
        Some("Tokyo")
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires local Gemma 4 Q4_K_M GGUF, BF16 mmproj, and local config.json/tokenizer.json"]
async fn gemma4_smoke_native_browser_tool_call() -> Result<(), Box<dyn std::error::Error>> {
    let config = hardware_config()?;
    let timeout_secs = smoke_timeout_secs()?;
    let backend = config.backend;
    let sampling = SamplingProfile {
        temperature: 0.0,
        max_tokens: 128,
        ..config.default_sampling.clone()
    };
    let engine = MistralRsEngine::new(config)?;
    let load_start = Instant::now();
    engine.load().await?;
    let load_ms = load_start.elapsed().as_millis();

    let browser_search_tool = ToolDefinition::new(
        "guest_browser_search_images",
        "Opens the isolated guest browser to search for images using a validated query and provider (requires internet approval).",
        serde_json::json!({
            "type": "object",
            "properties": {
                "query": { "type": "string", "description": "Image search query" },
                "provider": { "type": "string", "enum": ["duck_duck_go", "google"], "description": "Image search provider" }
            },
            "required": ["query"]
        }),
    );

    let req = InferenceRequest::new(
        None,
        vec![
            InferenceMessage::text(
                InferenceRole::System,
                "You are RUSTED AI, an autonomous desktop operator. When the user asks to find or search for images, use the guest_browser_search_images tool instead of answering from memory.",
            ),
            InferenceMessage::text(
                InferenceRole::User,
                "Find images of honeybees on violet flowers with red in the background.",
            ),
        ],
        sampling,
    )
    .with_tools(vec![browser_search_tool])
    .with_tool_choice(ToolChoiceMode::Auto)
    .with_enable_thinking(false)
    .with_timeout_secs(timeout_secs);

    let resp = engine.infer(req).await?;
    println!(
        "[M1:TOOL:RAW] backend={backend:?} load_ms={load_ms} latency_ms={} finish_reason={:?} usage={:?} raw_tool_calls={:?} parsed_proposals={:?} content_bytes={}",
        resp.latency_ms,
        resp.finish_reason,
        resp.usage,
        resp.raw_tool_calls,
        resp.tool_proposals,
        resp.content.len()
    );

    assert_eq!(resp.finish_reason, rusted_types::FinishReason::ToolCalls);
    assert!(
        !resp.raw_tool_calls.is_empty(),
        "expected at least one native raw tool call from mistral.rs"
    );
    let raw_call = &resp.raw_tool_calls[0];
    assert!(
        raw_call
            .id
            .as_deref()
            .is_some_and(|id| !id.trim().is_empty()),
        "expected non-empty native tool call id, got {:?}",
        raw_call.id
    );
    assert_eq!(raw_call.tool_name, "guest_browser_search_images");

    let proposal = resp
        .tool_proposals
        .first()
        .ok_or("expected validated ToolProposal converted from native call")?;
    assert_eq!(proposal.tool_name, "guest_browser_search_images");
    let query = proposal
        .arguments
        .get("query")
        .and_then(|v| v.as_str())
        .ok_or("expected string 'query' argument in ToolProposal")?;
    assert!(
        !query.trim().is_empty(),
        "expected non-empty 'query' argument"
    );
    if let Some(provider) = proposal.arguments.get("provider").and_then(|v| v.as_str()) {
        assert!(
            matches!(provider, "duck_duck_go" | "duckduckgo" | "google"),
            "unexpected provider '{provider}'"
        );
    }

    Ok(())
}

#[tokio::test]
async fn gemma4_smoke_failure_handling_missing_assets() -> Result<(), Box<dyn std::error::Error>> {
    let missing_cfg = InferenceEngineConfig::with_defaults(
        PathBuf::from("/nonexistent/gemma4/model.gguf"),
        PathBuf::from("/nonexistent/gemma4/mmproj.gguf"),
        PathBuf::from("/nonexistent/gemma4-metadata"),
        InferenceBackendKind::Cpu,
    );
    let engine = MistralRsEngine::new(missing_cfg)?;
    let err = engine.load().await;
    assert!(matches!(err, Err(InferenceError::AssetNotFound { .. })));
    Ok(())
}
