# RUSTED AI — Project Status

**Last updated:** 2026-11-24  
**Status source:** Repository inspection plus this documentation baseline

## Overall status

- **Current phase:** M1 — Local intelligence runtime (`In Progress` / `Blocked` on `mistralrs` `0.8.1` Gemma 4 GGUF+mmproj gap and pending local model/hardware smoke tests; M0 `Verified` at `d5d300e`)
- **Project health:** M0 workspace foundation verified; M1 contracts, `InferenceEngine` trait, `MistralRsEngine` adapter, tool-proposal parser, and `AppConfig` validation implemented locally, pending `mistralrs` version update and Gemma 4 hardware validation
- **Current release:** None
- **Latest verified application commit:** `d5d300e` (M0 — Rust workspace foundation)

## Subsystem status

| Subsystem | Status | Evidence / next proof |
|---|---|---|
| Product scope and fixed decisions | Implemented | Charter and accepted ADRs in this documentation baseline. |
| Rust workspace | Verified | Committed at `d5d300e`; `rustc 1.100.0 (0ef1bc386 2026-11-09)`; `cargo fmt --all -- --check`, `cargo check --workspace --locked`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo test --workspace --locked`, and `cargo run -p rusted-app --locked -- --check-config` passed. |
| mistral.rs integration | Blocked | `rusted-types::inference`, `InferenceEngine`, `MistralRsEngine`, `parse_tool_proposal`, and `AppConfig` validation implemented against pinned `mistralrs = "0.8.1"`, and unit/mock tests pass. **Blocker:** `mistralrs 0.8.1` lacks `GGUFArchitecture::Gemma4` and `GgufModelBuilder::with_mmproj_files`; requires pinning a newer `mistralrs` release/commit that includes Gemma 4 GGUF + projector support, then running local load tests. |
| Gemma 4 text inference | Not Started | Mock engine unit tests pass (`MockInferenceEngine`); real-model local text smoke test pending pinned `mistralrs` update and local GGUF provisioning. |
| Gemma 4 vision inference | Not Started | Mock engine vision test passes; real-model screenshot/image smoke test pending pinned `mistralrs` update and local BF16 mmproj provisioning. |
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

M1 (`rusted-inference`) contracts, `MistralRsEngine` adapter, `parse_tool_proposal`, and `AppConfig` validation implemented locally on top of `d5d300e` (uncommitted, awaiting owner review).

**M1 local verification evidence:**
- **Base commit SHA:** `d5d300e` (plus uncommitted M1 changes)
- **Rust toolchain:** `rustc 1.100.0 (0ef1bc386 2026-11-09)` / `cargo 1.100.0 (3acc79c0c 2026-11-05)` (`rust-toolchain.toml`)
- **Host GPU / CUDA observation:** `NVIDIA GeForce RTX 3050 6GB Laptop GPU, 6144 MiB`; `nvcc` not installed (`cuda` Cargo feature not compiled/tested on this host).
- **Commands executed (all exit code 0):**
  - `cargo fmt --all -- --check`
  - `cargo check --workspace --locked`
  - `cargo clippy --workspace --all-targets --locked -- -D warnings`
  - `cargo test --workspace --locked` (30 unit tests passed, 0 failed, 0 ignored)
  - `cargo run -p rusted-app --locked -- --check-config`
- **Known limitations:**
  - `mistralrs = "0.8.1"` (latest crates.io release) does not include `GGUFArchitecture::Gemma4` or `GgufModelBuilder::with_mmproj_files`, and `RequestBuilder` does not forward `SamplingProfile::repeat_penalty` or `context_length`.
  - No local Gemma 4 Q4_K_M GGUF or BF16 mmproj weights are provisioned; all inference tests ran against `MockInferenceEngine` and missing-asset validation only.
  - Remote GitHub Actions CI has not yet run on M1 changes (uncommitted per review workflow).

## Blockers and risks

1. **M1 Blocker (`mistralrs 0.8.1`):** Pin a newer `mistralrs` release or commit (per ADR-0003) that supports `GGUFArchitecture::Gemma4` and `with_mmproj_files`, and wire `repeat_penalty` / `context_length`.
2. **M1 Hardware Validation:** Provision the exact HauhauCS Gemma 4 GGUF + BF16 mmproj outside Git, install CUDA toolkit if testing `--features cuda`, and record VRAM, context length, screenshot resolution, load time, TTFT, decode rate, image latency, and offline reload results in `docs/research/`.
3. The guest image, QMP configuration, screenshot capture method, and workspace transfer path need integration tests in M3–M5.

These are validation tasks, not invitations to choose a different architecture informally.

## Next milestone

**M0 — Rust workspace foundation**

Exit criteria are defined in `docs/ROADMAP.md`. No subsystem should be marked `Verified` without a test result and a recorded commit/environment.

## Update rules

- Update this file in the same pull request that changes a subsystem's implementation status.
- Include commit SHA, test command, result, and environment for each `Verified` status.
- Do not use subjective progress percentages.
- Keep milestone descriptions in `ROADMAP.md`; keep requirements in `REQUIREMENTS.md`.
