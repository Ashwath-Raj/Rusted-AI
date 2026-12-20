# RUSTED AI — Testing Strategy

**Purpose:** Define the evidence required before features are called implemented or verified.

## 1. Test levels

| Level | What it covers | Environment |
|---|---|---|
| Unit | Pure state transitions, schema validation, policy evaluation, path normalization, retry classification. | Fast local tests; no VM/model required. |
| Component | Inference adapter, SQLite repository, QMP client, workspace manifest, tool adapters. | Local fixtures or disposable service/VM. |
| Integration | Policy-to-tool dispatch, task persistence, guest command execution, screenshot round-trip, workspace staging/copy-back. | Local host and disposable Ubuntu guest. |
| Model smoke | Exact model load, text output, image input, structured tool proposal. | Target model files and recorded hardware. |
| End-to-end | User instruction through plan, approval, execution, observation, verification, and report. | Full local stack and disposable guest. |
| Security | Denial paths, host/guest boundary, prompt injection, path traversal, network controls, output limits. | Isolated test environment. |
| Performance | Load time, inference latency, memory, screenshot time, VM boot, tool latency. | Named, recorded hardware/software profile. |

## 2. Required test principles

- Test behavior at the boundary where it matters. Do not mock away the policy engine in a security test.
- Prefer deterministic fixtures for state machine and policy tests.
- Do not use model-generated output as the only expected test oracle. Use fixed expected schemas, visible screenshot markers, file hashes, or known final state.
- Use disposable VM overlays for integration tests. Never run destructive tests against a user's daily VM or host workspace.
- Tests that need a model must declare that requirement and be skippable only in local developer workflows; CI must still run all non-model tests.
- Record model revision, projector hash, mistral.rs version, CUDA features, driver, GPU, and sampling profile for model tests.
- Every flaky test must have an issue and failure analysis. Do not hide flakes through unbounded retries.

## 3. Minimum test gates by milestone

### M0

Formatting, Clippy with warnings denied, workspace tests, clean CI build.

### M1

Exact artifact load; text smoke; image smoke; malformed tool-call rejection; offline reload; memory/latency report.

### M2

Allowed/denied state transitions; invalid schema rejection; policy denial prevents dispatch; approval lifecycle; bounded retries; cancellation.

### M3

QMP lifecycle; no TCP QMP; guest management authentication; default egress denial; snapshot/reset; no shared host mount.

### M4

Guest-only shell; scoped filesystem; keyboard/mouse input; screenshot after action; output and timeout limits; browser UI interaction in guest.

### M5

Workspace staging and path traversal defense; safe diff/copy-back approval; local API binding; CSRF/Origin checks; persistence across restart.

### M6

Threat-model test suite; representative end-to-end workflows; recovery from guest/app failure; performance baseline; release checklist.

## 4. Evidence record

A test result used to mark a feature `Verified` must record:

- Requirement ID(s).
- Commit SHA.
- Test name and command.
- Pass/fail result.
- OS, kernel, hardware, and relevant dependency/runtime versions.
- Model and projector revisions/hashes for model tests.
- Any skipped tests or known limitations.

## 5. Benchmark protocol

- Separate cold-start/load time from warm inference.
- Report prompt processing and token generation separately.
- Measure image preprocessing and visual response separately from text-only inference.
- Record peak VRAM and system RAM.
- Use fixed prompts/images and a fixed sampling profile.
- Run enough repetitions to report median and spread; do not report a single best run as typical performance.
- Compare like-for-like hardware, runtime version, model revision, context length, and image resolution.

## Interrupting a guest boot

Run the following test on a Linux KVM host with QEMU, OpenSSH, the provisioned Ubuntu image and guest overlay. Run it alone because it sends real process signals to its test executable.

```sh
cargo test --locked -j1 -p rusted-app --lib interrupt_before_ssh_ready -- --ignored --nocapture --test-threads=1
```

The test uses three disposable snapshots, a restricted user network and a private QMP socket. A loopback listener holds the OpenSSH probe before authentication without using guest credentials. For each of SIGINT, SIGTERM and SIGHUP the test requires a live QEMU PID and a connected QMP session before interruption, then checks that the PID, socket and ephemeral directory disappear and the SSH connection closes. It reuses the same paths for the next boot. The default supervisor tests cover cancellation before QMP negotiation and refusal of an occupied socket.

## Guest file acceptance

Use one runtime with a disposable snapshot and its own database, QMP socket and artifact directory. Provision the private TAP, pinned SSH identity and guest agent first. The model directory must contain the E2B GGUF, matching BF16 projector and local metadata paths specified by the runtime config. Under `[vm]` set `snapshot_mode = true`, `network_egress_enabled = false` and `require_guest_write_approval = true`. Use a fresh relative filename on every run.

1. Start the application as described in the [README](../../README.md). Submit the entire following line through the Control Room, including both pairs of backticks. Replace the filename with an unused one.

       Create guest file `proof-UNIQUE.txt` with exact contents `RUSTED_AI_AGENT_EXECUTION_VERIFIED`. Read it back and verify.

2. Inspect the proposed operation, path and contents. Verify no write was dispatched while awaiting approval. Approve the matching request through the Control Room. In a separate negative test, reject it and verify that no write was dispatched.
3. Inspect the task and its ordered audit events. Check the native assistant calls, matching tool results, approval decision, read-back proof with both call IDs, final inference and terminal state. Check the guest bytes independently before shutting down the snapshot. Restart with the same SQLite path and retrieve the task again.
4. Treat missing live evidence as incomplete. The ignored service test stops at a human review gate. It never approves on behalf of a reviewer.

For independent model diagnostics export RUSTED_MODEL_PATH, RUSTED_MMPROJ_PATH and RUSTED_TOKENIZER_DIR to the same three paths as the app, then run the smoke suite. Use the CUDA feature only with a compatible installed toolkit. Run builds and inference separately on memory-constrained machines.

```bash
cargo test --release --locked -j1 -p rusted-inference --test gemma4_smoke -- --ignored --test-threads=1 --nocapture
cargo test --release --locked -j1 -p rusted-inference --features cuda --test gemma4_smoke -- --ignored --test-threads=1 --nocapture
```

Set `logging.filter` to `"info,rusted_inference=debug"` in a private test profile for request preparation, prefill, decoding, latency and token counts. Use the text stream smoke for first visible output. Non-streaming total latency includes prefill and decoding.
