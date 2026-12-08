//! Local intelligence runtime for RUSTED AI (`M1`).
//!
//! **Owns:** Embedded `mistral.rs` adapter, Gemma 4 Q4_K_M GGUF and BF16 vision projector loading,
//! multimodal message construction, streaming, and untrusted tool-proposal parsing.
//! **Must not own:** Tool authorization or direct tool execution.

pub mod adapter;
pub mod engine;
pub mod error;
pub mod parser;

pub use adapter::MistralRsEngine;
pub use engine::{InferenceEngine, InferenceEngineConfig, InferenceFuture, MockInferenceEngine};
pub use error::InferenceError;
pub use parser::{parse_native_tool_call, parse_tool_proposal};
use rusted_types::ScaffoldDescriptor;

/// Subsystem descriptor for `rusted-inference`.
pub const SCAFFOLD: ScaffoldDescriptor = ScaffoldDescriptor {
    crate_name: "rusted-inference",
    target_milestone: "M1",
    responsibility: "Embedded mistral.rs adapter for Gemma 4 text and vision inference",
};

/// Returns the subsystem descriptor for `rusted-inference`.
#[must_use]
pub const fn scaffold_info() -> ScaffoldDescriptor {
    SCAFFOLD
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::execute_with_deadline_and_cancel;
    use rusted_types::{
        ImageFormat, ImageInput, InferenceBackendKind, InferenceMessage, InferenceRequest,
        InferenceRole, SamplingProfile, TaskId,
    };
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::sync::watch;
    use tokio::time::Instant;

    fn test_config(backend: InferenceBackendKind) -> InferenceEngineConfig {
        InferenceEngineConfig {
            model_path: PathBuf::from("models/test.gguf"),
            mmproj_path: PathBuf::from("models/mmproj.gguf"),
            tokenizer_dir: PathBuf::from("models"),
            backend,
            context_length: 8192,
            max_image_bytes: 1024 * 1024,
            default_timeout_secs: 60,
            default_sampling: SamplingProfile::default(),
        }
    }

    fn text_request(prompt: &str) -> InferenceRequest {
        InferenceRequest::new(
            None,
            vec![InferenceMessage::text(InferenceRole::User, prompt)],
            SamplingProfile::default(),
        )
    }

    #[tokio::test]
    async fn normal_infer_completes_without_cancellation_request()
    -> Result<(), Box<dyn std::error::Error>> {
        let engine: Arc<dyn InferenceEngine> = Arc::new(
            MockInferenceEngine::new(test_config(InferenceBackendKind::Cpu), "observed")
                .with_simulated_delay(Duration::from_millis(20)),
        );
        engine.load().await?;

        let resp = engine.infer(text_request("hello")).await?;
        assert_eq!(resp.content, "observed");

        // Verify the shared helper used by MistralRsEngine::infer() behaves identically
        // when the watch sender is dropped without sending `true`.
        let (tx, mut rx) = watch::channel(false);
        drop(tx);
        let shared_res = execute_with_deadline_and_cancel(
            async {
                tokio::time::sleep(Duration::from_millis(20)).await;
                Ok::<_, InferenceError>("ok")
            },
            Instant::now() + Duration::from_secs(5),
            5,
            &mut rx,
        )
        .await?;
        assert_eq!(shared_res, "ok");
        Ok(())
    }

    #[tokio::test]
    async fn already_cancelled_infer_returns_cancelled() -> Result<(), Box<dyn std::error::Error>> {
        let engine: Arc<dyn InferenceEngine> = Arc::new(MockInferenceEngine::new(
            test_config(InferenceBackendKind::Cpu),
            "observed",
        ));
        engine.load().await?;

        let (_tx, rx) = watch::channel(true);
        let res = engine.infer_cancellable(text_request("hello"), rx).await;
        assert!(matches!(res, Err(InferenceError::Cancelled { .. })));

        let stream_res = engine
            .infer_stream_cancellable(text_request("stream"), watch::channel(true).1)
            .await;
        assert!(matches!(stream_res, Err(InferenceError::Cancelled { .. })));
        Ok(())
    }

    #[tokio::test]
    async fn cancellation_during_inference_interrupts_operation()
    -> Result<(), Box<dyn std::error::Error>> {
        let engine: Arc<dyn InferenceEngine> = Arc::new(
            MockInferenceEngine::new(test_config(InferenceBackendKind::Cpu), "observed")
                .with_simulated_delay(Duration::from_secs(5)),
        );
        engine.load().await?;

        let (tx, rx) = watch::channel(false);
        let handle =
            tokio::spawn(async move { engine.infer_cancellable(text_request("slow"), rx).await });

        tokio::time::sleep(Duration::from_millis(20)).await;
        tx.send(true)?;

        let res = handle.await?;
        assert!(matches!(res, Err(InferenceError::Cancelled { .. })));
        Ok(())
    }

    #[tokio::test]
    async fn sending_false_does_not_cancel_inference() -> Result<(), Box<dyn std::error::Error>> {
        let engine: Arc<dyn InferenceEngine> = Arc::new(
            MockInferenceEngine::new(test_config(InferenceBackendKind::Cpu), "observed")
                .with_simulated_delay(Duration::from_millis(40)),
        );
        engine.load().await?;

        let (tx, rx) = watch::channel(false);
        let handle = tokio::spawn(async move {
            engine
                .infer_cancellable(text_request("keep going"), rx)
                .await
        });

        tokio::time::sleep(Duration::from_millis(10)).await;
        tx.send(false)?;

        let res = handle.await??;
        assert_eq!(res.content, "observed");
        Ok(())
    }

    #[tokio::test]
    async fn channel_closure_without_true_does_not_cancel_inference()
    -> Result<(), Box<dyn std::error::Error>> {
        let engine: Arc<dyn InferenceEngine> = Arc::new(
            MockInferenceEngine::new(test_config(InferenceBackendKind::Cpu), "observed")
                .with_simulated_delay(Duration::from_millis(30)),
        );
        engine.load().await?;

        let (tx, rx) = watch::channel(false);
        drop(tx);

        let res = engine.infer_cancellable(text_request("closed"), rx).await?;
        assert_eq!(res.content, "observed");
        Ok(())
    }

    #[tokio::test]
    async fn stream_enforces_absolute_deadline_and_cancellation()
    -> Result<(), Box<dyn std::error::Error>> {
        // Timeout test: 2s simulated delay exceeds 1s request deadline.
        let slow_engine: Arc<dyn InferenceEngine> = Arc::new(
            MockInferenceEngine::new(test_config(InferenceBackendKind::Cpu), "observed")
                .with_simulated_delay(Duration::from_secs(2)),
        );
        slow_engine.load().await?;

        let mut rx_timeout = slow_engine
            .infer_stream(text_request("timeout").with_timeout_secs(1))
            .await?;
        let item = rx_timeout
            .recv()
            .await
            .ok_or("expected timeout error from stream")?;
        assert!(matches!(item, Err(InferenceError::Timeout { .. })));

        // Mid-stream cancellation test.
        let (tx_cancel, rx_cancel) = watch::channel(false);
        let mut rx_stream = slow_engine
            .infer_stream_cancellable(text_request("cancel"), rx_cancel)
            .await?;
        tokio::time::sleep(Duration::from_millis(20)).await;
        tx_cancel.send(true)?;
        let cancelled = rx_stream
            .recv()
            .await
            .ok_or("expected cancellation error from stream")?;
        assert!(matches!(cancelled, Err(InferenceError::Cancelled { .. })));
        Ok(())
    }

    #[tokio::test]
    async fn mock_engine_supports_vision_and_streaming() -> Result<(), Box<dyn std::error::Error>> {
        let engine = MockInferenceEngine::new(test_config(InferenceBackendKind::Cpu), "observed");
        assert!(!engine.status().loaded);
        assert!(matches!(
            engine.infer(text_request("ping")).await,
            Err(InferenceError::ModelNotLoaded)
        ));

        let status = engine.load().await?;
        assert!(status.loaded);

        let img = ImageInput::new(ImageFormat::Png, vec![0x89, 0x50, 0x4E, 0x47], 1024)?;
        let vision_resp = engine
            .infer(InferenceRequest::new(
                Some(TaskId::new("t-2")?),
                vec![InferenceMessage::with_images(
                    InferenceRole::User,
                    "what is on screen?",
                    vec![img],
                )],
                SamplingProfile::default(),
            ))
            .await?;
        assert!(vision_resp.content.contains("[vision_ok]"));

        let mut rx = engine.infer_stream(text_request("stream")).await?;
        let chunk = rx.recv().await.ok_or("expected stream chunk")??;
        assert!(chunk.is_final);
        assert_eq!(chunk.delta, "observed");
        Ok(())
    }

    #[tokio::test]
    async fn mistral_engine_rejects_missing_assets_and_separate_directories()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut separate_dirs = test_config(InferenceBackendKind::Cpu);
        separate_dirs.mmproj_path = PathBuf::from("other_dir/mmproj.gguf");
        assert!(matches!(
            MistralRsEngine::new(separate_dirs),
            Err(InferenceError::InvalidConfig { .. })
        ));

        let mut empty_tok = test_config(InferenceBackendKind::Cpu);
        empty_tok.tokenizer_dir = PathBuf::new();
        assert!(matches!(
            MistralRsEngine::new(empty_tok),
            Err(InferenceError::InvalidConfig { .. })
        ));

        let engine = MistralRsEngine::new(test_config(InferenceBackendKind::Cpu))?;
        let res = engine.load().await;
        assert!(matches!(res, Err(InferenceError::AssetNotFound { .. })));
        Ok(())
    }
}
