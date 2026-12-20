# Control Room and CUDA acceptance · 2026-12-20

## Scope

M1, M3, M5 and M6. FR-004 through FR-009, FR-012, FR-014, NFR-005 and NFR-012. Host Ubuntu, GeForce RTX 3050 Laptop GPU with 6144 MiB VRAM. Local checkpoint f36540b. No model, guest image or original guest configuration was replaced.

## Operator views checked

- The running CPU console displayed task `task-1797754975-1`, its final response and the three inference runs. Trace → Developer Details exposed approval, both tool outcomes and the exact byte match. The Logs tab showed model load in 20771 ms. A fresh QMP capture showed the XFCE desktop at 1280 × 800. An older idle guest displayed “Display output is not active”. Capture and authenticated guest readiness are separate from desktop activity.
- A fresh link to the task previously returned a JSON 401. The revised HTML page established a strict local session, and Open task showed the persisted objective, completed status, resolved approval and audit. The API regression test verifies an unauthenticated JSON read still returns 401 without a session cookie.
- With the guest disconnected, a separate console opened a copy of the closed CPU database on port 18487. Settings showed 18487, system health showed degraded, inference showed Not loaded and the VM showed Offline. The event connection indicator was subsequently renamed to distinguish stream connectivity from service health.
- Before the layout fix the Telemetry tab produced an empty panel at 390 and 1024 pixels. At 390 × 820 the revised header wrapped without overlap and telemetry showed host measurements. At 1024 × 768 switching between Activity and Telemetry preserved the three panes. At 1440 × 900 the desktop had no horizontal overflow and Trace was selectable. Browser error logs were empty during this check.

## Quality checks

```bash
cargo fmt --all -- --check
git diff --check
cargo clippy --workspace --all-targets --locked -j1 -- -D warnings
cargo test --workspace --locked -j1 --no-fail-fast
```

All four passed. The workspace suite reported 207 passed, zero failed and 12 ignored. Cargo warned of future incompatibility in proc-macro-error2 2.0.1.

## CUDA release procedure

```bash
export CUDA_HOME=/usr/local/cuda-13.1 CUDA_ROOT=/usr/local/cuda-13.1 CUDA_PATH=/usr/local/cuda-13.1
export PATH="$CUDA_HOME/bin:$PATH" LD_LIBRARY_PATH="$CUDA_HOME/lib64:${LD_LIBRARY_PATH:-}"
cargo build --release --locked -j1 -p rusted-app --features cuda
bin="$PWD/target/release/rusted-app"
"$bin" --config "$RUSTED_AI_CONFIG" --check-config
HF_HUB_OFFLINE=1 RAYON_NUM_THREADS=6 "$bin" --config "$RUSTED_AI_CONFIG" --headless
```

Use the provisioned guest profile with backend set to cuda, context 2048, snapshot mode enabled, egress disabled and guest write review enabled. Run from an ordinary unprivileged terminal with access to the installed firewall helper. Only one supervisor can own this guest TAP. Follow the [file acceptance procedure](engineering/TESTING_STRATEGY.md#guest-file-acceptance) with a fresh relative path.

## Live CUDA negative control

The release built with driver 595.112.07 and toolkit 13.1. The combined profile passed configuration validation with backend Cuda, port 18485 and egress disabled. The launch from the restricted terminal failed before QEMU at the installed deny helper with NoNewPrivs. No firewall checks were disabled.

For the independent review check, a separate working directory on port 18487 used the same CUDA model configuration and an unprovisioned VM runtime. The browser showed the guest offline throughout. The operator interface submitted the following objective with Run.

> Create guest file `review-cuda-7a52.txt` with exact contents `RUSTED_AI_AGENT_EXECUTION_VERIFIED`. Read it back and verify.

Task `task-1797756817-1` went from planning to awaiting_approval without a page reload. The app reported 13480 ms for model load, 188 prompt tokens, 42 output tokens and 2606 ms for the turn (16.1 output tokens/s including prefill). Time to first token was unset. One-second nvidia-smi samples for the application PID peaked at 4278 MiB. The runtime logged mixed placement.

```text
Layers 0-17: cuda[0] (6 GB)
Layers 18-34: cpu (15 GB)
```

The 390 × 844 review panel displayed the medium risk, guest_fs_write, reason, path, exact contents and expiry. At 1440 × 900 the open telemetry pane showed CUDA, context 2048 and the measured duration. Using Reject in the browser recorded rejection, changed the task to cancelled and removed the pending controls. Nine audit events included a model request, response, policy evaluation and approval decision with no tool execution. The parallel SSE capture received 23 control_room_event messages. This run exercised rejection only. The rejection confirmation wording and pending badge color were corrected after this check.

The rebuilt release at ed78677 reopened the cancelled task after restart. A second real proposal, `task-1797756994-1`, displayed the warning badge, matching arguments for `review-cuda-bc81.txt` and the corrected rejection message. Fresh API reads confirmed both cancellations, rejected decisions and zero tool executions. All eight UI tests and strict workspace Clippy passed again. The separate review process shut down cleanly.
