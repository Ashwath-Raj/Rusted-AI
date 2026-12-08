//! Hardware smoke test for local Gemma 4 Q4_K_M GGUF + BF16 vision projector.
//!
//! Run with:
//! `cargo test -p rusted-inference --features cuda --release --test gemma4_smoke -- --ignored --nocapture`

use image::{DynamicImage, ImageFormat as ImgFmt, Rgba, RgbaImage};
use rusted_inference::{
    InferenceEngine, InferenceEngineConfig, MistralRsEngine, parse_tool_proposal,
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

fn make_red_png_bytes() -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let img = RgbaImage::from_pixel(64, 64, Rgba([220, 20, 20, 255]));
    let dynamic = DynamicImage::ImageRgba8(img);
    let mut buf = Vec::new();
    dynamic.write_to(&mut Cursor::new(&mut buf), ImgFmt::Png)?;
    Ok(buf)
}

#[tokio::test]
#[ignore = "requires local Gemma 4 Q4_K_M GGUF and BF16 mmproj files"]
async fn gemma4_local_text_vision_and_tool_smoke() -> Result<(), Box<dyn std::error::Error>> {
    let model_path = env_path(
        "RUSTED_MODEL_PATH",
        "/home/ashwathraj/models/gemma4/Gemma4-12B-QAT-Uncensored-HauhauCS-Balanced-Q4_K_M.gguf",
    );
    let mmproj_path = env_path(
        "RUSTED_MMPROJ_PATH",
        "/home/ashwathraj/models/gemma4/mmproj-Gemma4-12B-QAT-Uncensored-HauhauCS-Balanced-BF16.gguf",
    );
    let tokenizer_dir = std::env::var_os("RUSTED_TOKENIZER_DIR").map(PathBuf::from);
    let backend = if cfg!(feature = "cuda") {
        InferenceBackendKind::Cuda
    } else {
        InferenceBackendKind::Cpu
    };

    let sampling = SamplingProfile {
        max_tokens: 64,
        ..SamplingProfile::default()
    };
    let config = InferenceEngineConfig {
        model_path,
        mmproj_path,
        tokenizer_dir,
        backend,
        context_length: 2048,
        max_image_bytes: 16 * 1024 * 1024,
        default_sampling: sampling.clone(),
    };

    let engine = MistralRsEngine::new(config)?;
    let status = engine.load().await?;
    println!(
        "[SMOKE] Loaded backend={:?} load_time_ms={:?}",
        status.backend, status.load_time_ms
    );
    assert!(status.loaded);

    // 1. Streaming text prompt (measure TTFT & decode rate)
    let text_req = InferenceRequest::new(
        None,
        vec![InferenceMessage::text(
            InferenceRole::User,
            "Reply with a short greeting and confirm you are running locally.",
        )],
        sampling.clone(),
    );
    let stream_start = Instant::now();
    let mut rx = engine.infer_stream(text_req).await?;
    let mut ttft_ms: Option<u128> = None;
    let mut streamed_text = String::new();
    let mut chunk_count = 0usize;
    while let Some(item) = rx.recv().await {
        let chunk = item?;
        if !chunk.delta.is_empty() {
            if ttft_ms.is_none() {
                ttft_ms = Some(stream_start.elapsed().as_millis());
            }
            chunk_count += 1;
            streamed_text.push_str(&chunk.delta);
        }
        if chunk.is_final {
            break;
        }
    }
    let total_stream_ms = stream_start.elapsed().as_millis().max(1);
    let approx_tok_per_s = (chunk_count as f64) / (total_stream_ms as f64 / 1000.0);
    println!(
        "[SMOKE] Text stream: ttft_ms={:?} total_ms={} chunks={} approx_tok_s={:.2} text={:?}",
        ttft_ms, total_stream_ms, chunk_count, approx_tok_per_s, streamed_text
    );
    assert!(!streamed_text.trim().is_empty());

    // 2. Vision prompt (64x64 solid red PNG)
    let png_bytes = make_red_png_bytes()?;
    let img_input = ImageInput::new(ImageFormat::Png, png_bytes, 1024 * 1024)?;
    let vision_req = InferenceRequest::new(
        None,
        vec![InferenceMessage::with_images(
            InferenceRole::User,
            "What is the dominant color in this image? Answer in one short sentence.",
            vec![img_input],
        )],
        sampling.clone(),
    );
    let vision_resp = engine.infer(vision_req).await?;
    println!(
        "[SMOKE] Vision: latency_ms={} usage={:?} content={:?}",
        vision_resp.latency_ms, vision_resp.usage, vision_resp.content
    );
    assert!(!vision_resp.content.trim().is_empty());

    // 3. Structured tool-proposal prompt
    let tool_req = InferenceRequest::new(
        None,
        vec![InferenceMessage::text(
            InferenceRole::User,
            r#"Return ONLY valid JSON matching {"schema_version":1,"tool_name":"guest_screenshot","arguments":{"display":0}} with no extra text."#,
        )],
        SamplingProfile {
            temperature: 0.0,
            max_tokens: 64,
            ..sampling
        },
    );
    let tool_resp = engine.infer(tool_req).await?;
    println!("[SMOKE] Tool raw: {:?}", tool_resp.content);
    let parsed = parse_tool_proposal(&tool_resp.content, &["guest_screenshot", "guest_shell"])?;
    assert_eq!(parsed.tool_name, "guest_screenshot");
    println!("[SMOKE] Tool parsed: {:?}", parsed);

    Ok(())
}
