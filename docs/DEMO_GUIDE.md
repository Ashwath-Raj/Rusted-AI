# RUSTED AI — Reproducible Autonomous Computer-Use Demo Guide

This guide documents how to run the **RUSTED AI** local-first autonomous computer-operator prototype, including the offline verification suite and the live isolated-VM browser image-search benchmark.

---

## 1. Architecture & Security Guarantees

- **100% Rust first-party application logic** (`ADR-0001`).
- **Single local neural model** (`ADR-0002`): `google/gemma-4-E2B-it` (`gemma-4-E2B-it-Q4_K_M.gguf` + `mmproj-gemma-4-E2B-it-BF16.gguf`) executed in-process via embedded `mistral.rs` (`ADR-0003`, no Ollama or HTTP inference server).
- **Isolated Ubuntu Desktop VM** (`ADR-0004`): QEMU/KVM guest managed over a Unix-domain QMP socket and private SSH transport (`169.254.42.1/30` <-> `169.254.42.2/30` on `rustedtap0`). Live desktop updates in the Control Room are driven by `rusted-display-observer` using pure-Rust X11 DAMAGE + RandR events (`DISPLAY=:0`) over a single authenticated SSH stream — no periodic screenshot polling.
- **Rolling 100 MiB Control Room Screenshot Buffer**: Live desktop captures are retained in a byte-bounded in-memory ring buffer (`100 MiB` default, configurable via `control_room.max_screenshot_buffer_bytes`) with consecutive-frame deduplication, oldest-first eviction, and automatic clearing on VM shutdown/offline. The Control Room and detached VM window support auto-follow live updates, **Pause Live** / **Resume Live**, and **Clear**.
- **Default-denied network egress** (`ADR-0005`): Guest internet access is `NetworkEgressState::Disabled` by default. Proposing `guest_browser_search_images` pauses the task in `AwaitingApproval` (`RiskTier::High`, requiring `Capability::GuestNetworkEgress`). Only explicit human approval in the Control Room enables task-scoped egress, and `TaskEgressScopeGuard` revokes egress back to `Disabled` when the task completes, fails, or is cancelled.
- **Structured Guest Browser Runtime**: `guest_browser_search_images` runs through the typed `BrowserRuntime` abstraction (`VmBrowserRuntime`), which fails explicitly on launch errors, DNS/network errors, HTTP server errors, or missing candidate links (when using `agent-browser` structured automation), and treats all webpage text as untrusted data (`ADR-0006`).
- **Untrusted model & webpage text** (`ADR-0006`): Model proposals and webpage contents cannot bypass `rusted-policy` or execute host commands.

---

## 2. Offline Verification (No GPU or TAP Required)

Run the full workspace formatting, type-checking, Clippy, unit, policy, and end-to-end integration tests:

```bash
cargo fmt --all -- --check
cargo check --workspace --all-targets --locked -j1
cargo clippy --workspace --all-targets --locked -j1 -- -D warnings
cargo test --workspace --locked -j1
```

Key autonomous browser-search tests included in the suite:
- `rusted_tools::tests::browser_search_url_builder_encodes_queries_and_validates_bounds`
- `rusted_tools::browser::tests::browser_runtime_failures_and_structured_candidates_are_enforced`
- `rusted_vm::display_observer::tests::coalesces_rapid_damage_bursts_without_polling`
- `rusted_vm::guest::tests::display_observer_subscription_cancels_on_drop`
- `rusted_policy::tests::policy_gates_guest_browser_search_images_behind_explicit_approval`
- `rusted_app` `e2e_workflows::e2e_11_browser_image_search_approval_vision_and_egress_revocation`
- `rusted_app` `e2e_workflows::e2e_12_browser_search_rejection_and_prompt_injection_isolation`

---

## 3. Prerequisites for the Live VM + Gemma 4 Benchmark

1. **Local Gemma 4 E2B-it assets** (stored outside Git under `$HOME/models/gemma4-e2b/`):
   - `gemma-4-E2B-it-Q4_K_M.gguf`
   - `mmproj-gemma-4-E2B-it-BF16.gguf`
   - `metadata/` (`config.json`, `tokenizer.json`, `tokenizer_config.json`, `processor_config.json`, `chat_template.jinja`, `generation_config.json`)
2. **Provisioned QEMU/KVM Ubuntu Desktop guest** under `state/vm-runtime/` with `firefox` and `xwd` installed inside the guest (`DISPLAY=:0`).
3. **Host TAP interface (`rustedtap0`)** and nftables NAT/forwarding configured for `169.254.42.0/30`.
   - Verify before launch:
     ```bash
     ip link show rustedtap0
     ```
4. **NVIDIA GPU + CUDA 13.1 (`sm_86`)** (recommended for interactive inference speed):
   - Verify driver communication before launching with CUDA:
     ```bash
     nvidia-smi
     ```
   - Build with `--features cuda` using CUDA 13.1 when the NVIDIA driver is active (`docs/research/MODEL_COMPATIBILITY.md`).

---

## 4. Running the Live Control Room & Benchmark

1. Point `RUSTED_AI_CONFIG` to your runtime TOML configuration (referencing `state/vm-runtime/` and `$HOME/models/gemma4-e2b/`):

   ```bash
   export RUSTED_AI_CONFIG=/tmp/rusted_live_ui/runtime.toml
   cargo run -p rusted-app --locked
   ```

2. The native Tao/Wry Control Room window opens (bound locally to `http://127.0.0.1:8484` with loopback-only enforcement, HttpOnly session cookie, and CSRF token).

3. Submit the benchmark prompt in the task composer:

   > Open the browser in your isolated Ubuntu desktop. Search for photographs showing honeybees on a violet or purple flower, with a clearly visible red background. Inspect the image-search results, open the best matching image at a useful size, visually verify that it contains the requested subject and background, and report the source page and image URL.

4. **Observe & Approve:**
   - The orchestrator runs Gemma 4 with `enable_thinking = Some(false)` and `allowed_tool_definitions()` including `guest_browser_search_images`.
   - When Gemma proposes `guest_browser_search_images`, `rusted-policy` halts execution in `AwaitingApproval` (`GuestNetworkEgress`).
   - Click **Approve** in the Control Room approval panel.
   - `ComposedTaskService` enables task-scoped guest egress, launches `firefox` inside the guest on `:0`, captures a post-launch XWD/PNG screenshot artifact, and feeds that screenshot into the next Gemma 4 multimodal turn (`InferenceMessage::with_images`).
   - Upon task completion (or cancellation/failure), `TaskEgressScopeGuard` automatically revokes guest egress back to `NetworkEgressState::Disabled`.

5. **Inspect Evidence:**
   - Review the captured screenshots, tool invocations, audit trail, and final verified answer in the Control Room UI and SQLite persistence (`state/`).
