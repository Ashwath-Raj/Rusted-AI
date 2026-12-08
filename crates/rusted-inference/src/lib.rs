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
pub use parser::parse_tool_proposal;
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
    use rusted_types::{
        ImageFormat, ImageInput, InferenceBackendKind, InferenceMessage, InferenceRequest,
        InferenceRole, SamplingProfile, TaskId,
    };
    use std::path::PathBuf;

    fn test_config(backend: InferenceBackendKind) -> InferenceEngineConfig {
        InferenceEngineConfig {
            model_path: PathBuf::from("models/test.gguf"),
            mmproj_path: PathBuf::from("models/mmproj.gguf"),
            tokenizer_dir: None,
            backend,
            context_length: 8192,
            max_image_bytes: 1024 * 1024,
            default_sampling: SamplingProfile::default(),
        }
    }

    #[tokio::test]
    async fn mock_engine_supports_text_vision_and_streaming()
    -> Result<(), Box<dyn std::error::Error>> {
        let engine = MockInferenceEngine::new(test_config(InferenceBackendKind::Cpu), "observed");
        assert!(!engine.status().loaded);

        let req_before_load = InferenceRequest::new(
            None,
            vec![InferenceMessage::text(InferenceRole::User, "ping")],
            SamplingProfile::default(),
        );
        assert!(matches!(
            engine.infer(req_before_load).await,
            Err(InferenceError::ModelNotLoaded)
        ));

        let status = engine.load().await?;
        assert!(status.loaded);

        let text_resp = engine
            .infer(InferenceRequest::new(
                Some(TaskId::new("t-1")?),
                vec![InferenceMessage::text(InferenceRole::User, "hello")],
                SamplingProfile::default(),
            ))
            .await?;
        assert_eq!(text_resp.content, "observed");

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

        let mut rx = engine
            .infer_stream(InferenceRequest::new(
                None,
                vec![InferenceMessage::text(InferenceRole::User, "stream")],
                SamplingProfile::default(),
            ))
            .await?;
        let chunk = rx.recv().await.ok_or("expected stream chunk")??;
        assert!(chunk.is_final);
        assert_eq!(chunk.delta, "observed");
        Ok(())
    }

    #[tokio::test]
    async fn mistral_engine_rejects_missing_local_assets() -> Result<(), Box<dyn std::error::Error>>
    {
        let engine = MistralRsEngine::new(test_config(InferenceBackendKind::Cpu))?;
        let res = engine.load().await;
        assert!(matches!(res, Err(InferenceError::AssetNotFound { .. })));
        Ok(())
    }
}
