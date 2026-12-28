//! Local intelligence runtime for RUSTED AI (`M1`).
//!
//! **Owns:** Embedded `mistral.rs` adapter, Gemma 4 Q4_K_M GGUF and BF16 vision projector loading,
//! multimodal message construction, streaming, and untrusted tool-proposal parsing.
//! **Must not own:** Tool authorization or direct tool execution.

pub mod adapter;
pub mod broker;
pub mod engine;
pub mod error;
pub mod parser;
#[cfg(feature = "speech")]
pub mod speech;

pub use adapter::MistralRsEngine;
pub use engine::{
    InferenceEngine, InferenceEngineConfig, InferenceFuture, InferenceStage, MockInferenceEngine,
    MockStreamStep,
};
pub use error::InferenceError;
pub use parser::{
    MAX_TOOL_CALL_ARGUMENTS_BYTES, MAX_TOOL_CALLS_PER_RESPONSE, ToolCallStreamAccumulator,
    parse_native_tool_call, parse_native_tool_calls, parse_tool_proposal,
};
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
        DEFAULT_MAX_DECODED_IMAGE_BYTES, DEFAULT_MAX_IMAGE_DIMENSION,
        DEFAULT_STREAM_CHANNEL_CAPACITY, FinishReason, ImageFormat, ImageInput,
        InferenceBackendKind, InferenceMessage, InferenceRequest, InferenceRole,
        MAX_INFERENCE_TIMEOUT_SECS, RawToolCallProposal, SamplingProfile, TaskId, ToolCallDelta,
        ToolChoiceMode, ToolDefinition,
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
            tokenizer_dir: PathBuf::from("models/metadata"),
            backend,
            context_length: 8192,
            max_image_bytes: 1024 * 1024,
            max_image_dimension: DEFAULT_MAX_IMAGE_DIMENSION,
            max_decoded_image_bytes: DEFAULT_MAX_DECODED_IMAGE_BYTES,
            stream_channel_capacity: DEFAULT_STREAM_CHANNEL_CAPACITY,
            default_timeout_secs: 60,
            default_sampling: SamplingProfile::default(),
            max_num_seqs: 1,
            gpu_layers: None,
        }
    }

    fn text_request(prompt: &str) -> InferenceRequest {
        InferenceRequest::new(
            None,
            vec![InferenceMessage::text(InferenceRole::User, prompt)],
            SamplingProfile::default(),
        )
    }

    fn guest_screenshot_tool() -> ToolDefinition {
        ToolDefinition::new(
            "guest_screenshot",
            "Captures the Ubuntu guest desktop display.",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "display": { "type": "integer", "minimum": 0 }
                },
                "required": ["display"]
            }),
        )
    }

    fn guest_shell_tool() -> ToolDefinition {
        ToolDefinition::new(
            "guest_shell",
            "Runs a bounded command inside the isolated guest VM.",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "argv": { "type": "array", "items": { "type": "string" } }
                },
                "required": ["argv"]
            }),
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
    async fn cancellation_during_prep_and_execution_interrupts_operation()
    -> Result<(), Box<dyn std::error::Error>> {
        // 1. Cancellation during request preparation.
        let prep_engine: Arc<dyn InferenceEngine> = Arc::new(
            MockInferenceEngine::new(test_config(InferenceBackendKind::Cpu), "observed")
                .with_simulated_prep_delay(Duration::from_secs(5)),
        );
        prep_engine.load().await?;
        let (tx_prep, rx_prep) = watch::channel(false);
        let prep_handle = tokio::spawn(async move {
            prep_engine
                .infer_cancellable(text_request("slow-prep"), rx_prep)
                .await
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        tx_prep.send(true)?;
        let prep_res = prep_handle.await?;
        assert!(matches!(prep_res, Err(InferenceError::Cancelled { .. })));

        // 2. Cancellation during model execution.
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
    async fn absolute_deadline_covers_prep_execution_and_multi_chunk_streaming()
    -> Result<(), Box<dyn std::error::Error>> {
        // 1. Expiration during request preparation.
        let slow_prep = MockInferenceEngine::new(test_config(InferenceBackendKind::Cpu), "ok")
            .with_simulated_prep_delay(Duration::from_millis(1200));
        slow_prep.load().await?;
        let prep_err = slow_prep
            .infer(text_request("prep-timeout").with_timeout_secs(1))
            .await;
        match prep_err {
            Err(InferenceError::Timeout { message }) => {
                assert!(message.contains("stage=request_preparation"));
            }
            other => return Err(format!("expected prep timeout, got {other:?}").into()),
        }

        // 2. Expiration during model execution (prep + exec combined exceed 1s single deadline).
        let combined = MockInferenceEngine::new(test_config(InferenceBackendKind::Cpu), "ok")
            .with_simulated_prep_delay(Duration::from_millis(600))
            .with_simulated_delay(Duration::from_millis(600));
        combined.load().await?;
        let exec_err = combined
            .infer(text_request("combined-timeout").with_timeout_secs(1))
            .await;
        match exec_err {
            Err(InferenceError::Timeout { message }) => {
                assert!(message.contains("stage=model_execution"));
            }
            other => return Err(format!("expected model_execution timeout, got {other:?}").into()),
        }

        // 3. Multi-chunk streaming never resets the absolute deadline when chunks arrive.
        // 4 chunks * 400ms spacing > 1s overall deadline.
        let steps = (0..4)
            .map(|i| MockStreamStep {
                delta: format!("tok-{i} "),
                tool_call_deltas: Vec::new(),
                finish_reason: (i == 3).then_some(FinishReason::Stop),
            })
            .collect();
        let stream_engine =
            MockInferenceEngine::new(test_config(InferenceBackendKind::Cpu), "unused")
                .with_scripted_stream(steps)
                .with_simulated_chunk_delay(Duration::from_millis(400));
        stream_engine.load().await?;

        let mut rx = stream_engine
            .infer_stream(text_request("no-reset").with_timeout_secs(1))
            .await?;
        let mut saw_timeout = false;
        while let Some(item) = rx.recv().await {
            if let Err(InferenceError::Timeout { message }) = item {
                assert!(message.contains("stage=streaming_decode"));
                saw_timeout = true;
                break;
            }
        }
        assert!(saw_timeout, "expected stream deadline expiration");
        // No chunks emitted after terminal timeout event.
        assert!(rx.recv().await.is_none());

        // 4. Reject zero and excessively large timeouts in both engines.
        for bad_timeout in [0, MAX_INFERENCE_TIMEOUT_SECS + 1, u64::MAX] {
            let err = combined
                .infer(text_request("bad-timeout").with_timeout_secs(bad_timeout))
                .await;
            assert!(matches!(err, Err(InferenceError::InvalidRequest { .. })));
        }
        Ok(())
    }

    #[tokio::test]
    async fn stream_enforces_absolute_deadline_and_cancellation()
    -> Result<(), Box<dyn std::error::Error>> {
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
        assert!(rx_timeout.recv().await.is_none());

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
        assert!(rx_stream.recv().await.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn stream_backpressure_respects_cancellation_deadline_and_receiver_drop()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut small_cap_cfg = test_config(InferenceBackendKind::Cpu);
        small_cap_cfg.stream_channel_capacity = 1;

        let make_steps = || {
            vec![
                MockStreamStep {
                    delta: "chunk-1".to_string(),
                    tool_call_deltas: Vec::new(),
                    finish_reason: None,
                },
                MockStreamStep {
                    delta: "chunk-2".to_string(),
                    tool_call_deltas: Vec::new(),
                    finish_reason: None,
                },
                MockStreamStep {
                    delta: "chunk-3".to_string(),
                    tool_call_deltas: Vec::new(),
                    finish_reason: Some(FinishReason::Stop),
                },
            ]
        };

        let engine =
            MockInferenceEngine::new(small_cap_cfg, "unused").with_scripted_stream(make_steps());
        engine.load().await?;

        // 1. Stalled consumer + cancellation while producer is blocked on channel delivery.
        let (cancel_tx, cancel_rx) = watch::channel(false);
        let mut stalled_cancel_rx = engine
            .infer_stream_cancellable(text_request("stalled-cancel"), cancel_rx)
            .await?;
        tokio::time::sleep(Duration::from_millis(30)).await;
        cancel_tx.send(true)?;
        // Wait past the 50ms terminal delivery grace window, then drain: channel must terminate cleanly!
        tokio::time::sleep(Duration::from_millis(90)).await;
        let first = stalled_cancel_rx.recv().await.ok_or("expected chunk-1")??;
        assert_eq!(first.delta, "chunk-1");
        // Producer exited without emitting chunk-2 or chunk-3!
        if let Some(next) = stalled_cancel_rx.recv().await {
            assert!(matches!(next, Err(InferenceError::Cancelled { .. })));
        }
        assert!(stalled_cancel_rx.recv().await.is_none());

        // 2. Stalled consumer + deadline expiration while blocked on channel delivery.
        let mut stalled_deadline_rx = engine
            .infer_stream(text_request("stalled-timeout").with_timeout_secs(1))
            .await?;
        tokio::time::sleep(Duration::from_millis(1150)).await;
        let buffered = stalled_deadline_rx
            .recv()
            .await
            .ok_or("expected buffered chunk-1")??;
        assert_eq!(buffered.delta, "chunk-1");
        if let Some(next) = stalled_deadline_rx.recv().await {
            assert!(matches!(next, Err(InferenceError::Timeout { .. })));
        }
        assert!(stalled_deadline_rx.recv().await.is_none());

        // 3. Receiver drop stops producer cleanly without panicking or hanging.
        let dropped_rx = engine.infer_stream(text_request("drop-rx")).await?;
        drop(dropped_rx);
        tokio::time::sleep(Duration::from_millis(20)).await;
        Ok(())
    }

    #[tokio::test]
    async fn load_is_idempotent_single_flight_and_recovers_after_failure()
    -> Result<(), Box<dyn std::error::Error>> {
        let engine = Arc::new(
            MockInferenceEngine::new(test_config(InferenceBackendKind::Cpu), "ok")
                .with_simulated_load_delay(Duration::from_millis(25))
                .with_transient_load_failures(1),
        );

        // First load fails; engine stays unloaded.
        assert!(matches!(
            engine.load().await,
            Err(InferenceError::ModelLoadFailed { .. })
        ));
        assert!(!engine.status().loaded);
        assert_eq!(engine.load_attempts(), 1);

        // Concurrent callers share a single initialization run.
        let mut tasks = Vec::new();
        for _ in 0..6 {
            let eng = Arc::clone(&engine);
            tasks.push(tokio::spawn(async move { eng.load().await }));
        }
        for task in tasks {
            let status = task.await??;
            assert!(status.loaded);
        }
        assert_eq!(engine.load_attempts(), 2);

        // Repeated load does not re-initialize.
        let again = engine.load().await?;
        assert!(again.loaded);
        assert_eq!(engine.load_attempts(), 2);
        Ok(())
    }

    #[tokio::test]
    async fn native_tool_calls_work_end_to_end_and_reject_untrusted_violations()
    -> Result<(), Box<dyn std::error::Error>> {
        // 1. Multiple valid native tool calls in one non-streaming response.
        let multi_engine = MockInferenceEngine::new(test_config(InferenceBackendKind::Cpu), "")
            .with_canned_tool_calls(vec![
                RawToolCallProposal {
                    id: Some("tc-1".to_string()),
                    index: Some(0),
                    tool_name: "guest_screenshot".to_string(),
                    arguments_json: r#"{"display":0}"#.to_string(),
                },
                RawToolCallProposal {
                    id: Some("tc-2".to_string()),
                    index: Some(1),
                    tool_name: "guest_shell".to_string(),
                    arguments_json: r#"{"argv":["pwd"]}"#.to_string(),
                },
            ]);
        multi_engine.load().await?;

        let valid_req = text_request("capture and check pwd")
            .with_tools(vec![guest_screenshot_tool(), guest_shell_tool()])
            .with_tool_choice(ToolChoiceMode::Auto);
        let resp = multi_engine.infer(valid_req).await?;
        assert_eq!(resp.finish_reason, FinishReason::ToolCalls);
        assert_eq!(resp.tool_proposals.len(), 2);
        assert_eq!(resp.tool_proposals[0].tool_name, "guest_screenshot");
        assert_eq!(resp.tool_proposals[1].tool_name, "guest_shell");

        // 2. Unknown tool name rejected.
        let only_screenshot_req =
            text_request("capture only").with_tools(vec![guest_screenshot_tool()]);
        assert!(matches!(
            multi_engine.infer(only_screenshot_req).await,
            Err(InferenceError::MalformedModelOutput { .. })
        ));

        // 3. ToolChoiceMode::None violated by model proposing tool calls -> rejected.
        let none_choice_req = text_request("no tools")
            .with_tools(vec![guest_screenshot_tool(), guest_shell_tool()])
            .with_tool_choice(ToolChoiceMode::None);
        assert!(matches!(
            multi_engine.infer(none_choice_req).await,
            Err(InferenceError::MalformedModelOutput { .. })
        ));

        // 4. Malformed native tool-call arguments rejected.
        let malformed_engine = MockInferenceEngine::new(test_config(InferenceBackendKind::Cpu), "")
            .with_canned_tool_calls(vec![RawToolCallProposal::new(
                "guest_screenshot",
                "{broken_json",
            )]);
        malformed_engine.load().await?;
        assert!(matches!(
            malformed_engine
                .infer(text_request("bad args").with_tools(vec![guest_screenshot_tool()]))
                .await,
            Err(InferenceError::MalformedModelOutput { .. })
        ));

        // 5. Fragmented streaming tool-call deltas reassembled & validated on final chunk.
        let fragmented_stream =
            MockInferenceEngine::new(test_config(InferenceBackendKind::Cpu), "")
                .with_scripted_stream(vec![
                    MockStreamStep {
                        delta: String::new(),
                        tool_call_deltas: vec![ToolCallDelta {
                            index: 0,
                            id: Some("call_0".to_string()),
                            tool_name: Some("guest_screenshot".to_string()),
                            arguments_delta: r#"{"dis"#.to_string(),
                        }],
                        finish_reason: None,
                    },
                    MockStreamStep {
                        delta: String::new(),
                        tool_call_deltas: vec![ToolCallDelta {
                            index: 0,
                            id: None,
                            tool_name: None,
                            arguments_delta: r#"play":0}"#.to_string(),
                        }],
                        finish_reason: Some(FinishReason::ToolCalls),
                    },
                ]);
        fragmented_stream.load().await?;
        let mut rx = fragmented_stream
            .infer_stream(text_request("stream tool").with_tools(vec![guest_screenshot_tool()]))
            .await?;
        let c1 = rx.recv().await.ok_or("missing delta 1")??;
        assert!(!c1.is_final);
        assert_eq!(c1.tool_call_deltas.len(), 1);
        let c2 = rx.recv().await.ok_or("missing final delta")??;
        assert!(c2.is_final);
        assert_eq!(c2.tool_proposals.len(), 1);
        assert_eq!(c2.tool_proposals[0].tool_name, "guest_screenshot");

        // 6. Incomplete streaming tool call (stream ends without finish_reason) emits MalformedModelOutput.
        let incomplete_stream =
            MockInferenceEngine::new(test_config(InferenceBackendKind::Cpu), "")
                .with_scripted_stream(vec![MockStreamStep {
                    delta: String::new(),
                    tool_call_deltas: vec![ToolCallDelta {
                        index: 0,
                        id: Some("call_inc".to_string()),
                        tool_name: Some("guest_screenshot".to_string()),
                        arguments_delta: r#"{"display":"#.to_string(),
                    }],
                    finish_reason: None,
                }]);
        incomplete_stream.load().await?;
        let mut inc_rx = incomplete_stream
            .infer_stream(text_request("incomplete").with_tools(vec![guest_screenshot_tool()]))
            .await?;
        let _partial = inc_rx.recv().await.ok_or("missing partial chunk")??;
        let term = inc_rx
            .recv()
            .await
            .ok_or("expected terminal MalformedModelOutput")?;
        assert!(matches!(
            term,
            Err(InferenceError::MalformedModelOutput { .. })
        ));
        assert!(inc_rx.recv().await.is_none());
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
