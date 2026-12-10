# RUSTED AI — Project Status

**Last updated:** 2026-12-09
**Status source:** Repository inspection and local build/test verification

## Overall status

- **Current phase:** M1 (`In Progress`, CPU text generation passed; vision/tool-call/CUDA validation pending) + M2–M6 (`Implemented` & workspace-tested locally on `main` on top of `4a50157`; live QEMU/KVM guest VM validation pending provisioned Ubuntu guest image)
- **Project health:** M0 workspace foundation verified (`d5d300e`); `Cargo.lock` synchronized (`sqlx 0.8.6`, `axum 0.8.9`, `leptos 0.7.8`, `tower 0.5.3`, `mistralrs 0.9.5`); full workspace formatting, `cargo check --workspace --all-targets --locked -j1`, `cargo clippy --workspace --all-targets --locked -j1 -- -D warnings`, and `cargo test --workspace --locked -j1` **PASSED** across all 11 crates; M1 live CPU Gemma 4 E2B-it text-generation smoke passed (`"OK"`, `31.42s`)
- **Current release:** None
- **Latest verified application commit:** `d5d300e` (M0 — Rust workspace foundation; current baseline `4a50157` plus uncommitted integration/verification fixes on `main`)

## Subsystem status

| Subsystem | Status | Evidence / next proof |
|---|---|---|
| Product scope and fixed decisions | Implemented | Charter and accepted ADRs in this documentation baseline (ADR-0002 updated with 2026-12-08 Gemma 4 E2B-it addendum). |
| Rust workspace | Verified | Committed at `d5d300e`; `rustc 1.100.0 (0ef1bc386 2026-11-09)`; `Cargo.lock` synced; `cargo fmt --all -- --check`, `cargo check --workspace --all-targets --locked -j1`, `cargo clippy --workspace --all-targets --locked -j1 -- -D warnings`, and `cargo test --workspace --locked -j1` **PASSED** across all 11 crates. |
| mistral.rs integration | In Progress | Pinned `mistralrs v0.9.5` (`rev = "465191d0b0a7e2432d327b0de06204ab3f94d3a2"`) with `GgufModelBuilder::with_mmproj_files`, `with_max_model_len`, `SamplingParams::repetition_penalty`, single-flight `load()`, unified monotonic deadlines, bounded `image::Limits`, backpressure-safe streaming, and native `ToolDefinition`/`ToolCallDelta` propagation (without callbacks/auto-execution). Verified offline E2B `per_layer` tensor binding support in `mistralrs-core` and real CPU model load (`22.51s`). |
| Gemma 4 text inference | In Progress | Mock and adapter unit tests pass (`MockInferenceEngine` + `FakeBackendModel`). Live CPU `gemma4_smoke_text_generation` (`gemma-4-E2B-it-Q4_K_M.gguf`, `context_length=2048`, `max_tokens=4`, `timeout=60s`, `.with_enable_thinking(false)`) **PASSED**: loaded in `23.87s`, first visible content at `28.77s`, completed with `FinishReason::Stop` in `31.42s` (`2` completion tokens, exact `"OK"`). Realistic-workload performance, non-streaming text, and CUDA profiles remain unverified. |
| Gemma 4 vision inference | In Progress | Mock vision and `image::Limits` decoder-bound tests pass. `gemma4_smoke_synthetic_image_input` updated with `.with_enable_thinking(false)`, `"red"` assertion, and privacy-safe logging, **but remains unverified** (live run blocked by host resource gates). |
| Agent orchestrator | Implemented | M2 vertical slice in `crates/rusted-types/src/task.rs`, `crates/rusted-agent/src/lib.rs`, and `crates/rusted-app/src/orchestrator.rs` (15-state `TaskState` lifecycle, iterative observe->act->reason loop, `TaskPlan` DAG validation, `TaskRecord` bounded retries <= 2 for transient idempotent ops, `UnknownOutcome` observe-first gating, approval scope/expiry/replay & capability re-check, `ToolDispatcher` consuming single-use `AuthorizedToolCall`, `TaskAuditEvent` trail). **Unit, E2E, and security acceptance tests pass (`rusted-agent` 8/8, `rusted-app` 26/26).** |
| Deterministic policy engine | Implemented | M2 slice in `crates/rusted-policy/src/lib.rs` (Rust-owned capability/risk derivation ignoring model labels, minimal R0 `PolicyContext::default()`, `network_egress_enabled=false` & `workspace_copy_back_granted=false` defaults, single-use `AuthorizedToolCall`, `ApprovalExpired`/`ApprovalScopeMismatch`/`ApprovalReplayed`). **Unit tests pass (6/6).** |
| QEMU/KVM manager | Implemented | M3 supervisor, private Unix-domain `QmpClient` (with two-arg `-qmp tcp:` rejection), authenticated SSH-over-private-net transport (`SshGuestTransport`), SHA-256-verified bidirectional `SyncWorkspace`, PPM P6->PNG screendump conversion, and deployable guest binary `rusted-guest-agent` (with executable allowlist, bounded output, child timeout, `rusted-gui-input` handler). **Unit tests (16/16) and `rusted-guest-agent` stdin/stdout smoke test pass**; live KVM guest execution pending provisioned Ubuntu guest image (`vm/`). |
| Guest shell and filesystem tools | Implemented | M4 typed tool adapters + `VmGuestRuntimeBackend` + `SshGuestManagementChannel` in `crates/rusted-tools` (`AuthorizedToolCall`-only gate, `#[serde(deny_unknown_fields)]`, path traversal & bare-executable shell boundary, output bounds, deadlines/cancellation, observe->act->observe). **Unit tests pass (10/10).** |
| Screenshot/keyboard/mouse tools | Implemented | M4 `guest_screenshot` & `guest_gui_act` typed schemas + `VmGuestRuntimeBackend` (`GuestRuntimeClient::capture_screenshot`, `send_gui_action`) + observe->act->observe post-action screenshot capture in `crates/rusted-tools` + PPM->PNG conversion in `rusted-vm`. **Unit tests pass**; live guest display capture pending disposable VM test. |
| Workspace broker | Implemented | M5 broker in `crates/rusted-workspace` (`digest.rs`, `types.rs`, `broker.rs`, `error.rs`; pure-Rust SHA-256 `ContentHash`, `CanonicalHostDir`, component-wise `open_dir_nofollow`/`O_NOFOLLOW`, `nlink > 1` hard-link rejection, sanitized `0o755`/`0o644` permissions, `ReadOnly` grant checks, `AuthorizedToolCall`-gated `apply_copy_back` with TOCTOU manifest re-check, backup & rollback). **Unit & adversarial tests pass (17/17).** |
| Leptos + Axum Control Room | Implemented | `rusted-api` (`crates/rusted-api`: `LoopbackBindConfig` on `127.0.0.1:8484`, `ApiSecurityGuard`, all REST routes + SSE `/api/v1/events`, UI shell `/`, `/assets/control_room.css`, `axum-server` default feature) + `rusted-ui` (`crates/rusted-ui`: Leptos 0.7 `ControlRoomApp`, `OverviewPanel`, `TaskQueuePanel`, `TaskSubmitForm`, `TaskDetailPanel`, `RuntimeHealthPanel`, `SettingsPanel`, dark-default/light themes). **Unit & Axum router security tests pass (`rusted-api` 8/8, `rusted-ui` 6/6).** |
| SQLite persistence and audit log | Implemented | M5 storage in `crates/rusted-storage` (`migrations/0001_initial.sql` with `PRAGMA foreign_keys = ON;`, `traits.rs` zero-SQLx repos, secret-redacting `models.rs`, `InMemoryTaskStore` [test/dev only], and `sqlite_sqlx.rs` `SqliteTaskStore` enabled by default via `sqlite-sqlx` feature with `SqlitePool`, WAL, migrations & transactional updates). **Unit & real SQLite pool/migration tests pass (9/9).** |
| Application composition root | Implemented | M5/M6 `rusted-app` (`config.rs`, `orchestrator.rs`, `benchmark.rs`, `lib.rs`, `main.rs`; `ApplicationRuntime` with CSPRNG `/dev/urandom` tokens, `serve_control_room()` wired in `main.rs`, `SqliteTaskStore` + `ComposedTaskService`, bounded `Semaphore` concurrency, cancellation, startup recovery, graceful shutdown, `BenchmarkSuite`, plus `tests/security_acceptance.rs` and `tests/e2e_workflows.rs`). **All 26 `rusted-app` tests and `--check-config` pass.** |
| Security hardening | Implemented | Independent 12-finding audit (`docs/security/SECURITY_AUDIT_2026-12-09.md`), M2/M3/M5 mitigations, `docs/operations/OPERATOR_GUIDE_AND_RELEASE_CHECKLIST.md`, and traceable M6 `crates/rusted-app/tests/security_acceptance.rs` (6/6) + `tests/e2e_workflows.rs` (3/3) **all pass**; full end-to-end verification pending live QEMU guest VM & M1 CUDA/vision/tool-call runs. |

## Active work

P0 Control Room task lifecycle repair (implementation branch `codex/control-room-repair-20261210-2147`): the worker path is `ComposedTaskService::submit_task` → `tokio::spawn(run_task_loop)` → persisted `Understanding`/`Planning` transitions → lazy `InferenceEngine::load()` → inference. A valid no-tool response now completes and persists its terminal summary atomically. Follow-up inspection found the browser listened for named SSE events that Axum never emits (the server emits `control_room_event`), so task detail and health stayed stale after inference. The UI now consumes the emitted event, refreshes the selected task and health, and renders actual audit `summary`, `state`, `sequence`, and `step_id` fields. Failed terminal persistence now rolls back the in-memory transition and attempts a persisted `Failed` outcome with the storage diagnostic. Regressions cover exact text completion, inference failure, completion-write failure, SQLite summary persistence, API terminal retrieval, and trace/SSE behavior. The live stuck task could not be re-queried because the local Control Room process was no longer listening during this follow-up; live Gemma/guest validation remains outstanding.

M1 (`rusted-inference`, `rusted-types`, `rusted-app`) reliability, tool-calling, thinking-control, and Gemma 4 E2B-it substitution implemented locally on top of baseline commit `147823c9ee4357b3423172a3db09e983ae3e3f40` on `main` (uncommitted, awaiting owner review):
- **Model substitution (ADR-0002 addendum 2026-12-08):** Switched default model identity from 12B QAT to `google/gemma-4-E2B-it` (`lmstudio-community/gemma-4-E2B-it-GGUF`: `gemma-4-E2B-it-Q4_K_M.gguf` + `mmproj-gemma-4-E2B-it-BF16.gguf`) with default paths `models/gemma4-e2b/...` and `models/gemma4-e2b/metadata`.
- **Thinking control (`InferenceRequest::enable_thinking`):** Added backward-compatible `pub enable_thinking: Option<bool>` and `.with_enable_thinking(bool)` to `InferenceRequest` (`None` preserves `mistral.rs` runtime defaults; `Some(false)`/`Some(true)` wire through `RequestBuilder::enable_thinking` for both streaming and non-streaming requests).
- **Unified absolute deadlines & cancellation:** Single checked monotonic `tokio::time::Instant` deadline covering validation, `RequestPreparation`, `ModelSubmission`, `ModelExecution`, `AwaitingFirstToken`, `StreamingDecode`, and `StreamChannelDelivery`, rejecting `0` and `> 3600s` timeouts.
- **Image decoding bounds:** Enforced `image::Limits` (`max_image_width`, `max_image_height`, `max_alloc`) via `image::ImageReader::with_format` prior to pixel buffer allocation.
- **Streaming backpressure & single-flight load:** Bounded channel delivery (`send_stream_chunk_bounded`), bounded terminal error delivery, immediate stream drop on cancel/timeout/receiver drop, and `tokio::sync::Mutex<()>` single-flight `load()`.
- **End-to-end native tool calls:** `ToolDefinition`, `ToolChoiceMode`, `ToolCallDelta`, and `ToolCallStreamAccumulator` wired via `RequestBuilder::set_tools()` / `set_tool_choice()` without callbacks/shell/code execution/agentic loops.

**M1 local verification evidence:**
- **Base commit SHA:** `147823c9ee4357b3423172a3db09e983ae3e3f40` on `main` (plus uncommitted local changes)
- **Rust toolchain:** `rustc 1.100.0 (0ef1bc386 2026-11-09)` / `cargo 1.100.0 (3acc79c0c 2026-11-05)` (`rust-toolchain.toml`)
- **Pinned `mistral.rs` revision:** `mistralrs v0.9.5` (`https://github.com/EricLBuehler/mistral.rs.git`, `rev = "465191d0b0a7e2432d327b0de06204ab3f94d3a2"`)
- **Workspace quality gates (all exited `0`, zero warnings):**
  - `cargo fmt --all -- --check`
  - `cargo check --workspace --all-targets --locked -j1`
  - `cargo clippy --workspace --all-targets --locked -j1 -- -D warnings`
  - `cargo test --workspace --locked -j1`: **53 passed, 0 failed, 4 ignored** (`rusted-agent` 1, `rusted-api` 1, `rusted-app` 10, `rusted-inference` lib 23, `rusted-inference` `gemma4_smoke` 2 passed / 4 `#[ignore]`, `rusted-policy` 1, `rusted-storage` 1, `rusted-tools` 1, `rusted-types` 10, `rusted-ui` 1, `rusted-vm` 1, `rusted-workspace` 1).
- **Host GPU / CUDA toolchain:** `NVIDIA GeForce RTX 3050 6GB Laptop GPU` (`sm_86`, 6144 MiB VRAM, driver `595.99.02`), `cuda-toolkit-13-3` (`nvcc 13.3.73`) at `/usr/local/cuda-13.3`.
- **Provisioned Gemma 4 E2B-it assets on disk (outside Git):**
  - `$HOME/models/gemma4-e2b/gemma-4-E2B-it-Q4_K_M.gguf` (`3.2G`, SHA-256 `71e6e8cb64a76da1a734fb8f6ba389d2784950d9902f5e87244fca0a15190c94`, from `lmstudio-community/gemma-4-E2B-it-GGUF`)
  - `$HOME/models/gemma4-e2b/mmproj-gemma-4-E2B-it-BF16.gguf` (`942M`, SHA-256 `04125f8e2a1135824e48064c32157356704e6681a9f3af669af321a3c70c39d7`, from `lmstudio-community/gemma-4-E2B-it-GGUF`)
  - `$HOME/models/gemma4-e2b/metadata/` (from `google/gemma-4-E2B-it`): `config.json` (`4.9K`), `tokenizer.json` (`31M`), `tokenizer_config.json` (`3.1K`), `processor_config.json` (`1.7K`), `chat_template.jinja` (`19K`), `generation_config.json` (`208`).
- **Live CPU text-generation smoke-test result (`gemma4_smoke_text_generation`, `Cpu`, `context_length=2048`, `max_tokens=4`, `timeout_secs=60`, `.with_enable_thinking(false)`):**
  - **Exit status:** `PASSED` (`1 passed; 0 failed; 0 ignored; 5 filtered out; finished in 55.31s`)
  - **Timings & output:** `model_load` `23,871 ms`; `request_prep` `1 ms`; chunk 1 (`delta_bytes=2`, `is_final=false`) at `28,770 ms`; chunk 2 (`delta_bytes=0`, `is_final=true`, `finish_reason=Some(Stop)`) at `31,416 ms`; `total_generation_ms=31,417 ms`; `usage=Some(TokenUsage { prompt_tokens: 13, completion_tokens: 2, total_tokens: 15 })`; `decode_tok_per_sec=0.38`; accumulated response equaled `"OK"` (`content_bytes=2`).
- **Known runtime & verification limitations:**
  - `mistral.rs` (`465191d`) observes `response.is_closed()` at `Engine::add_request` checkpoints and between scheduler ticks (`StopReason::Canceled`), but cannot preemptively interrupt an already-executing synchronous tensor forward pass mid-kernel.
  - `tokio::task::spawn_blocking` cannot preempt an in-flight synchronous single-image decode mid-frame; cancellation and deadlines are checked between images and bounded via `image::Limits`.
  - Adapter forwards visible `choice.delta.content` / `choice.message.content` and does not expose `reasoning_content`; callers needing immediate visible output under tight token budgets must pass `.with_enable_thinking(false)`.
  - **Resource-gated / blocked validations (Stage 0–2):** Free swap (`2.1 GiB < 3 GiB` gate) and disk free space (`2.0 GiB < 5 GiB` gate on `/`) blocked executing `gemma4_smoke_structured_tool_output`, `gemma4_smoke_synthetic_image_input`, and a fresh full-workspace build during the M1 validation campaign.
  - **CUDA feasibility (Stage 3, read-only):** RTX 3050 6GB Laptop GPU (`sm_86`, `6144 MiB` VRAM, driver `595.99.02` reporting CUDA `13.2`) + `nvcc 13.3.73` (`mistralrs-quant` accepts `13.3`, though driver-reported `13.2 < 13.3` toolkit is a runtime compatibility risk). E2B GGUF (`3.2 GiB`) + BF16 `mmproj` (`942 MiB`) = `~4.12 GiB` weights alone, leaving tight `~1.7–1.8 GiB` VRAM headroom for KV cache/activations (`Auto` device mapping supports partial CPU offload).

## Blockers and risks

1. **Host Swap & Disk Headroom:** Free swap (`2.1 GiB < 3 GiB`) and free `/` disk space (`2.0 GiB < 5 GiB`, with `target/` `23 GiB`, `~/models/gemma4` `7.1 GiB`, `~/models/gemma4-e2b` `4.2 GiB`) block live tool-call/vision smoke runs and `--features cuda` compilation on this host.
2. **M1 Live Tool-Call & Vision Validation (Unverified):** `gemma4_smoke_structured_tool_output` (streaming `ToolCallStreamAccumulator`, `lookup_weather(city)`, `.with_enable_thinking(false)`, native-only, privacy-safe logs) and `gemma4_smoke_synthetic_image_input` (`.with_enable_thinking(false)`, `"red"` assertion, privacy-safe logs) have been corrected in source, **but both remain unverified** until host swap/disk headroom permits live execution.
3. **M1 CUDA Validation:** Validate `--features cuda` build and runtime compatibility on capable NVIDIA hardware with sufficient disk space and matching driver/toolkit versions.
4. The guest image, QMP configuration, screenshot capture method (for actual desktop screenshot testing in M4), and workspace transfer path need integration tests in M3–M5.

These are validation tasks, not invitations to choose a different architecture informally.

## Next milestone

**M1 — Local intelligence runtime**

Exit criteria are defined in `docs/ROADMAP.md` and `docs/research/MODEL_COMPATIBILITY.md`. No subsystem should be marked `Verified` without a test result and a recorded commit/environment.

## Update rules

- Update this file in the same pull request that changes a subsystem's implementation status.
- Include commit SHA, test command, result, and environment for each `Verified` status.
- Do not use subjective progress percentages.
- Keep milestone descriptions in `ROADMAP.md`; keep requirements in `REQUIREMENTS.md`.
