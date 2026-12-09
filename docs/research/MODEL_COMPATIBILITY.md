# RUSTED AI — Model and Inference Compatibility

**Decision:** Gemma 4 E2B-it (`Q4_K_M` GGUF + `BF16` projector) through embedded mistral.rs
**Last reviewed:** 2026-12-09
**Evidence status:** Upstream family/projector/per-layer-embedding support verified in pinned `mistral.rs` (`465191d`); `gemma4_smoke.rs` audited; live CPU/CUDA hardware smoke runs pending resource-gate clearance

## 1. Selected model artifact

Use these repositories and files for the initial target (superseding the earlier `HauhauCS/Gemma4-12B-QAT-Uncensored-HauhauCS-Balanced` 12B target per ADR-0002 addendum):

- Original model & metadata repository: [`google/gemma-4-E2B-it`](https://huggingface.co/google/gemma-4-E2B-it)
- GGUF repository: [`lmstudio-community/gemma-4-E2B-it-GGUF`](https://huggingface.co/lmstudio-community/gemma-4-E2B-it-GGUF)
- Main weights: `gemma-4-E2B-it-Q4_K_M.gguf`
- Vision projector: `mmproj-gemma-4-E2B-it-BF16.gguf`
- Offline metadata (`google/gemma-4-E2B-it`): `config.json`, `tokenizer.json`, `tokenizer_config.json`, `processor_config.json`, `chat_template.jinja`, `generation_config.json`

The model uses the `gemma4` architecture with per-layer input embeddings (`vocab_size_per_layer_input = 262144`, `hidden_size_per_layer_input = 256`) and a separate BF16 vision projector. Review and accept the applicable Gemma license before downloading or redistributing artifacts.

Do not commit model weights, tokenizer assets, caches, or local model paths to Git. Store them under a configurable local model directory ignored by Git (`models/gemma4-e2b/` and `models/gemma4-e2b/metadata/`).

## 2. Selected inference runtime

**mistral.rs is the fixed inference runtime for the initial implementation.** Integrate it through its Rust SDK inside the RUSTED AI process. Do not start an Ollama process, call an Ollama API, or use a separate inference server as a substitute.

Why this runtime was selected:

- Its current GGUF compatibility guide lists Gemma 4 dense and MoE under the `gemma4` architecture.
- Its multimodal guide states that Gemma 4 uses a projector and supports image/video input; audio is available only when the model/projector artifacts include audio components.
- Its Rust GGUF example builds a model through `GgufModelBuilder` and supplies projector files through `with_mmproj_files`.
- It has documented NVIDIA CUDA support for supported Linux x86-64 GPUs, as well as CPU support.

This upstream documentation establishes model-family support, not proof that this exact community fine-tune has already been tested. Exact artifact validation is mandatory before marking M1 complete.

## 3. Runtime integration rules

- Use the mistral.rs Rust SDK in-process; no local REST inference daemon in the initial design.
- Load the exact GGUF and matching mmproj as a pair.
- Keep model loading and generation behind the `rusted-inference` crate interface.
- The rest of RUSTED AI must not depend on mistral.rs-specific request types.
- Pin the selected mistral.rs release or commit in Cargo metadata and `Cargo.lock`. Do not track a floating Git branch in a reproducible build.
- Use CUDA on supported NVIDIA hardware. Use the documented CPU build profile only when CUDA is unavailable or unsupported. Backend selection is a build/configuration decision recorded in diagnostics, never a random runtime choice.
- Do not add the MTP drafter in M1. Evaluate speculative decoding only after baseline correctness and performance are measured, through a new implementation issue and an ADR if architecture changes.
- The model may propose tool calls, but `rusted-policy` is the sole authorization authority.

## 4. Compatibility matrix

| Capability | Upstream evidence | Project verification required | Current project status |
|---|---|---|---|
| Gemma 4 GGUF architecture | mistral.rs lists `gemma4` for dense, E2B (per-layer embeddings), and MoE. | Load the exact Gemma 4 E2B-it Q4_K_M GGUF. | Smoke Test Audited (Live Run Pending) |
| Vision projector | Gemma 4 GGUF requires a projector; multimodal loader supports projector files. | Load the exact BF16 mmproj with the exact main model. | Smoke Test Audited (Live Run Pending) |
| Text generation | Supported model family and GGUF load path are documented. | Local text prompt on target hardware. | Smoke Test Audited (Live Run Pending) |
| Screenshot/image input | Gemma 4 image support documented. | Synthetic 64x64 red PNG in M1; captured Ubuntu guest screenshot in M4. | Synthetic Smoke Audited (Live Run Pending) |
| Structured tool-call output | Runtime supports tool calling when the model/chat template supports it. | Native `tool_call_deltas` + `ToolCallStreamAccumulator` (no plain-text JSON fallback). | Smoke Test Audited (Live Run Pending) |
| CUDA acceleration | mistral.rs documents CUDA for supported NVIDIA hardware. | Build with CUDA 13.3 (`PATH=/usr/local/cuda-13.3/bin:$PATH`) and run on RTX 3050 `sm_86`. | Feasibility Audited (Build/Run Pending) |
| Offline loading | mistral.rs documents local/offline loading when all required assets are present. | Disconnect network after provisioning and rerun text + image smoke tests. | Pending |
| MTP speculative decoding | Model card provides an optional MTP file. | Not in initial release; no test gate for M1. | Deferred |

## 5. Mandatory M1 smoke-test protocol

Do not mark the runtime verified until all of these pass on the same pinned runtime build and exact model files:

1. **Artifact identity:** Record repository ID, revision/commit, filenames, sizes, and SHA-256 hashes for the model and projector.
2. **Load:** Load the model and projector without an architecture, tensor, tokenizer, or processor error.
3. **Text:** Run a fixed prompt and record completion status, load time, time-to-first-token, decode rate, and peak VRAM/RAM.
4. **Vision:** Pass a fixed screenshot/image and verify that the response correctly identifies predetermined visible content.
5. **Tool proposal:** Request a simple typed tool proposal and verify the parser produces the expected schema. Test malformed JSON, unknown tool names, extra fields, missing fields, and out-of-range values.
6. **Offline:** With all assets already local, disable network access and repeat text and vision tests.
7. **Regression:** Run the same test set after changing the runtime, model files, chat template, sampling parameters, or CUDA build.

Store results in a versioned benchmark report under `docs/research/` or a dedicated results directory. Never report an unrun test as passing.

### 5.1 Pending M1 Validation Checklist

Execution of live `cargo` builds and `#[ignore]` smoke tests in `crates/rusted-inference/tests/gemma4_smoke.rs` is currently gated on host resource headroom (free disk < 5 GiB, available RAM < 8 GiB). Once disk/RAM headroom and local E2B artifacts (`RUSTED_MODEL_PATH`, `RUSTED_MMPROJ_PATH`, `RUSTED_TOKENIZER_DIR`) are available, execute in order:

- [ ] **Workspace quality gates (CPU):** `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo test -p rusted-inference` (runs unit tests including `smoke_config_reports_actionable_diagnostic_when_env_vars_missing` and `gemma4_smoke_failure_handling_missing_assets`).
- [ ] **Artifact identity:** Record SHA-256 hashes and exact byte sizes for `gemma-4-E2B-it-Q4_K_M.gguf`, `mmproj-gemma-4-E2B-it-BF16.gguf`, and `models/gemma4-e2b/metadata/{config.json,tokenizer.json}`.
- [ ] **Live CPU load & offline metadata:** `cargo test -p rusted-inference --test gemma4_smoke gemma4_smoke_load_and_offline_metadata -- --ignored --nocapture`.
- [ ] **Live CPU text generation:** `cargo test -p rusted-inference --test gemma4_smoke gemma4_smoke_text_generation -- --ignored --nocapture` (verifies `enable_thinking=false` and exact `"OK"` output).
- [ ] **Live CPU synthetic vision input:** `cargo test -p rusted-inference --test gemma4_smoke gemma4_smoke_synthetic_image_input -- --ignored --nocapture` (verifies 64x64 red PNG recognition with BF16 mmproj).
- [ ] **Live CPU native tool-call streaming:** `cargo test -p rusted-inference --test gemma4_smoke gemma4_smoke_structured_tool_output -- --ignored --nocapture` (verifies native `tool_call_deltas` + `ToolCallStreamAccumulator` for `lookup_weather(city="Tokyo")` with no plain-text JSON fallback).
- [ ] **CUDA build & smoke run:** Compile with `PATH=/usr/local/cuda-13.3/bin:$PATH` and `--features cuda`, verify driver compatibility (`595.99.02` / CUDA `13.2` max) and 6 GiB VRAM headroom, and rerun the four `#[ignore]` tests.
- [ ] **Offline verification:** Disable network access and rerun load, text, vision, and tool-call smoke tests.

## 6. Sampling and reproducibility

The model card recommends the following starting profile for this community model: temperature `0.6`, top-k `64`, top-p `0.9`, min-p `0.05`, repeat penalty `1.1`. Treat these as an initial, versioned profile to test—not a guarantee of deterministic output.

- Put all inference parameters in one named configuration profile.
- Record the profile ID with every task run.
- Do not randomize parameters per request.
- Policy decisions, authorization, retry limits, state transitions, and tool argument validation remain deterministic Rust logic.
- The application must never use model sampling randomness as an authorization mechanism.

## 7. Hardware profile

The minimum runtime capability depends on the selected mistral.rs backend and target device. For Linux x86-64 NVIDIA acceleration, confirm the device is within the current upstream supported compute-capability range and that the driver supports the chosen CUDA build. CPU remains a compatibility path, not a promise of acceptable latency.

Record:

- GPU name and compute capability.
- Driver-reported CUDA compatibility version.
- Build CUDA version and Cargo feature set.
- System RAM and VRAM.
- Model/projector hashes.
- Context length and screenshot resolution.
- Load time, peak memory, prompt processing time, time-to-first-token, and decode tokens/sec.

Do not infer that a model fits because its GGUF file fits on disk. Runtime memory also includes projector, weights, KV cache, activations, and allocator overhead.

### 7.1 Local Host CUDA Feasibility Audit (RTX 3050 6GB)

Read-only inspection of the target host and pinned `mistral.rs` (`465191d0b0a7e2432d327b0de06204ab3f94d3a2`) identified the following constraints:

- **Target GPU & Driver:** `NVIDIA GeForce RTX 3050 6GB Laptop GPU`, compute capability `8.6` (`sm_86`), `6144 MiB` total VRAM (~`26 MiB` used by desktop compositor at idle, ~`6118 MiB` free). NVIDIA driver `595.99.02` reports maximum supported CUDA version `13.2`.
- **CUDA Toolkit / `nvcc` Mismatch:** Default `/usr/local/cuda/bin/nvcc` on `PATH` is CUDA `13.5` (`V13.5.37`), while `/usr/local/cuda-13.3/bin/nvcc` (`V13.3.73`) is also installed. In pinned `mistral.rs`, `mistralrs-quant/src/build_support/cuda_toolkit.rs` (`SUPPORTED_CUDA_TOOLKIT_VERSIONS`) accepts CUDA `11.4` through `13.4` only, and `mistralrs-quant/build.rs` panics on unsupported `nvcc` versions. CUDA builds **must** prepend `/usr/local/cuda-13.3/bin` to `PATH` (rather than using the default `13.5` symlink) and verify runtime compatibility against the `13.2`-capped driver.
- **CUDA Feature Graph & `sm_86`:** `crates/rusted-inference/Cargo.toml` defines `cuda = ["mistralrs/cuda"]`, which enables `mistralrs-core/cuda`, `mistralrs-quant/cuda`, `mistralrs-paged-attn/cuda`, `candle-core/cuda`, and `candle-nn/cuda`. `mistralrs-quant/build.rs` uses `cudaforge::KernelBuilder::get_compute_cap().unwrap_or(80)` (`cc_over_80 = compute_cap >= 80`), which supports `sm_86`. `cutile` and `sm_121`-only `nvfp4_cutlass` paths are not active.
- **VRAM Budget & CPU/GPU Offload:** Static weights for `gemma-4-E2B-it-Q4_K_M.gguf` (~`3.2 GiB`) plus `mmproj-gemma-4-E2B-it-BF16.gguf` (~`942 MiB`) total ~`4.14 GiB`, leaving ~`1.98 GiB` on a 6 GiB GPU for KV cache (`context_length = 2048` in `gemma4_smoke.rs`), vision activation buffers, CUDA context/cuBLAS workspace, and allocator overhead. `GgufMistralLoader` in `crates/rusted-inference/src/adapter.rs` currently toggles `with_force_cpu()` only and does not wire `GgufModelBuilder::with_device_mapping(DeviceMapMetadata)`; if CUDA OOMs occur at higher context lengths or image resolutions, adding partial CPU/GPU layer offload via `with_device_mapping` is the primary mitigation.

## 8. Re-evaluation rule

Do not switch to another model or runtime because an experiment is inconvenient or a different library appears fashionable. First classify the failure: artifact, tokenizer/template, projector, runtime bug, CUDA build, memory, or unsupported feature. Fix within the accepted stack where possible. A change of model/runtime requires a new ADR with reproducible comparative results and project-owner approval.

## 9. Upstream references

- [Selected HauhauCS model card and files](https://huggingface.co/HauhauCS/Gemma4-12B-QAT-Uncensored-HauhauCS-Balanced)
- [mistral.rs GGUF compatibility](https://docs.mistralrs.dev/reference/gguf-support/)
- [mistral.rs: Run GGUF models](https://docs.mistralrs.dev/guides/models/run-gguf/)
- [mistral.rs: Supported models](https://docs.mistralrs.dev/reference/supported-models/)
- [mistral.rs: Hardware support](https://docs.mistralrs.dev/reference/hardware-support/)
- [mistral.rs: Rust SDK](https://docs.mistralrs.dev/guides/rust/)
