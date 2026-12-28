# RUSTED AI — Reproducible Autonomous Computer-Use Demo Guide

> This is a development benchmark for a preconfigured workstation. For the 1.0.0 CPU release follow [setup.md](../setup.md). Keep persistent network egress disabled. The [operator guide](operations/OPERATOR_GUIDE_AND_RELEASE_CHECKLIST.md) describes the task-scoped network profile.

> For the current Projects preview, use the [local workflow](../PROJECTS.md) and [source build](../setup.md#build-from-source). The prototype commands and model policy below describe the older demo environment. The recorded laptop driver could not load the PTX produced by CUDA 13.4. Verify the toolkit and driver together using `--check-model`. See the [GPU test notes](V2_MODEL_TRIALS.md).

This guide documents how to run the **RUSTED AI** local-first autonomous computer-operator prototype, including the offline verification suite and the live isolated-VM browser image-search benchmark.

---

## 1. Architecture & Security Guarantees

- **100% Rust first-party application logic** (`ADR-0001`).
- **Single local neural model** (`ADR-0002`): `google/gemma-4-E2B-it` (`gemma-4-E2B-it-Q4_K_M.gguf` + `mmproj-gemma-4-E2B-it-BF16.gguf`) executed in-process via embedded `mistral.rs` (`ADR-0003`, no Ollama or HTTP inference server).
- **Isolated Ubuntu Desktop VM** (`ADR-0004`): QEMU/KVM guest managed over a Unix-domain QMP socket and private SSH transport (`169.254.42.1/30` <-> `169.254.42.2/30` on `rustedtap0`) with loopback VNC display (`127.0.0.1:5900`) and QEMU `qemu-vdagent` virtio-serial clipboard support (`clipboard=on,mouse=off` paired with guest `spice-vdagent`). Live desktop updates in the Control Room are driven by a single long-lived async Tokio 5-second QMP screenshot scheduler (`interval(5s)`, single-flight serialized with manual and task-tool QMP captures).
- **100-Frame Rolling Control Room Screenshot History**: Automatic and manual desktop captures are retained in a rolling in-memory ring buffer (`100` entries primary retention ceiling, `512 MiB` secondary byte safety ceiling, newest at index `0`, oldest evicted once capacity is reached, cleared only on VM offline/shutdown, and never persisted as task artifacts). The Control Room displays a `"Next screenshot in Ns"` countdown, live-follow toggle, **Pause Live** / **Resume Live**, and **Clear**.
- **Prototype Continuous Guest Internet vs. Release Policy**: When `vm.network_egress_enabled = true` (as in `state/vm-runtime/e2b-demo.toml`), `ApplicationRuntime` enables continuous unrestricted host egress (`rusted-ai-egress-ctl allow`) at startup, sets `NetworkEgressState::Enabled { profile_id: "prototype-unrestricted" }`, authorizes `GuestNetworkEgress` tools without repeated approvals or task-end revocation, and still enforces explicit human approval for other high-risk actions (such as `workspace_copy_back`). When `vm.network_egress_enabled = false`, `rusted-policy` preserves default-denied `AwaitingApproval` gating and task-scoped revocation (`ADR-0005`).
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
- `rusted_vm::supervisor::tests::supervisor_verifies_qemu_vdagent_clipboard_support_and_fails_when_unsupported`
- `rusted_vm::config::tests::vnc_clipboard_adds_qemu_vdagent_and_preserves_isolation`
- `rusted_policy::tests::policy_gates_guest_browser_search_images_behind_explicit_approval`
- `rusted_policy::tests::persistent_network_egress_authorizes_network_tools_without_weakening_copy_back`
- `rusted_app` `orchestrator::tests::screenshot_ring_buffer_retains_100_evicts_101st_and_accounts_bytes`
- `rusted_app` `orchestrator::tests::scheduler_captures_without_overlap_recovers_from_failure_and_clears_on_vm_offline`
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
4. **NVIDIA GPU + CUDA (`sm_86`)** (recommended for interactive inference speed):
   - Verify driver communication before launching with CUDA:
     ```bash
     nvidia-smi
     ```
   - Build with `--features cuda` using CUDA 13.4+ (`CUDA_HOME=/usr/local/cuda-13.4 CUDARC_CUDA_VERSION=13040` on this workstation; see `docs/research/MODEL_COMPATIBILITY.md`).

---

## 4. Running the Live Control Room & Benchmark

1. Point `RUSTED_AI_CONFIG` to `state/vm-runtime/e2b-demo.toml` (referencing `state/vm-runtime/` and `$HOME/models/gemma4-e2b/`, with `network_egress_enabled = true`, `snapshot_mode = true`, and 5-second automatic QMP screenshot capture):

   ```bash
   export RUSTED_AI_CONFIG=state/vm-runtime/e2b-demo.toml
   CUDA_HOME=/usr/local/cuda-13.4 CUDARC_CUDA_VERSION=13040 cargo run --release -p rusted-app --features cuda --locked
   ```

2. The native Tao/Wry Control Room window opens (bound locally to `http://127.0.0.1:8484` with loopback-only enforcement, HttpOnly session cookie, and CSRF token). You can also connect TigerVNC (`vncviewer 127.0.0.1:5900`) to test bidirectional host <-> guest clipboard via `qemu-vdagent` and `spice-vdagent`.

3. Submit the benchmark prompt in the task composer:

   > Open the browser in your isolated Ubuntu desktop. Search for photographs showing honeybees on a violet or purple flower, with a clearly visible red background. Inspect the image-search results, open the best matching image at a useful size, visually verify that it contains the requested subject and background, and report the source page and image URL.

4. **Observe Automatic Capture & Browser Execution:**
   - The Control Room's `"Next screenshot in 5s"` countdown ticks continuously, updating the 100-frame horizontal thumbnail strip as QMP screenshots arrive.
   - The orchestrator runs Gemma 4 with `enable_thinking = Some(false)` and `allowed_tool_definitions()` including `guest_browser_search_images`.
   - With `network_egress_enabled = true` (prototype mode), `ComposedTaskService` enables continuous unrestricted egress (`prototype-unrestricted`) at startup and authorizes `guest_browser_search_images` without repeated approval prompts or task-end revocation, launching Firefox inside the guest on `:0`, capturing post-launch QMP PNG screenshots, and feeding them into Gemma 4 multimodal inspection turns (`InferenceMessage::with_images`).

5. **Run Automated Live E2B MVP Acceptance Test:**
   ```bash
   CUDA_HOME=/usr/local/cuda-13.4 CUDARC_CUDA_VERSION=13040 \
     RUSTED_AI_CONFIG=state/vm-runtime/e2b-demo.toml \
     cargo test --release -p rusted-app --features cuda --test live_mvp_acceptance --locked -- --ignored --nocapture
   ```
