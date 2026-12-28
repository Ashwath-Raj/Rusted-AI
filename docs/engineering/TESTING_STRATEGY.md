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

Run `rusted-app --config <profile> --check-model` on the built binary before a hardware session. It uses the application’s own profile, runtime, manifest and resource checks. A successful result proves model and projector loading only. It does not exercise generation, guest startup or Control Room dispatch. A clean preview with no weights must return a nonzero exit and keep project storage unopened.

For independent model diagnostics export RUSTED_MODEL_PATH, RUSTED_MMPROJ_PATH and RUSTED_TOKENIZER_DIR to the same three paths as the app, then run the smoke suite. Use the CUDA feature only with a compatible installed toolkit. Run builds and inference separately on memory-constrained machines.

```bash
cargo test --release --locked -j1 -p rusted-inference --test gemma4_smoke -- --ignored --test-threads=1 --nocapture
cargo test --release --locked -j1 -p rusted-inference --features cuda --test gemma4_smoke -- --ignored --test-threads=1 --nocapture
```

Set `logging.filter` to `"info,rusted_inference=debug"` in a private test profile for request preparation, prefill, decoding, latency and token counts. Use the text stream smoke for first visible output. Non-streaming total latency includes prefill and decoding.

## Engineering project checks

Run these from the repository root with the pinned toolchain and lockfile. Use a private test directory outside production data. Avoid simultaneous GPU inference, QEMU and large SDK builds on a 16 GiB machine.

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -j1 -- -D warnings
cargo test --workspace --locked -j1
sh scripts/test-project-git.sh
sh scripts/test-project-disk.sh
sh scripts/test-project-egress.sh
```

The Git script creates scratch repositories in a private temporary home, uses Git as a test oracle and checks for unchanged status. The disk test mounts a small tmpfs inside a private namespace. The egress test creates test interfaces and firewall rules in isolated namespaces, with no route to the internet. If kernel settings prevent a namespace test, keep it unverified. Never run its body in the live host namespace.

The optional speech feature requires a verified `SHERPA_ONNX_LIB_DIR`. Repeat Clippy and workspace tests with `--features rusted-app/speech`. See [measured model trials](../V2_MODEL_TRIALS.md) for separate ignored inference and speech runs. Strict quality probes are expected to fail on mismatches. Do not lower thresholds to pass CI.

### Repeated model release

With the pinned CUDA build, `RUSTED_BENCH_ROOT` must contain the exact `gemma4-e2b` directory described in [model trials](../V2_MODEL_TRIALS.md). Run `cargo test --locked --release -p rusted-inference --lib --features cuda -j1 -- loc_004_release_and_reload_on_one_device --ignored --test-threads=1 --nocapture` with no other model active and networking disabled. The ignored test runs a fixed offline request five times in one process by default. Set `RUSTED_RELOAD_ROUNDS=12` for the longer run. Match the laptop profile with `MALLOC_ARENA_MAX=2 MALLOC_TRIM_THRESHOLD_=131072 MALLOC_MMAP_THRESHOLD_=131072`. It checks exclusive ownership before each release, compares the tokenizer measurement with the actual input usage, verifies the text reply and requires the normal headroom tests to pass after each cycle. Use separate runs for allocator comparisons and record the launcher settings, per-cycle release times, peak RSS and free device memory. A successful first unload alone does not validate repeated use.

### Vision and context checks

Set `RUSTED_MODEL_PATH`, `RUSTED_TOKENIZER_DIR` and `RUSTED_MMPROJ_PATH` to the approved baseline. Verify both synthetic captures against the [image hashes](../V2_MODEL_TRIALS.md#vision-probes) before comparing measurements. Set `RUSTED_GROUNDING_DIR` to their private directory and `RUSTED_GPU_LAYERS=9` for the laptop profile. Build with `cargo test --locked --release -p rusted-inference --features cuda --test project_vision --no-run -j1`. Run each ignored test separately with networking disabled, `--ignored --exact --test-threads=1 --nocapture` and one of the following names.

- `guest_visual_grounding` uses the original eight questions.
- `guest_visual_guidance` adds scope instructions to the same questions.
- `guest_visual_attention` keeps those checks and adds eight tests of presence, absence, text on the page and unknown outcomes. Grade the original set separately. The text measurement through the SDK must leave room for the actual image input inside the reserved budget.

The test reports case identities, counts, exact matches and latency. Do not record raw private screenshots or model answers. In a separate Projects run, use a long synthetic dossier and a short objective. Confirm that **Model and runtime** records the reduced context and input usage. Then submit a required objective too long to accommodate. Verify an actionable blocked state, no new suggestion and an unchanged checkpoint.

### Disposable desktop integration

The [project guest tests](../../crates/rusted-app/src/orchestrator/tests/projects/guest.rs) are ignored in ordinary CI. Run one at a time in a dedicated network namespace with a private `rustedtap0` management interface, no default route and a throwaway QEMU overlay. Use a provisioned unprivileged desktop account, a pinned SSH host key and a separate key pair. Keep the browser, desktop bus and command helper in the test guest. Never install test fixtures in a normal installation.

1. Build the Rust guest helper, the `rusted-guest-agent` binary tests and the application library tests. Use `cargo test --locked -p rusted-vm --bin rusted-guest-agent --no-run` and `cargo test --locked --workspace --lib -j1 --no-run`. Copy the guest executable and guest test binary into the disposable overlay. Retain the host app test binary on the host.
2. Set `RUSTED_V2_TEST_SSH_DIR` to a private directory with `id_ed25519` and `known_hosts`. The normal guest round trip uses the installed guest helper. The isolated fixture suite uses `RUSTED_V2_TEST_ACCOUNT=tester`, the non-admin `tester` account, `/usr/local/bin/v2-test-ssh` for the ordinary helper and `/usr/local/bin/v2-test-fixture` for the test-only envelope. Both run as the desktop user with the same `HOME`, `DISPLAY`, `XDG_RUNTIME_DIR` and private `RUSTED_GUEST_WORKSPACE_ROOT`.
3. For the graphical control check, run the guest test binary with `--ignored --exact website::tests::visible_fixture --nocapture` in the test desktop, with `RUSTED_V2_GUEST_FIXTURE` unset. This serves an ephemeral loopback form. Verify that the signed-out, challenged, offline, changed-control, spoofed-account and refusal variants prevent inappropriate actions.
4. For a website integration run, use `RUSTED_V2_GUEST_FIXTURE=isolated-loopback` only inside the test guest. The fixture envelope invokes the guest test binary with `--ignored --exact website::tests::fixture_envelope --nocapture --format terse` and returns only the single JSON protocol envelope. Start a fresh `website::tests::fixture::local_engineering_site` ignored test with the same environment for each host test. It serves guest loopback on port 38641 for up to five minutes. Production binaries have no URL mapping to this test server.
5. Run the host test binary with `--ignored --test-threads=1 --nocapture` and a single test name from the [matrix](../V2_ACCEPTANCE.md). For the portfolio test, set `RUSTED_GROUNDING_DIR` to a private directory containing an innocuous `proof.png` screenshot of the guest example. For `web_fixture_reopen_known_chat_after_browser_exit`, close the isolated test browser immediately when the test server logs its first POST. Confirm that the window is gone before the host test restarts its runtime. Do not close an operator's browser. Check for one POST, a new browser process on the original conversation and one archive request. A fixture firewall counts grants and revocations without routing traffic. Run the separate packet-level test for the actual host helper.
6. Inspect the final state, command receipts, screenshot identity and server submission counts. Power down and discard the overlay. Keep the exported report private. A loopback page does not establish live account access.

#### Exercise the project form and approvals

For the signed-out case, start the isolated `local_engineering_site` test process with `RUSTED_V2_SITE_ACCESS=signed-out`. Run `web_fixture_signed_out_two_turn_repair` on the host. The test page presents a list of labelled turns and a synthetic temporary address. Confirm that the saved project contains only a digest. Repeat with `RUSTED_V2_SITE_ACCESS=signed-out-root` and `web_fixture_signed_out_homepage_repair` to exercise a conversation that stays at the root. Both the user and assistant digests must match on the follow-up, with only two submissions, a failed check, a reviewed fix, a passing check and three checkpoints. The guest test binary's `visible_fixture` also exercises hidden login controls, mandatory sign-in, account mismatch and a changed response. No external connection is needed. Unset the flag and start a new isolated website for the account fixture.

Set `RUSTED_V2_SITE_ACCESS=signed-out-text` for a guest site without an upload control or download links. Start a fresh fixture for each test. Run `web_fixture_signed_out_text_only_repair` to compare the exported source to a fixed multilingual sample, including literal markup. Expect two POSTs and no downloads. Run `web_fixture_signed_out_reconcile_text_without_resending` to cancel, restart, observe the interrupted turn and inspect the resulting local archive. Expect one POST and one byte charge across repeated inspections. Neither test needs a public network route.

Run `web_fixture_control_room` with `--ignored --nocapture` in that isolated namespace after starting a fresh engineering site. Open its printed loopback URL in a test browser in the same namespace. The listener and temporary project expire after 270 seconds. All instructions here use synthetic fixture identities.

1. Create **Studio**. Ask for a second line in `notes.txt`. Add the conditions `contains notes.txt | line two` and `output Passed offline` on separate lines. Attach a short `brief.md` and an unselected file. Choose **ChatGPT web**, account **Atlas**, a fresh profile and no URL. Select **make test**.
2. Open **Prepare prompt** and select only the brief. Review and approve the message, then review the ZIP and approve the checkpoint. Run checks. The site claims success. The command reports a missing line.
3. In the repair review, open **Change instructions or attachments**. Select the last accepted diff, update the review, verify the new selection, then approve. Review the patch, approve the change and run checks again.
4. Inspect both receipts, download the source and summary and compare them with the two conditions. Start a new **Local** objective on the verified project. The test now stops the listener and checks the recorded approvals' effects, artifacts, conversation, command exits, checkpoints and retained objective.

Run `sys_011_guest_build_enospc_preserves_checkpoint_after_restart` in the same disposable guest with Make, coreutils and the packaged helper. It checks the 128 MiB private `/tmp` mount before issuing two bounded writes inside a Make test. Expect one failed receipt, no second command and identical source after restart. It does not fill the guest disk or a host folder.

For the process interruption case, run only `sys_004_terminate_controller_during_guest_make`. It launches a child copy of the Rust test executable in a new temporary directory. The child creates a synthetic project, approves the fixture and runs a delayed Make target in the isolated guest. The parent reads the first guest marker, kills that child, then opens the original SQLite database. Inspecting a running command must never start another one. The original receipt and the guest ledger can confirm execution, but only a separate verification can certify the objective.

### Offline checks with the full desktop

In the isolated desktop above, use `RUSTED_V2_TEST_ACCOUNT=tester`. Keep the host namespace and guest disconnected from the internet. Run the cases one at a time.

- For `dev_006_dev_018_guest_locked_build`, provision Cargo, rustc, rustfmt, Clippy and GCC in the guest. The fixture envelope can use the same binary as `v2-test-ssh` for this exercise. The synthetic Cargo project has no registry dependencies. A counting firewall records one lease. Check that the same lockfile digest survives fetch and that the format check, lint, build, test and run all have separate bounded receipts. The application must also observe the generated text file.
- For `loc_001_003_005_guest_preview_with_local_inference`, set `RUSTED_V2_TEST_PROFILE` to an absolute TOML profile with the pinned Gemma files. Build the application library test with the backend selected in the profile. Close other model processes. The test uses the real model, a disposable project, the ordinary guest helper and two different rendered pages. Neither station name appears in the prompt, textual findings or filenames. The guest's visible labels must match each page before the model is asked about it. Each answer must refer to its own screenshot, include both the station and the button label, and leave the checkpoint and independent report unchanged. Review both answers and the load measurements even if the model misses a label.

### UI and packaging

Exercise keyboard navigation and zoom, narrow phones through wide desktops, a clean start, pending and superseded approvals, completed and failed evidence, draft transcription, private corrections, takeover and repeated application starts. Check for page-level overflow, accessible names, focus visibility and appropriate live state. Use an independent accessibility scan of the rendered HTML. Automated scans do not replace a screen reader or manual review.

Use `CARGO_BUILD_JOBS=1 scripts/package-linux.sh --preview` to stage a separate source preview in `dist/projects-preview`. The preview has its own archive name, local instructions and checksum. It skips the GitHub installer. Pass the resulting archive to `scripts/test-linux-package.sh`. The test checks all shipped binaries against the glibc 2.39 ceiling, installs in a temporary home, validates the browser session, submits a local brief and checks persistence across process restarts. An actual run on the baseline libraries remains important.

The package test creates an isolated HOME and verifies that a missing model fails `--check-model`. It then interrupts its own unprivileged server with SIGKILL after an upload reaches review. The second launch must issue a new browser token, retain the unspent decision and complete both application and verification reviews. The project tests also interrupt a test controller after candidate verification but before its state commit. Both interruption tests use only new scratch data.

### Preview lifecycle · DEV-009

In an isolated Ubuntu desktop with the unprivileged fixture account, X11, AT-SPI and Brave, run the guest test binary with `RUSTED_V2_GUEST_FIXTURE=isolated-loopback` and `--ignored --test-threads=1 --nocapture dev_009_repeated_previews_release_their_browsers`. Each of the five runs must capture the expected heading and leave neither a preview profile nor a matching Brave process. A distribution launcher can leave a grandchild running even if the launcher itself exits.

### Locked guest cache exercise

`loc_001_guest_cached_registries` is an ignored guest binary test. Use an unprivileged `tester` account on a disposable guest with Cargo, rustc, GCC, npm, Bubblewrap, prlimit and **no external route**. Run it from a dedicated fixture directory below `/home/tester`. The test inputs are separate from the repository.

- Prepare `cargo/Cargo.toml`, a version 3 `cargo/Cargo.lock` and `cargo/src/lib.rs` for a tiny project with an exact `itoa` dependency. The Rust test should exercise the dependency, assert `CARGO_NET_OFFLINE=true` and check that `/home/tester` is absent within the sandbox.
- Use `npm/package.json` and `npm/package-lock.json` for a tiny package with an exact registry dependency. Add a failing `preinstall` hook. The test script should check for the installed dependency and the offline setting. Prepare only with lifecycle scripts disabled.
- Populate `fixture-home/.cargo/registry/{index,cache}` and `fixture-home/.npm/_cacache/{content-v2,index-v5}` with the matching public test dependencies in a clean disposable environment. Use the same toolchain versions and registry directory identifiers as in the guest. Do not transfer a normal home, account configuration, credentials, source tree of another project or user cache.
- Transfer those directories and the Rust guest test binary to the isolated guest. From the fixture directory run the binary with `--ignored --test-threads=1 --nocapture loc_001_guest_cached_registries`. It captures the two package snapshots, restores each into a fresh guest home, installs and tests without a network namespace shared with the guest, and rechecks both lockfiles. This exercises a pre-populated registry cache. It does not verify a public network transfer.

### Empty guest cache · DEV-018

In the same disconnected guest, prepare the two manifest directories above and place `itoa-1.0.19.crate` and `is-number-7.0.0.tgz` beside them. Use the archive bytes that correspond to the test lockfiles. Compare the SHA-256 values with the two constants in the [guest test](../../crates/rusted-vm/src/bin/guest/registry_trial.rs). Do not copy the pre-populated home into the project.

Run `dev_018_cold_install_then_remove_registry_and_replay_offline` in the guest test binary with `--ignored --test-threads=1 --nocapture`. The test mirrors the two packages on a temporary IPv4 loopback port. Only the test build can mount the read-only Cargo source replacement and set the npm mirror. Both first installs use fresh build homes and the regular dependency commands. Check the four expected requests, both original locks, the cache identities and the two offline project tests after the listener has closed. This checks package retrieval and offline reuse. A trial of a real egress grant and remote registry requires separate permission.

### Interactive VM network control · FR-015 and FR-016

Use `cargo test --workspace --locked --lib -- fr_015_016_vm_internet qemu_guest_client_fails_closed guest_internet_status`. These checks run offline with no interface changes. They exercise a local browser form and mock host firewall, including loss of a lease during renewal and an explicit retry when revocation cannot be verified. A timed grant is separate from website dispatch. A user-approved session can outlive a web action but never authorizes that action by itself.
