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

The original TAP and QMP session stayed with the running CUDA process during those separate checks. The subsequent cold start below used the normal Ubuntu user service manager.

## Rebuilt CUDA cold start

Tested application commit `50241f40cbb473040c11a697f4c8e4183822f4ef` on Ubuntu 26.04.1 LTS with an RTX 3050 Laptop GPU (6144 MiB, driver 595.112.07). The executable SHA-256 was `438544c9987e8fa22e056c8c01e8d9b01bb4af36bdbc9be23b49c21b2b628c0b`. The executable and existing configuration passed the launcher's checksum check. The running executable matched the rebuilt file by device and inode.

The old session had four completed tasks and zero pending approvals. After SIGINT, both original PIDs exited, the HTTP port and QMP path cleared and GPU process monitoring showed no compute clients. The checked launcher ran as a transient user service with the original headless configuration and the installed default-deny firewall helper. No service was enabled at login.

Run from the private launch directory with the existing checked launcher. The final service command assumes the previous instance has stopped.

```sh
sha256sum --check cuda.sha256
systemd-run --user --unit=rusted-cuda-50241f4 --collect --service-type=exec \
  --property=KillMode=mixed --property=TimeoutStopSec=90s "$PWD/launch-cuda.sh"
systemctl --user show rusted-cuda-50241f4 -p ActiveState,SubState,MainPID
```

An initial preflight used the same command with the unit name suffixed by `-preflight`. After QMP negotiation and the log line `waiting for authenticated guest SSH readiness`, the test sent SIGINT to the app alone. The application logged `startup stopped; supervised VM cleanup complete` with QEMU exit code 0. The application and child PIDs, private socket and empty ephemeral directory disappeared. The second launch reused the TAP, socket path and HTTP port without manual cleanup.

The cold boot used KVM, two vCPUs, 3072 MiB, a disposable snapshot and the private `rustedtap0` interface. QMP used a mode 0600 Unix socket in a mode 0700 directory. No bridge, host forwarding or shared folder appeared in the launch arguments. The Control Room listened on 127.0.0.1:18485. Authenticated guest readiness took 134764 ms and runtime initialization took 135390 ms. Guest telemetry reported egress disabled. Manual browser capture `shot-11` returned a 1280 × 800 PNG of the guest desktop. An anonymous task read returned HTTP 401. The authenticated API returned the previous completed task with all 29 events matching the earlier SSE recording.

### Live result — passed

The browser submitted `task-1797760252-1` in policy-gated guest mode. A separate idle model cache had been unloaded to free the GPU. Its service stayed active. The fresh RUSTED AI process ran the embedded Gemma 4 E2B Q4_K_M model and matching BF16 projector. The adapter reported `load_time_ms=11434` and Control Room telemetry measured 11438 ms around the load. Layers 0–17 used CUDA and 18–34 used CPU. One-second NVIDIA samples for this app process peaked at 4342 MiB during the proof.

| Turn | Prompt tokens | Output tokens | Turn ms | Output tokens/s including prefill |
|---|---:|---:|---:|---:|
| Write proposal | 213 | 48 | 3134 | 15.3 |
| Read proposal | 350 | 30 | 2113 | 14.2 |
| Final answer | 462 | 41 | 2888 | 14.2 |

The non-streaming turns supplied no separate time to first token or decode-only rate.

| Audit events | Evidence |
|---|---|
| 1–8 | Gemma proposed `guest_fs_write` for `cold-cuda-1797759723.txt` with exactly `RUSTED_AI_AGENT_EXECUTION_VERIFIED`. Policy required human approval. The pinned guest agent reported the path missing before submission and again at review. SQLite showed zero dispatches. |
| 9–15 | The reviewer approved the exact arguments and the browser recorded Approve. Only then did the tool execute. The guest acknowledged all 34 bytes. |
| 16–25 | The linked write result went to the second inference request. Gemma proposed `guest_fs_read` on the same path. Policy authorized the read and the guest returned 34 bytes. |
| 26–29 | The exact-match proof named the path and both native call IDs. The third inference request included the linked read result. The final answer reported the expected contents and the task reached completed. |

The 29 SSE payloads matched the authenticated task-detail audit field for field and in order. A read-only SQLite check confirmed the approved arguments, two successful invocations and the matching stored read result. A separate authenticated guest-agent `ReadFile` request with a 64-byte limit returned exactly the expected 34 bytes. The browser showed the final answer in Chat and the observation in Plan. A fresh browser session opened the persisted task with the resolved approval and audit. A second task, `task-1797760401-2`, repeated the earlier standalone read request against the new file. It performed one read and returned the exact text in 16 events.

```sql
SELECT task_id, state FROM tasks WHERE task_id = 'task-1797760252-1';
SELECT decision, tool_name, arguments_json FROM approvals
WHERE task_id = 'task-1797760252-1';
SELECT step_id, tool_name, status, length(observed_state)
FROM tool_invocations WHERE task_id = 'task-1797760252-1' ORDER BY step_id;
SELECT sequence, kind, state FROM task_audit_events
WHERE task_id = 'task-1797760252-1' ORDER BY sequence;
```

`cargo fmt --all -- --check`, `git diff --check` and `cargo clippy --workspace --all-targets --locked -j1 -- -D warnings` passed. `cargo test --workspace --locked -j1 --no-fail-fast` passed 209 tests with 13 ignored. Cargo reported a future compatibility warning for the upstream `proc-macro-error2` dependency. The live runs above were separate from the workspace suite.

The final session remained healthy with the VM and model ready and zero pending approvals. The file belongs to the disposable guest snapshot and will disappear on shutdown. SQLite preserves the task history independently.

## Live desktop and image discovery

M4 verification covered FR-006 through FR-009 and FR-014 through FR-016. The checks used the local CUDA Gemma 4 E2B model with its vision projector, the existing private TAP, disposable Ubuntu desktop snapshots, and the authenticated Control Room at port 18485. All network actions below used the console's high-risk confirmation and approval controls. The guest started with egress disabled. The deployment left the original configuration and base disk unchanged.

### Editor and observation checks

In the first session Gemma used the XFCE launcher, Xedit, keyboard input and mouse clicks. The model opened the launcher again after opening Xedit and returned a truncated answer on `task-1797760836-3`. The original app accepted it. A follow-up task finished the edit. A separate screenshot-only task, `task-1797760970-6`, read the saved line without the expected answer in its prompt.

After rebuilding at `8b5cf1b`, the first combined attempt, `task-1797761784-1`, described typing and saving after only a hotkey and a screenshot. The review rejected this result despite its completed status. This motivated the [literal typing check](architecture/AGENT_LIFECYCLE.md#desktop-checks).

The follow-up used the open launcher. Task `task-1797761844-2` typed the Xedit launch command and pressed Return. Task `task-1797761864-3` clicked in the document, typed `Two honeybees on a red flower` and clicked Save. The screenshot showed the save confirmation and matching document. The guest agent first confirmed that `meadow-1546.txt` was absent, then read the exact line from the newly saved file. No direct file write was used. Task `task-1797761906-4` independently transcribed the line. The save and transcription screenshots both had SHA-256 `e21ab1b1b29c4b26ea4e7b16f9078000a28e52621d220aab805b3765c63edea6`.

### Discovery checks

- In Brave, `task-1797760985-7` searched DuckDuckGo Images for `two honeybees sitting on one red flower`. One candidate had an airborne bee. The operator guided the selection of [Alamy 2C919WJ](https://c8.alamy.com/comp/2C919WJ/two-honeybees-on-a-red-flower-2C919WJ.jpg) from the results. Task `task-1797761495-16` opened the photo and reported two honeybees on a red flower. The URL also contained the answer. With the filename hidden, the initial independent counts were incorrect.
- Before the redraw change the post-click screenshot for `task-1797761142-10` still showed the grid. After the change, `task-1797761944-5` searched for `two honeybees on a red flower alamy` and chose its own thumbnail at (379, 641). The recorded post-click frame showed the selected preview. The tool summary asked the model to inspect the screenshot without claiming zero results.
- The operator read the View File link from the guest hover state. Task `task-1797761986-7` opened [Alamy 2K2H16A](https://c8.alamy.com/comp/2K2H16A/honey-bees-collecting-pollen-on-a-red-flower-2K2H16A.jpg). The image shows two bees in the same orange-red flower, on opposite sides of the yellow center. The model overcounted in the enlarged view. The operator verified the pixels and checked the artifact hashes, SQLite invocations and approval records. A completed model answer alone was insufficient for this check.

### Final CUDA run

The rebuild with the changes in `143f160` started a fresh guest. The running executable had SHA-256 `c6361a54da8dabe1eebab9198b356b3a1eda3ac15d77be0062269dfb010529c0`. The controller authenticated to the guest after 137 seconds. The CUDA process used 4,856 MiB of GPU memory during the search. The measurements below are from this run.

| Task | Observed outcome |
|---|---|
| `task-1797762393-1` | The guest agent confirmed the target was absent first. Gemma opened the XFCE launcher, typed `xedit /home/rusted/workspace/flowers.txt` and pressed Return. |
| `task-1797762426-2` | With operator-supplied click positions, Gemma focused the document, typed the literal once and clicked Save. The screenshot showed the saved path and document. Independent guest-agent read-back returned all 29 bytes of `Two honeybees on a red flower`, with no trailing newline. |
| `task-1797762442-3`, `task-1797762451-4` | The first blind transcription missed the y in honeybees. With the line location identified and the expected text withheld, the second returned the exact sentence. Both inspections and the save used frames with SHA-256 `6524949882f34e81d5a02a647c923be30bcaaac313dc5368ae84859eb179da46`. |
| `task-1797762458-5` | The operator reviewed the query `two honeybees on a red flower alamy` and approved the search. Gemma opened Brave results and selected a red peony. The preview included additional insects near the top, so the reviewer rejected the match. |
| `task-1797762500-6`, `task-1797762516-7` | Guided by the operator, Gemma closed the preview, returned to the top of the results, clicked the second thumbnail and hovered over View File. The browser displayed the direct source URL. |
| `task-1797762536-8` | The operator supplied the observed URL and approved that browser action. Gemma opened [Alamy S372HR](https://c8.alamy.com/comp/S372HR/two-busy-bees-on-red-flowers-S372HR.jpg) and pressed F11. Review showed two bees on the same red bloom with the URL and caption hidden. |
| `task-1797762568-9` | Asked how many honeybees were visible, the isolated screenshot check returned `2`. |
| `task-1797762578-10` | A fresh question asked for the number of insects, activity and main flower color. Gemma answered “Two bees are feeding on the center of a red flower.” Both photo checks used the same frame, SHA-256 `ba5f6f66d5170ad53deee94763893e0b91f54f9da7b633ab7a2144d13a93b587`. |

The request audit showed one allowed screenshot tool followed by a separate question with one image and no tools. The Control Room displayed the matching response and image. Screenshot hashes were checked for all ten tasks. The API and SQLite audit counts matched for each task. Both browser tasks recorded task-scoped egress revocation, and telemetry returned to disabled. Health showed the guest and model ready with zero pending approvals. The saved file belongs to the current disposable guest.

The guided desktop and discovery checks passed. This run left autonomous selection, reliable exact counting across photographs and unassisted transcription open. See the [subsequent autonomous run](#single-prompt-photo-discovery) for the independent selection result.

The CUDA release and profile validation followed the [release procedure](#cuda-release-procedure). Formatting, whitespace checks and locked workspace Clippy passed. The locked workspace suite passed 213 tests with 13 ignored. The opt-in `interrupt_before_ssh_ready` test passed separately for SIGINT, SIGTERM and SIGHUP. Cargo still reports an upstream future compatibility warning for `proc-macro-error2` 2.0.1.

## Single-prompt photo discovery

**Passed on a fresh guest** with application commit `17a4a6651797d981f709a6f8a20d27a6bf6d74fc`. The previous QEMU process exited and its control socket disappeared before the CUDA release started. The new guest authenticated in 136 seconds with egress disabled. SQLite history was retained. The discovery inference requests contained no earlier task text, search results, learned hints or screenshots.

In the Control Room the operator clicked Run once with this entire prompt.

> Find a photo of two honeybees sitting on a red flower.

Task `task-1797763567-1` completed in 38 seconds including model load and the network decision. The conversation contains one operator entry. The only intervention after submission was confirmation and approval of the proposed image search. The operator did not select a site, provide coordinates, steer the task or open any result.

| Stage | Observed result |
|---|---|
| Query | Gemma proposed `guest_browser_search_images` with `two honeybees sitting on a red flower`. Brave displayed live DuckDuckGo Images results in the guest. |
| Selection | Rust detected five eligible regions and ranked them using the requested color. The highest-ranked region was in the second row. Gemma saw only its pixels, with the query and captions withheld. It answered “Two bees are feeding on the center of a red and yellow flower.” A separate comparison to the objective returned YES. |
| Opening | The app computed the candidate center from the fresh grid. Gemma proposed a left click at (172, 675). The target passed validation and policy, and the guest opened the Alamy preview. |
| Verification | The preview matched the selected region with a mean absolute channel difference of 5 on a 0–255 scale after resampling. The app saved the 321 × 205 visible crop. A new tool-free request without the desired count or color returned “Two bees are interacting with the center of a red and yellow flower.” Visual review confirmed two bees on the same red-petaled bloom with yellow near its center. |
| Cleanup | The audit recorded automatic revocation at event 39. Telemetry showed egress disabled, the VM and model ready, and no approvals pending. |

The authenticated API and read-only SQLite query agreed on all 39 events in order, comparing sequence, task ID, state, kind, step ID and summary. Both invocations succeeded. All three PNG files matched their stored SHA-256 hashes. The grid was `art-1797763598-1001`, the opened preview desktop was `art-1797763603-1` and the isolated result was `art-1797763603-2` with SHA-256 `83edac237501343bc3c3f54db54bc69854b7e863afdf5b7ba0cea38fe5f2b8a7`.

Embedded Gemma 4 E2B Q4_K_M and the BF16 projector loaded in 17.243 seconds using CUDA with mixed GPU and CPU placement. The final request used 324 prompt and 15 completion tokens in 1.823 seconds, or 8.23 tokens per second. Nonstreaming telemetry did not measure time to first token.

This run establishes independent selection and verification of a search preview for this prompt. It did not download an original or visit the publisher. The [photo discovery checks](architecture/AGENT_LIFECYCLE.md#photo-discovery) depend on the browser layout and the small model's visual judgments. The live task accepted its first ranked candidate. Rejection and exhaustion paths have separate regression coverage.

### Follow-up checks

The initial workspace verification passed 216 tests. A subsequent review found that the color ranking multiplication could overflow on large screens. Commit `b7470b3cc6d25ef0c58f2cfeebde3d8086b7995b` widened the arithmetic and added a 2500 × 1800 regression. The CUDA rebuild and configuration check passed. A local replay fed the recorded grid, opened frame and five inference responses through the revised selector. It chose the same region and returned an identical PNG. This was an offline check. The live guest was left on the original completed task.

The final commands below passed. Unit tests reported 204 passed and 3 ignored. Integration tests reported 13 passed and 10 ignored. The startup interruption test ran separately and passed for all three signals. Cargo still reported the upstream future compatibility warning for proc-macro-error2 2.0.1.

```bash
cargo fmt --all -- --check
git diff --check
cargo clippy --workspace --all-targets --locked -j1 -- -D warnings
cargo test --workspace --locked -j1 --no-fail-fast
cargo test --locked -j1 -p rusted-app --lib interrupt_before_ssh_ready -- --ignored --nocapture --test-threads=1
```

To repeat this check, use the [CUDA release procedure](#cuda-release-procedure) with a fresh disposable guest. Enter the prompt above in the Control Room and click Run once. Review the actual proposed query, confirm the high-risk action and approve the search if it matches the request. Leave the browser and task instructions untouched. Compare the new screenshot and stored preview with the question. Search rankings can change between runs.

## Browser workflow memory and visual discovery

### A. What the test measures

M4 and M5, FR-001 through FR-009 and FR-012 through FR-016. Each live row below represents a separate task in the CUDA Control Room on Ubuntu 26.04.1 with an isolated QEMU/KVM desktop. Each received one objective via the authenticated task endpoint. The test operator reviewed the exact internet query in the Control Room. No extra task instructions, image URL, result choice or coordinates were supplied. The guest started on a fresh desktop or an empty Brave tab. Resolution and window changes were made between tasks. SQLite history was kept for the memory test.

### B. Implementation

- `rusted-types/src/learning.rs` and the SQLite and in-memory repositories in `rusted-storage` project successful action names and typed layout observations from completed tasks. The existing audit history remains authoritative.
- `rusted-app/src/discovery.rs`, `orchestrator.rs` and `learning_memory.rs` check current browser version and geometry, use a matching row boundary, scan afresh when it changes and verify both the chosen tile and the preview. See [workflow memory](architecture/AGENT_LIFECYCLE.md#workflow-memory).
- `rusted-api/src/axum_router.rs`, `memory_graph.rs` and `rusted-ui/src/styles.rs` provide a session-protected, searchable graph in Learning. Repeated paths share a node, and each source task is individually inspectable. See the [Control Room contract](architecture/CONTROL_ROOM_FUNCTIONAL_SPEC.md).
- `rusted-vm/src/supervisor.rs` changed only its test fixture installation.

### C. Failures and fixes

- The initial reset left a close-tabs dialog open. Task `task-1797766206-2` failed when it could not verify a preview. After clearing the dialog between tasks, `task-1797766253-3` succeeded. Subsequent resets closed only the previous result tab.
- `task-1797766647-4` captured a loading page. The controller now permits two more read-only observations with waits of two and four seconds. The later wide-screen run succeeded on the initial observation. This does not prove that every slow load will recover.
- The right edge moved two pixels between the pumpkin and sunflower grids. Exact equality caused a redundant scan. The shared check now allows up to four pixels of rounding at each landmark, below the six-pixel separator. Display dimensions and browser version must match exactly.
- At 800 × 600, `task-1797767156-5` rejected a three-pear result and selected the next one. The opened photograph was cut off at the bottom. The two additional screenshots remained clipped. The controller failed the task and excluded it from workflow memory. The new recovery path permits one checked scroll before verifying the preview.
- A concurrent supervisor test failed with Linux ETXTBSY on its temporary executable. The test now uses a separate installer process for that file. Eight consecutive parallel test runs passed all 29 VM library tests each.

### D. Inference

Embedded mistral.rs 0.9.5 used the approved Gemma 4 E2B Q4_K_M profile with BF16 projector and a 2,048-token context. The RTX 3050 Laptop GPU hosted vision and layers 0–17. Layers 18–34 ran on the CPU. In the first new session, telemetry reported 13,830 ms load time. The first search request used 98 prompt tokens and 19 output tokens in 1,404 ms, or 13.53 output tokens/s including prefill. The final comparison used 329 prompt tokens and 2 output tokens in 292 ms. Nonstreaming telemetry gives no time to first token or separate decode rate.

### E. Isolation and evidence

The app bound to loopback port 18485. It started with egress disabled, completed a QMP handshake and verified authenticated SSH and the guest agent. The first boot took 139,476 ms to SSH readiness. Each search required one reviewed task-specific network grant. After completion, telemetry showed egress disabled. The graph GET without a session returned HTTP 401.

### F. Commands and results

The following checks passed at `aa22e2b`. The default workspace suite reported **222 passed, 0 failed, 13 ignored**. The separate ignored pre-SSH test passed for SIGINT, SIGTERM and SIGHUP. Cargo reported an upstream future-compatibility warning for proc-macro-error2 2.0.1.

```bash
cargo fmt --all -- --check
git diff --check
cargo clippy --workspace --all-targets --locked -j1 -- -D warnings
cargo test --workspace --locked -j1 --no-fail-fast
cargo test --locked -j1 -p rusted-vm --lib
cargo test --locked -j1 -p rusted-app --lib interrupt_before_ssh_ready -- --ignored --nocapture --test-threads=1
```

The [CUDA release procedure](#cuda-release-procedure) and profile check passed. A separate local replay of the four successful live traces from `b63cd61` produced identical preview bytes under the revised detector. The incomplete trace triggered a scroll request. These replay checks did not dispatch actions.

### G. Live evidence

Each objective starts with `Find a photo of ` and ends with a period. On `b63cd61`, each successful task below had an empty operator instruction list, one approved image search, one model-proposed click, a matched preview, a blind caption and a final scene comparison. There were 43 matching live and persisted audit events per task. All three stored PNG hashes per task were checked against the manifest. The observed counts and colors were independently checked on the saved previews.

| Task | Subject | Guest display and Brave window | Preview artifact |
|---|---|---|---|
| `task-1797767005-1` | two red apples | 1280 × 800, windowed | `art-1797767035-2` |
| `task-1797767050-2` | three orange pumpkins | 1440 × 900, maximized | `art-1797767068-1003` |
| `task-1797767080-3` | one yellow sunflower | 1440 × 900, maximized | `art-1797767098-2004` |
| `task-1797767123-4` | two blue parrots | 1024 × 768, maximized | `art-1797767141-3005` |

After a new QEMU boot on `aa22e2b`, SSH was ready in 142,278 ms. Before any new inference, the Learning API returned all four typed observations in the table. The graph grouped the two wide layouts. The first new query used 99 prompt and 20 completion tokens in 1,217 ms, or 16.43 output tokens/s including prefill, after an 11,820 ms load.

| Task | Subject and layout | Check | Preview artifact |
|---|---|---|---|
| `task-1797767606-1` | two pink flamingos, 1280 × 800 windowed | Earlier first row at 389 px moved to 337 px. Full scan. | `art-1797767637-2` |
| `task-1797767653-2` | four green pears, 800 × 600 maximized | Rejected a count of three. Selected the second tile. The model requested one vertical scroll of two steps. Verified the full photo. | `art-1797767675-1004` |
| `task-1797767779-4` | two white swans, 1440 × 900 maximized | Reused the sunflower layout from the previous QEMU session. The right edge moved from 1409 to 1412 px. | `art-1797767797-3005` |

The pear run produced 57 audit events and four PNGs. The flamingos and swans each produced 43 events and three PNGs. The operator inspected the previews, including the full guest frame after scrolling. The swan run's graph node showed the layout and the three associated tasks. Across these seven successful tasks, the saved event arrays matched the API after reload. Counts also matched SQLite. Artifact SHA-256 checks passed, operator instruction lists were empty and each blind inspection used exactly one image and no tools.

Task `task-1797767689-3` asked for three purple tulips. The preview caption counted four after the thumbnail caption counted three. This disagreement prevented completion. The follow-up change in `5c00b52` looks for still-visible untried images after a rejection and checks their current locations. It never changes the requested count. Replaying this trace offline identified another candidate after the rejection. The previous flamingo and pear previews replayed byte-for-byte. The final workspace run passed 223 tests with 13 ignored. Formatting, strict Clippy, diff checks, the separate startup interruption test, CUDA build and configuration check passed again.

The final release started with a fresh snapshot, SSH ready in 139,251 ms and seven verified observations recovered from SQLite. The SHA-256 of the running binary was `bdf7588c1db6dea769b842fe369b94fd806d4611e04fe85f8af6dc49207ce284`. The measured cold load was 12,125 ms. The first request used 98 prompt and 19 completion tokens in 1,104 ms, or 17.21 output tokens/s including prefill. All seven earlier successful traces also replayed with byte-identical isolated previews through this detector.

| Final live task | Subject | What happened | Preview artifact | Events |
|---|---|---|---|---|
| `task-1797768032-1` | three purple tulips | Verified the first result at 1440 × 900 using the swan layout from the previous session. | `art-1797768061-2` | 43 |
| `task-1797768078-2` | three purple tulips | A fresh run of the same prompt rejected a conflicting preview count. It relocated another visible tile, opened it and verified three flowers on a green background. | `art-1797768102-1005` | 63 |
| `task-1797768116-3` | four green pears | Reused the 800 × 600 layout from `task-1797767653-2`. Rejected the first candidate, clicked the second, scrolled once and verified the full preview. | `art-1797768136-2005` | 57 |

Across the three builds that included memory, 10 of 12 live tasks completed. Both failed objectives succeeded in new tasks after fixes. The three initial baseline attempts are separate. The 10 successful tasks contained 478 matching audit events and 34 verified PNG hashes. The final service was healthy with no approvals pending and guest internet access disabled.

The Control Room graph was checked at 1440 × 900, 1050 × 570 and 390 × 780. The short layout had a 272 px graph viewport with 599 px of content. End scrolled the graph to 327 px while document scroll stayed at zero. Search for the last pear task returned one node. Its evidence link opened the correct task page with its objective, result and scroll action. The expanded view at 1280 × 820 showed the two linked runs and seven connections for the scroll workflow. Refresh kept the selected node. The final browser console reported zero errors and warnings. Screenshots and private task data stay outside Git.

### H. Limits

The agent learned the structure of a specific browser workflow. Other successful tool paths are grouped as history. General browser instructions still use the existing reviewed skill mechanism. There is no automatic execution of stored steps, model retraining, or claim that the agent can learn every application. A graph refresh reads recent history again. The workflow view is capped at 128 completed tasks and 32 successful actions per task. Older events remain in SQLite.

The verification target was the visible search preview. Watermarks are present on some images. The test did not authenticate provenance, rule out generated imagery, open publisher pages or download original media. The selector depends on light thumbnail gutters and a dark preview, evaluates up to eight thumbnails and opens at most three distinct previews. Search rankings and the model's judgments can vary.

### I. Local checkpoints

Branch `codex/control-room-repair-20261210-2147` started this change at `64f35f3`. The local checkpoints are `1ed7270` (test fixture), `b63cd61` (workflow memory and graph), `aa22e2b` (layout tolerance and scrolling) and `5c00b52` (rejection recovery). The workspace already contained untracked local artifacts and storage data under `crates/rusted-app`. They were left in place and excluded from the commits.

### J. Reproduce

Use the [CUDA release procedure](#cuda-release-procedure) with the provisioned snapshot profile and the same SQLite location. In the Control Room, start each task on a fresh desktop or with only a blank browser tab. Set the guest display and Brave window before clicking Run. Submit one prompt from the table, review the exact network query, then leave the agent alone. Inspect the screenshot, preview, approvals and Trace after the task terminates. Close only the result tab before the next task.

Open Learning and select Refresh inside Knowledge graph. Click a layout to see its check and evidence. Select an example task and use Open task to inspect its history. Use Expand graph for the larger view. Run another subject on the same layout, then change the display for a further task. Compare the source task and check result on each observation. Reuse requires matching current landmarks, so a changed browser banner or new layout can cause a full scan even on the same display.
