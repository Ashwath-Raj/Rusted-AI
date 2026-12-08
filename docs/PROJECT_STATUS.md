# RUSTED AI — Project Status

**Last updated:** 2026-12-08
**Status source:** Repository inspection and local build/test verification

## Overall status

- **Current phase:** M1 — Local intelligence runtime (`In Progress`, awaiting local `config.json`/`tokenizer.json` provisioning and real-model smoke tests; M0 `Verified` at `d5d300e`)
- **Project health:** M0 workspace foundation verified; M1 contracts, `InferenceEngine` (with deadlines & cancellation), `MistralRsEngine` (`mistralrs v0.9.5`, rev `465191d`), `parse_tool_proposal` / `parse_native_tool_call`, and `AppConfig` validation implemented locally
- **Current release:** None
- **Latest verified application commit:** `d5d300e` (M0 — Rust workspace foundation)

## Subsystem status

| Subsystem | Status | Evidence / next proof |
|---|---|---|
| Product scope and fixed decisions | Implemented | Charter and accepted ADRs in this documentation baseline. |
| Rust workspace | Verified | Committed at `d5d300e`; `rustc 1.100.0 (0ef1bc386 2026-11-09)`; `cargo fmt --all -- --check`, `cargo check --workspace --locked`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo test --workspace --locked`, and `cargo run -p rusted-app --locked -- --check-config` passed. |
| mistral.rs integration | In Progress | Pinned `mistralrs v0.9.5` (`rev = "465191d0b0a7e2432d327b0de06204ab3f94d3a2"`) with `GgufModelBuilder::with_mmproj_files`, `with_max_model_len`, `SamplingParams::repetition_penalty`, offline `config.json`/`tokenizer.json` validation, deadlines, and cancellation. Next proof: run `gemma4_smoke.rs` (`--ignored`) against local Gemma 4 GGUF + BF16 mmproj + offline metadata. |
| Gemma 4 text inference | Not Started | Mock engine unit tests pass (`MockInferenceEngine`); real-model local text smoke test pending offline metadata provisioning and `gemma4_smoke_text_generation`. |
| Gemma 4 vision inference | Not Started | Mock engine vision test passes; real-model synthetic image (`gemma4_smoke_synthetic_image_input`) and guest desktop screenshot tests pending offline metadata provisioning. |
| Agent orchestrator | Not Started | M0 scaffolding only (`rusted-agent`); unit-tested task state machine and plan execution in M2. |
| Deterministic policy engine | Not Started | M0 scaffolding only (`rusted-policy`); permission/denial integration tests in M2. |
| QEMU/KVM manager | Not Started | M0 scaffolding only (`rusted-vm`); start/stop/reset disposable guest through QMP in M3. |
| Guest shell and filesystem tools | Not Started | M0 scaffolding only (`rusted-tools`); guest-only command/file tests in M4. |
| Screenshot/keyboard/mouse tools | Not Started | M0 scaffolding only (`rusted-tools`); observe-act-observe GUI integration test in M4. |
| Workspace broker | Not Started | M0 scaffolding only (`rusted-workspace`); staging, diff, approval, and copy-back tests in M5. |
| Leptos + Axum Control Room | Not Started | M0 scaffolding only (`rusted-api`, `rusted-ui`); owner UX intake and loopback task submission/monitoring test in M5. |
| SQLite persistence and audit log | Not Started | M0 scaffolding only (`rusted-storage`); restart-safe task history tests in M2/M5. |
| Security hardening | Not Started | Threat-model acceptance test suite in M6. |

## Active work

M1 (`rusted-inference`) critical review fixes implemented locally on top of `d5d300e` (uncommitted, awaiting owner review):
- Fixed `watch`-channel closure cancellation bug in default `infer()` / `infer_stream()` via explicit `wait_for_cancel` + `execute_with_deadline_and_cancel` shared across `MistralRsEngine` and `MockInferenceEngine`.
- Converted `infer_stream_cancellable()` from per-chunk inactivity timeout to an absolute `tokio::time::Instant` request deadline (`timeout_at`) with mid-stream cancellation.
- Required `tokenizer_dir` (`config.json` + `tokenizer.json`) across `AppConfig`, `InferenceEngineConfig`, and `MistralRsEngine::load()`.
- Added regression tests for cancellation, `false` signal, channel closure, streaming deadline/cancellation, and `parse_native_tool_call` edge cases.

**M1 local verification evidence:**
- **Base commit SHA:** `d5d300e` (plus uncommitted M1 changes)
- **Rust toolchain:** `rustc 1.100.0 (0ef1bc386 2026-11-09)` / `cargo 1.100.0 (3acc79c0c 2026-11-05)` (`rust-toolchain.toml`)
- **Pinned `mistral.rs` revision:** `mistralrs v0.9.5` (`https://github.com/EricLBuehler/mistral.rs.git`, `rev = "465191d0b0a7e2432d327b0de06204ab3f94d3a2"`)
- **Host GPU / CUDA toolchain:** `NVIDIA GeForce RTX 3050 6GB Laptop GPU` (`sm_86`, 6144 MiB VRAM, driver `595.99.02`), `cuda-toolkit-13-3` (`nvcc 13.3.73`) at `/usr/local/cuda-13.3`.
- **Local Gemma 4 weights on disk (`/home/ashwathraj/models/gemma4`):**
  - `Gemma4-12B-QAT-Uncensored-HauhauCS-Balanced-Q4_K_M.gguf` (`6.9G`, SHA-256 `59656d7494d6376ca97e9e20b64ea2e16cd97f12ec6d47bfccba91cb785b5134`)
  - `mmproj-Gemma4-12B-QAT-Uncensored-HauhauCS-Balanced-BF16.gguf` (`168M`, SHA-256 `b59e815479b7e5f0665bd29e6784c104a368092bcbc63120148c606f9276ab8e`)
- **Known limitations:**
  - Multimodal GGUF `"gemma4"` in `mistralrs v0.9.5` requires `config.json` (and `tokenizer.json` for offline use) via `tokenizer_dir`; `/home/ashwathraj/models/gemma4` currently contains only the two `.gguf` files.
  - All automated unit tests run against `MockInferenceEngine` and validation paths; live Gemma 4 hardware smoke tests (`crates/rusted-inference/tests/gemma4_smoke.rs`) are `#[ignore]` pending offline metadata provisioning.
  - CUDA `--features cuda` compilation (`mistralrs-paged-attn`) has not yet completed on this host.
  - Remote GitHub Actions CI has not yet run on M1 changes (uncommitted per review workflow).

## Blockers and risks

1. **M1 Offline Metadata:** Provision `config.json` and `tokenizer.json` for the selected Gemma 4 model in a local directory (`RUSTED_TOKENIZER_DIR`) so `gemma4_smoke.rs` can execute offline without Hugging Face Hub access.
2. **M1 Hardware Validation:** Run `gemma4_smoke.rs` (`--ignored`) with `--features cuda` on the RTX 3050 (`sm_86`) and record VRAM, context length, load time, TTFT, decode rate, and synthetic-image latency in `docs/research/`.
3. The guest image, QMP configuration, screenshot capture method (for actual desktop screenshot testing in M4), and workspace transfer path need integration tests in M3–M5.

These are validation tasks, not invitations to choose a different architecture informally.

## Next milestone

**M1 — Local intelligence runtime**

Exit criteria are defined in `docs/ROADMAP.md` and `docs/research/MODEL_COMPATIBILITY.md`. No subsystem should be marked `Verified` without a test result and a recorded commit/environment.

## Update rules

- Update this file in the same pull request that changes a subsystem's implementation status.
- Include commit SHA, test command, result, and environment for each `Verified` status.
- Do not use subjective progress percentages.
- Keep milestone descriptions in `ROADMAP.md`; keep requirements in `REQUIREMENTS.md`.
