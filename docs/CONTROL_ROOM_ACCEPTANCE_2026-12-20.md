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

## Combined CUDA and QEMU acceptance — passed

On December 20 the operator launched the checked release from a normal Ubuntu terminal. The only change in the copy of guest.toml was the backend selection. The executable was built from `ed786776f0c31b393c13755e197dbb67ef471675` with SHA-256 `75a86554559d87692172b2e8ebc3677d390d0561009e1920829be7c8c06784e2`. The Control Room listened at 127.0.0.1:18485. KVM, rustedtap0, snapshot mode, disabled egress and mandatory review were in effect. QMP took 224 ms, authenticated SSH readiness 135407 ms and runtime initialization 135928 ms. No external connectivity probe was performed.

In the browser, click Run with this objective, substituting a fresh file name on subsequent runs.

> Create guest file `cuda-proof-1797757101.txt` with exact contents `RUSTED_AI_AGENT_EXECUTION_VERIFIED`. Read it back and verify.

The console displayed the previous CPU task and the live XFCE desktop. During task `task-1797757243-1` it showed the CUDA backend, context 2048, the medium-risk review, exact arguments and expiry. The operator approved this specific write in chat. The browser Approve control was clicked once. No other action was approved.

| Sequence | Evidence |
|---|---|
| 1–8 | Creation, first inference, validation, policy review and awaiting_approval. Zero dispatched tools at review. |
| 9–15 | SQLite recorded approved for guest_fs_write step-1. Event 11 recorded successful dispatch. Event 14 acknowledged 34 bytes. |
| 16–25 | The next request included the linked write result. The model proposed guest_fs_read, policy authorized it and the guest returned 34 bytes. |
| 26–29 | exact_byte_match was true for the requested path and both call IDs. The third turn included the linked read result. Completion followed verification. |

The model reported “The content of the file `cuda-proof-1797757101.txt` is: `RUSTED_AI_AGENT_EXECUTION_VERIFIED`”. The completed Chat, Plan observation, Trace approval, tool outcomes and exact-match record were visible in the browser. Health reported healthy with both inference and VM ready, zero pending approvals. A separate pinned SSH guest-agent read (correlation 55, maximum 64 bytes) matched all 34 bytes. The file lives in the disposable snapshot.

The model loaded in 11628 ms. Gemma 4 E2B Q4_K_M placed layers 0–17 on CUDA and 18–34 on CPU. One-second NVIDIA process samples peaked at 4342 MiB. No separate TTFT or decode-only rate was emitted.

| Turn | Prompt tokens | Output tokens | Full turn ms | Output tokens/s including prefill |
|---|---:|---:|---:|---:|
| Write | 194 | 48 | 3253 | 14.8 |
| Read | 331 | 30 | 2290 | 13.1 |
| Final | 443 | 41 | 2917 | 14.1 |

A fresh authenticated task-detail read returned 29 ordered events. The SSE subscription on /ui/api/events received all 29 audit_event_appended payloads under control_room_event in sequence. An independent read-only SQLite query confirmed the decision, arguments, approval-before-dispatch ordering and final proof while the app was running.

```sql
SELECT state FROM tasks WHERE task_id='task-1797757243-1';
SELECT decision, tool_name, arguments_json FROM approvals WHERE task_id='task-1797757243-1';
SELECT sequence, kind, state FROM task_audit_events
WHERE task_id='task-1797757243-1' ORDER BY sequence;
```

The test concerns the reviewed guest file flow. It does not establish general autonomous task reliability. During setup, interrupting an earlier CPU launch before SSH readiness left its QEMU child running. The test operator closed that disposable VM through its private QMP socket before launching CUDA.

## Interrupted boot and read-only regression

The fixed startup path passed **15 out of 15** interrupted KVM boots. Each of five runs reused one private socket and ephemeral directory for SIGINT, SIGTERM and SIGHUP. The application boot code started a real disposable Ubuntu snapshot and negotiated QMP. The test waited for the OpenSSH protocol banner on a loopback listener that withheld its greeting, then signalled the test process. All 15 PIDs disappeared, the probe reached EOF, the supervisor reported stopped and the paths were clear. Measured cleanup took 3–42 ms rounded to the nearest millisecond. Only the original live CUDA guest remained. See the [reproduction command](engineering/TESTING_STRATEGY.md#interrupting-a-guest-boot).

The rebuilt CUDA executable passed configuration validation. With a separate VM-offline profile, all three signals stopped the headless server with exit code zero and released the same loopback port. The native desktop smoke reached the Control Room, detached, resized and restored the VM window, and shut down cleanly.

The original CUDA session remained running. In task `task-1797758435-2` the model answered “unknown” despite the correct 34 bytes in the tool result. Explicitly naming `observed_state` in task `task-1797758456-3` returned the correct text. An independent pinned SSH read confirmed the bytes. The tool description now identifies that field as untrusted file text.

To test the revised code with the original failing request, a temporary Rust harness ran the rebuilt application runtime with embedded CPU inference, a separate SQLite database and a transport limited to reading the existing proof file through the real pinned guest agent. The Control Room accepted task `task-1797758748-1`. SQLite recorded policy authorization, one successful read, verification, a second model turn and completion in 16 events. The final answer was exactly `RUSTED_AI_AGENT_EXECUTION_VERIFIED`. No additional guest write was requested or approved.

The original TAP and QMP session stayed with the running CUDA process. The restricted test process cannot invoke the privileged egress helper. These checks exercise the revised boot path, release interfaces and live read separately. A cold start of the rebuilt CUDA executable with the production TAP was not exercised.
