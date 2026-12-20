# Local acceptance record · 2026-12-19

## Live CPU guest verification

**Passed on 2026-12-20** for task `task-1797754975-1` on the CPU release through `7a18d04`. The operator restored the private TAP and launched from an ordinary Ubuntu terminal using the existing guest.toml with snapshot mode, disabled egress and mandatory write review. The launch used the command below with the binary and configuration linked into a private working directory.

```bash
HF_HUB_OFFLINE=1 RAYON_NUM_THREADS=6 ./rusted-app --headless --config guest.toml
```

QMP took 506 ms. Authenticated SSH guest-agent readiness took 140175 ms. Runtime initialization took 141116 ms. After completion the Control Room reported healthy with both inference and VM ready.

Objective submitted through the Control Room API

> Create guest file `proof-f85adacf.txt` with exact contents `RUSTED_AI_AGENT_EXECUTION_VERIFIED`. Read it back and verify.

| Audit sequence | Observed result |
|---|---|
| 1–8 | Gemma proposed guest_fs_write. Policy paused for medium-risk review before dispatch. |
| 9–15 | Operator approved in chat. The approval API recorded the decision. One write succeeded and acknowledged 34 bytes. |
| 16–25 | The second turn received the linked write result and proposed guest_fs_read. Policy authorized the read, which returned 34 bytes. |
| 26–29 | Verification recorded exact_byte_match=true. Both call IDs matched the model proposals and subsequent tool messages. The third response returned the expected content and the task completed. |

An independent read through the pinned SSH guest agent (correlation 54, limit 64 bytes) returned exactly the expected 34 bytes. The audit contained 29 consecutive events and two tool executions. The independent read was outside the task. Snapshot persistence after shutdown was not tested.

| CPU turn | Prompt tokens | Completion tokens | Reported latency (ms) |
|---|---:|---:|---:|
| Write proposal | 187 | 41 | 4957 |
| Read proposal | 310 | 23 | 5174 |
| Final response | 408 | 34 | 6125 |

These are whole request latencies. This run did not measure time to first token, isolated model load time or decode throughput.

## Historical scope and execution log · 2026-12-19

The reviewed guest file task was **Blocked** on December 19. Independent live checks established model selection, real policy rejection, a separate model-to-tool-to-model round trip and authenticated guest file I/O. The December 20 run above closed this gap.

| Checkpoint | Evidence |
|---|---|
| 30ac9f9 | Recovery branch created at the clean tracked baseline. Two pre-existing untracked data directories excluded. |
| dad8a1d | Replaced directory sync and cat with typed single-file operations. Guest handler, executor and orchestration tests passed. |
| c4aff5d | Concurrent review submissions, approval deadlines and blocker handling. Copy-back approval and cancellation tests passed. |
| c92e3f0 | Optional review, paired file proof, stale approval cleanup and SDK timing logs. Workspace tests passed. |
| cb6191a | Firewall preflight moved before QEMU startup. The same denied helper now stops startup before the VM process. Live CPU rejection run below. |
| 7a18d04 | Bounded memory query authorized as read-only, filtered for relevance. Live CPU continuation and latest local gates below. |

Ubuntu host, Ryzen 5 6600H, 14,773 MiB RAM, 4 GiB swap, RTX 3050 Laptop 6 GiB, driver 595.112.07. Cargo 1.100.0, embedded mistral.rs 0.9.5 at 465191d. No dependency changes. Asset repository revision was not independently established. Local SHA-256 values follow.

| Asset | SHA-256 |
|---|---|
| gemma-4-E2B-it-Q4_K_M.gguf | 71e6e8cb64a76da1a734fb8f6ba389d2784950d9902f5e87244fca0a15190c94 |
| mmproj-gemma-4-E2B-it-BF16.gguf | 04125f8e2a1135824e48064c32157356704e6681a9f3af669af321a3c70c39d7 |
| config.json | 1b28f3d2c3100f6c594754b81107428bd7b822a7f48272ca681dae9d2ec38330 |
| tokenizer.json | ab26b2add729e6f645bd869f228f14190a06615538f3be6f7786f33d13d78ad2 |

The SDK reported a mismatch at token 249788 and used the GGUF tokenizer. No files were replaced. The old CPU process on 18484 disappeared during task `task-1797686966-2`. The kernel logged an OOM kill of PID 308029 during concurrent inference and CUDA compilation. That task has no accepted result. The other pre-existing session shut down with operator permission. Use one model process at a time.

## Measured CPU runs

Release build, six Rayon threads, 2048-token context, offline Hugging Face mode. Timings are individual observations in milliseconds. The application profile used temperature 0, top-k 64, top-p 0.9, min-p 0.05, repetition penalty 1.0, 128 maximum output tokens and the default 60-second tool deadline. SDK request preparation rounded to 0 ms on the three application turns. Streaming time to first visible content was measured only for the text prompt.

| Test | Load | Prompt / output tokens | Turn | Prefill | Decode tokens/s |
|---|---:|---:|---:|---:|---:|
| Text, OK | 8409 | 13 / 2 | 2823 | first visible 2734 | 11.35 smoke estimate |
| Named weather tool, Tokyo | 10026 | 70 / 13 | 3655 | — | — |
| Browser image-search proposal only | 18575 | 166 / 32 | 6710 | — | — |
| Red image, 64 × 64 | 7362 | 284 / 10 | 12834 | — | — |
| File proposal, 2 tools (383 JSON bytes) | 10465 | 190 / 44 | 4708 | 916 | 11.70 |
| Memory search, 12 tools (2822 JSON bytes) | 23646 | 864 / 14 | 4946 | 3797 | 12.69 |
| Memory result follow-up | already loaded | 936 / 9 | 4616 | 3917 | 13.25 |

The separate metadata smoke loaded in 17422 ms and repeated load took 0 ms. The text and weather pair peaked at 12033232 KiB RSS and averaged 134% CPU under GNU time. Larger prompts spent more time in prefill. The prior long planning timeout was not reproduced with these bounded requests. No claim of a unique cause for earlier runs.

## Live negative test

On port 18488 with a private SQLite database and no VM attached, the browser-session API created `task-1797688089-1`. The user objective requested `proof-6b3a4306.txt` and the 34-byte string `RUSTED_AI_AGENT_EXECUTION_VERIFIED`. Gemma generated `guest_fs_write` with those exact arguments and ID `call-55c1b850-7a76-4ada-80b7-f941bb3b4368`. Events 1–3 entered planning, 4–5 carried the inference request and response, 6 validated step-1, 7 required medium-risk review, 8 awaited approval and 9 recorded rejection. The test operator submitted reject through the CSRF-protected Control Room endpoint. No tool execution event occurred. Task state was cancelled, terminal summary null, decision rejected. The HTML detail page showed rejection. The API response was identical after process restart. SSE delivered 13 control_room_event messages.

## Live independent continuation

Task `task-1797688347-1` requested a search for “address bar” in the local skills library. Events 1–5 reached the generated call, 6–9 validated it, authorized low-risk observation and executed it, 10–13 recorded observation and verification, 14–15 carried the second inference and 16 persisted completion. The following data came from the second request.

```text
assistant  memory_search  {"query":"address bar"}
call ID    call-4334c98c-36f8-4c5a-8ddf-41d050e7f43d
tool ID    call-4334c98c-36f8-4c5a-8ddf-41d050e7f43d
result     succeeded, No matching reusable Brave skills found.
final      The tool returned 0 matching skills.
```

The learning API independently returned zero reusable skills. SSE delivered 23 control_room_event messages. A clean restart with the same database returned byte-identical task detail. The HTML task page showed completed and the final answer. This tool reads local application memory and requires no guest or human approval.

## Guest and desktop

The existing snapshot guest used KVM, private rustedtap0 and 169.254.42.2. The deployed agent answered a bounded management request over SSH with strict host-key checking and the pinned known-host file. Independent agent protocol probes 52 and 53 wrote and read `rusted-probe-c5965e0f-ea26-4983-b567-e96092d01db7.txt`. The agent acknowledged 34 bytes and a fresh read matched every expected byte. An initial diagnostic compared the acknowledgement to an incorrect manual count of 33. Rechecking against the actual byte length succeeded without a second write. No task or model is credited for this probe.

Native smoke loaded the main WebKit view and detached VM window, resized it, returned to the main view and shut down cleanly without a VM. A separate snapshot launch reached QMP in 346 ms. Firewall startup failed with `sudo: The "no new privileges" flag is set`. Guest shutdown timed out at 15 seconds and the supervisor terminated its owned child. With cb6191a the same environment fails before QEMU. No policy or firewall bypass was used. No live claim is made for default egress enforcement, approved dispatch, guest-result continuation or verified file completion.

## Commands and remaining gates

```bash
cargo fmt --all -- --check
cargo check --workspace --locked -j1
cargo clippy --workspace --all-targets --locked -j1 -- -D warnings
cargo test --workspace --locked -j1 --no-fail-fast
CARGO_TARGET_DIR="$PWD/target/acceptance-cpu" cargo build --release --workspace --locked -j1
export RUSTED_MODEL_PATH="$HOME/models/gemma4-e2b/gemma-4-E2B-it-Q4_K_M.gguf"
export RUSTED_MMPROJ_PATH="$HOME/models/gemma4-e2b/mmproj-gemma-4-E2B-it-BF16.gguf"
export RUSTED_TOKENIZER_DIR="$HOME/models/gemma4-e2b-metadata-verified"
export RAYON_NUM_THREADS=6 HF_HUB_OFFLINE=1
export CARGO_TARGET_DIR="$PWD/target/acceptance-cpu"
cargo test --release --locked -j1 --workspace --test gemma4_smoke -- --ignored --test-threads=1 --nocapture gemma4_smoke_text_generation gemma4_smoke_structured_tool_output
cargo test --release --locked -j1 --workspace --test gemma4_smoke -- --ignored --test-threads=1 --nocapture gemma4_smoke_synthetic_image_input
cargo test --release --locked -j1 --workspace --test gemma4_smoke -- --ignored --test-threads=1 --nocapture gemma4_smoke_load_and_offline_metadata gemma4_smoke_native_browser_tool_call
```

All listed gates passed. The CPU build reused a copy of local third-party Cargo artifacts and rebuilt the first-party workspace. Cargo reported a future compatibility warning for proc-macro-error2 2.0.1. The default suite passed 206 tests with 12 ignored. Five ignored CPU smoke tests passed separately. The other opt-in targets cover a DOM server, guest proof, VM GUI test, capture soak, persistent-network browser scenario, benchmark and CUDA continuation experiment. The [guest acceptance procedure](engineering/TESTING_STRATEGY.md#guest-file-acceptance) describes the positive gate. Use a new filename each run.

## CUDA feature and release paths

The default toolkit 13.5 failed the pinned cudarc build with `Unsupported cuda toolkit version: 13.5`. The following process-local selection compiled successfully and all five hardware smokes passed in 38.21 seconds. The SDK selected mixed GPU and CPU placement and disabled PagedAttention. No global setting or application default changed.

```bash
unset CARGO_TARGET_DIR
export CUDA_HOME=/usr/local/cuda-13.1 CUDA_ROOT=/usr/local/cuda-13.1 CUDA_PATH=/usr/local/cuda-13.1
export PATH="$CUDA_HOME/bin:$PATH" LD_LIBRARY_PATH="$CUDA_HOME/lib64:${LD_LIBRARY_PATH:-}"
cargo test --release --locked -j1 -p rusted-inference --features cuda --test gemma4_smoke -- --ignored --test-threads=1 --nocapture
```

| Smoke | Load ms | Inference ms |
|---|---:|---:|
| Metadata | 8666 | 0 on repeat load |
| Text | 4967 | 1279, first visible 1225, smoke estimate 18.41 tokens/s |
| Weather tool | 4921 | 2112 |
| Browser proposal | 4967 | 3384 |
| Red image | 5019 | 2883 |

During a separate weather-tool rerun, 31 nvidia-smi samples peaked at 4309 MiB total device memory and 25% GPU utilization. The model generated one validated native call in 2090 ms. The subsequent [combined guest run](CONTROL_ROOM_ACCEPTANCE_2026-12-20.md) passed on December 20.

The duplicate default-target CPU build was stopped after the separate CPU workspace build succeeded. Use the tested binary in `target/acceptance-cpu/release`. The native smoke on this release finished loading both pages and exited successfully. The private model-only configuration used unprovisioned VM paths and a fresh working directory. The guest profile used a snapshot, disabled egress and required write review.

```bash
bin="$PWD/target/acceptance-cpu/release/rusted-app"
"$bin" --config "$RUSTED_AI_CONFIG" --check-config
"$bin" --config "$RUSTED_AI_CONFIG" --headless
```

For the independent continuation test, start with an empty learning database and submit “Use memory_search once with query "address bar" to check the local Brave skills library. Report the number of matching skills returned by the tool. Do not open a browser or create a lesson.” Inspect the task through the authenticated Control Room. Verify the returned count against the learning view. For the negative file test use the file procedure and reject at review. Run the desktop smoke with `RUSTED_AI_NATIVE_SMOKE=1` and omit `--headless`.
