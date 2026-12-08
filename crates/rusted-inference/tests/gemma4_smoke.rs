//! Hardware smoke tests for local Gemma 4 Q4_K_M GGUF + BF16 vision projector.
//!
//! Run ignored hardware tests individually or together when local weights and
//! `RUSTED_TOKENIZER_DIR` (`config.json` + `tokenizer.json`) are provisioned:
//! `cargo test -p rusted-inference --features cuda --release --test gemma4_smoke -- --ignored --nocapture`

use image::{DynamicImage, ImageFormat as ImgFmt, Rgba, RgbaImage};
use rusted_inference::{
    InferenceEngine, InferenceEngineConfig, InferenceError, MistralRsEngine,
    parse_native_tool_call, parse_tool_proposal,
};
use rusted_types::{
    ImageFormat, ImageInput, InferenceBackendKind, InferenceMessage, InferenceRequest,
    InferenceRole, SamplingProfile,
};
use std::io::Cursor;
use std::path::PathBuf;
use std::time::Instant;

fn env_path(var: &str, default: &str) -> PathBuf {
    std::env::var_os(var).map_or_else(|| PathBuf::from(default), PathBuf::from)
}

fn hardware_config(require_tokenizer_dir: bool) -> InferenceEngineConfig {
    let model_path = env_path(
        "RUSTED_MODEL_PATH",
        "/home/ashwathraj/models/gemma4/Gemma4-12B-QAT-Uncensored-HauhauCS-Balanced-Q4_K_M.gguf",
    );
    let mmproj_path = env_path(
        "RUSTED_MMPROJ_PATH",
        "/home/ashwathraj/models/gemma4/mmproj-Gemma4-12B-QAT-Uncensored-HauhauCS-Balanced-BF16.gguf",
    );
    let tokenizer_dir = env_path("RUSTED_TOKENIZER_DIR", "/home/ashwathraj/models/gemma4");
    let _ = require_tokenizer_dir;

    let backend = if cfg!(feature = "cuda") {
        InferenceBackendKind::Cuda
    } else {
        InferenceBackendKind::Cpu
    };

    InferenceEngineConfig {
        model_path,
        mmproj_path,
        tokenizer_dir,
        backend,
        context_length: 2048,
        max_image_bytes: 16 * 1024 * 1024,
        default_timeout_secs: 180,
        default_sampling: SamplingProfile {
            max_tokens: 64,
            ..SamplingProfile::default()
        },
    }
}

fn make_synthetic_red_png_bytes() -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let img = RgbaImage::from_pixel(64, 64, Rgba([220, 20, 20, 255]));
    let dynamic = DynamicImage::ImageRgba8(img);
    let mut buf = Vec::new();
    dynamic.write_to(&mut Cursor::new(&mut buf), ImgFmt::Png)?;
    Ok(buf)
}

#[tokio::test]
#[ignore = "requires local Gemma 4 Q4_K_M GGUF, BF16 mmproj, and local config.json/tokenizer.json"]
async fn gemma4_smoke_load_and_offline_metadata() -> Result<(), Box<dyn std::error::Error>> {
    let config = hardware_config(true);
    let engine = MistralRsEngine::new(config)?;
    let status = engine.load().await?;
    println!(
        "[SMOKE:LOAD] backend={:?} load_time_ms={:?}",
        status.backend, status.load_time_ms
    );
    assert!(status.loaded);
    Ok(())
}

#[tokio::test]
#[ignore = "requires local Gemma 4 Q4_K_M GGUF, BF16 mmproj, and local config.json/tokenizer.json"]
async fn gemma4_smoke_text_generation() -> Result<(), Box<dyn std::error::Error>> {
    let config = hardware_config(true);
    let sampling = SamplingProfile {
        temperature: 0.0,
        max_tokens: 1,
        ..config.default_sampling.clone()
    };
    let engine = MistralRsEngine::new(config)?;

    let before_load_epoch_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    println!("[SMOKE:TEXT] loading model at unix_ms={before_load_epoch_ms}");
    let load_start = Instant::now();
    let status = engine.load().await?;
    let after_load_epoch_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    println!(
        "[SMOKE:TEXT] loaded model at unix_ms={after_load_epoch_ms} elapsed_ms={} backend={:?} reported_load_ms={:?}",
        load_start.elapsed().as_millis(),
        status.backend,
        status.load_time_ms
    );

    let text_req = InferenceRequest::new(
        None,
        vec![InferenceMessage::text(
            InferenceRole::User,
            "Reply with exactly: OK",
        )],
        sampling,
    )
    .with_timeout_secs(60);

    let before_infer_epoch_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    println!("[SMOKE:TEXT] starting non-streaming infer at unix_ms={before_infer_epoch_ms}");
    let infer_start = Instant::now();

    let response = match engine.infer(text_req).await {
        Ok(resp) => resp,
        Err(err) => {
            println!(
                "[SMOKE:TEXT:ERROR] infer failed elapsed_ms={} err={}",
                infer_start.elapsed().as_millis(),
                err
            );
            return Err(err.into());
        }
    };

    let after_infer_epoch_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    println!(
        "[SMOKE:TEXT] finished non-streaming infer at unix_ms={after_infer_epoch_ms} elapsed_ms={} finish_reason={:?} usage={:?} content={:?}",
        infer_start.elapsed().as_millis(),
        response.finish_reason,
        response.usage,
        response.content
    );
    assert!(!response.content.trim().is_empty());
    Ok(())
}

/// Validates vision projector input using a synthetic 64x64 solid red PNG.
/// Note: Synthetic image validation is distinct from actual Ubuntu desktop screenshot
/// testing (scheduled for M4 once QEMU guest display capture is wired).
#[tokio::test]
#[ignore = "requires local Gemma 4 Q4_K_M GGUF, BF16 mmproj, and local config.json/tokenizer.json"]
async fn gemma4_smoke_synthetic_image_input() -> Result<(), Box<dyn std::error::Error>> {
    let config = hardware_config(true);
    let sampling = config.default_sampling.clone();
    let engine = MistralRsEngine::new(config)?;
    engine.load().await?;

    let png_bytes = make_synthetic_red_png_bytes()?;
    let img_input = ImageInput::new(ImageFormat::Png, png_bytes, 1024 * 1024)?;
    let vision_req = InferenceRequest::new(
        None,
        vec![InferenceMessage::with_images(
            InferenceRole::User,
            "What is the dominant color in this synthetic test image? Answer in one short sentence.",
            vec![img_input],
        )],
        sampling,
    );
    let vision_resp = engine.infer(vision_req).await?;
    println!(
        "[SMOKE:VISION:SYNTHETIC] latency_ms={} usage={:?} content={:?}",
        vision_resp.latency_ms, vision_resp.usage, vision_resp.content
    );
    assert!(!vision_resp.content.trim().is_empty());
    Ok(())
}

#[tokio::test]
#[ignore = "requires local Gemma 4 Q4_K_M GGUF, BF16 mmproj, and local config.json/tokenizer.json"]
async fn gemma4_smoke_structured_tool_output() -> Result<(), Box<dyn std::error::Error>> {
    let config = hardware_config(true);
    let sampling = SamplingProfile {
        temperature: 0.0,
        max_tokens: 64,
        ..config.default_sampling.clone()
    };
    let engine = MistralRsEngine::new(config)?;
    engine.load().await?;

    let tool_req = InferenceRequest::new(
        None,
        vec![InferenceMessage::text(
            InferenceRole::User,
            r#"Return ONLY valid JSON matching {"schema_version":1,"tool_name":"guest_screenshot","arguments":{"display":0}} with no extra text."#,
        )],
        sampling,
    );
    let tool_resp = engine.infer(tool_req).await?;
    println!(
        "[SMOKE:TOOL] raw_content={:?} raw_tool_calls={:?}",
        tool_resp.content, tool_resp.raw_tool_calls
    );

    let parsed = if let Some(native) = tool_resp.raw_tool_calls.first() {
        parse_native_tool_call(native, &["guest_screenshot", "guest_shell"])?
    } else {
        parse_tool_proposal(&tool_resp.content, &["guest_screenshot", "guest_shell"])?
    };
    assert_eq!(parsed.tool_name, "guest_screenshot");
    Ok(())
}

#[tokio::test]
#[ignore = "verifies offline failure handling when local config.json/tokenizer.json or assets are missing"]
async fn gemma4_smoke_failure_handling_missing_assets() -> Result<(), Box<dyn std::error::Error>> {
    let mut missing_tok = hardware_config(false);
    missing_tok.tokenizer_dir = PathBuf::from("/nonexistent/gemma4-tokenizer");
    let engine = MistralRsEngine::new(missing_tok)?;
    let err = engine.load().await;
    assert!(matches!(err, Err(InferenceError::AssetNotFound { .. })));
    Ok(())
}
