# RUSTED AI — Overnight Engineering Sprint Report

- **Branch:** `codex/control-room-repair-20261210-2147`
- **Starting Checkpoint:** `b033977`
- **Sprint Checkpoints (Local Only, Not Pushed / Not Merged to `main`):**
  - `bb9cdc7` — `phaseA: single-flight capture, dynamic display bounds, stale basis rejection`
  - `598b03d` — `phaseB: relevance-based Brave skill retrieval, search tool, and feedback`
  - `8b71bca` — `phaseCD: hierarchical reorder/split, extended step budget, tool-pair compaction`
  - `13eecfb` — `phaseE: display active task skills and fix learning overview fields`
  - `d4b5601` — `phaseE: add favicon route and control room visual QA smoke test`
  - Final acceptance & report commit (on top of `d4b5601`)

---

## 1. Implemented Changes & Architecture Improvements

### Phase A — Visual Computer Use & Screenshot-Grounded Protocol
- **`crates/rusted-vm/src/ssh_transport.rs`**: Added `screenshot_capture_lock: tokio::sync::Mutex<()>` to `QemuGuestRuntimeClient::capture_screenshot` so scheduled, manual, and post-action QMP screenshot captures are serialized at the guest-client boundary and cannot race on `screendump.ppm`.
- **`crates/rusted-app/src/orchestrator.rs`**:
  - Added `png_dimensions` IHDR parser and tracked `latest_display_dims` across task execution, passing live display bounds to `GuestToolExecutor::with_display_dimensions`.
  - Enforced stale `basis_screenshot_id` rejection in `ComposedToolDispatcher::dispatch` for coordinate-based GUI tools (`guest_gui_click`, `guest_gui_double_click`, `guest_gui_move`, `guest_gui_drag`, `guest_gui_scroll`).
  - Exposed `button` (`left | right | middle`) on `guest_gui_click` and `guest_gui_move` in `allowed_tool_definitions_for`, plus drag/button formatting in `summarize_tool_target`.

### Phase B — Brave Browser Learning System, Retrieval & Feedback
- **`crates/rusted-app/src/learning_memory.rs`**:
  - Seeded full `agent-memory/browser/brave/*.md` category files (`navigation.md`, `tabs-and-windows.md`, `search.md`, `search-and-images.md`, `scrolling.md`, `permissions-and-security.md`, `error-recovery.md`, `download-safety.md`, `visual-interaction.md`) alongside `README.md` and `interface-map.md`.
  - Updated `record_temporary_lesson` to also write `scratch/<session>/current-observations.md`.
  - Implemented `retrieve_relevant_skills(query, max_skills)` and `load_relevant_prompt_context(objective)` with keyword overlap, category boosts, confidence weighting, and detected-browser-version adjustments within `MAX_PROMPT_CONTEXT_CHARS`.
  - Implemented `record_skill_outcome(task_id, skill_ids, succeeded)` for post-task confidence updates and category Markdown refresh.
- **`crates/rusted-app/src/orchestrator.rs`**:
  - Switched task initialization from `load_reusable_prompt_context` to `load_relevant_prompt_context(objective)`, recording loaded skill IDs into task audit events (`loaded N relevant Brave skills: [...]`) and applying `record_skill_outcome` on completion.
  - Added `memory_search` tool (`dispatch_memory_search`) and resilient `dispatch_memory_record_lesson` handling (category aliases, tolerant `verified`/`confidence` parsing, and `title` fallback derivation from `reusable_lesson`).

### Phase C & D — Hierarchical Execution & Gemma E2B Context Management
- **`crates/rusted-app/src/adaptive_loop.rs`**:
  - Added `ReorderSubtasks` and `SplitSubtask` actions to `PlanManageCommand` (`plan_manage`), plus default `completion_criteria` fallback on `RawSubtaskSpec`.
- **`crates/rusted-app/src/orchestrator.rs`**:
  - Extended progressing task step budget to `max_task_steps.saturating_mul(2)` while retaining `NoProgressDetector` and per-operation timeouts.
  - Enhanced `compact_messages_for_2048_context` to preserve `Assistant`/`Tool` call-response pairs, failure observations (`failed` / `error` / `stale`), and `https://` links inside compacted summaries.

### Phase E — Control Room Product Polish & Visual Verification
- **`crates/rusted-ui/src/assets.rs`**: Fixed `LearningOverview` field bindings (`browser_profile`, `active_learning_session`, `last_learning_update_epoch_secs`) and added `Active Task Skills` display in `renderLearning()`.
- **`crates/rusted-api/src/axum_router.rs`**: Added `/favicon.ico` (`204 No Content`) route to eliminate browser console `401` errors.

---

## 2. Verification Matrix (Honest Status Separation)

### Automated-Tested (Workspace Gates)
- `cargo fmt --all -- --check` -> **exit 0**
- `CARGO_BUILD_JOBS=2 cargo clippy --workspace --all-targets --locked -- -D warnings` -> **exit 0**
- `CARGO_BUILD_JOBS=2 cargo test --workspace --locked` -> **exit 0** across all 11 crates (`rusted-agent`: 8, `rusted-api`: 14, `rusted-app`: 35 + 2 ignored live/visual tests, `rusted-vm`: 27 + 2 guest-agent, `rusted-workspace`: 17, plus `rusted-inference`, `rusted-policy`, `rusted-storage`, `rusted-tools`, `rusted-types`, `rusted-ui`).

### Live-Tested (CUDA RTX 3050 + QEMU/KVM + Brave Browser `159.1.101.66`)
- **Command 1 (Scenarios 1–5):**
  `CUDA_HOME=/usr/local/cuda-13.4 ... RUSTED_AI_CONFIG="$PWD/state/vm-runtime/e2b-demo.toml" CARGO_BUILD_JOBS=2 cargo test --release -p rusted-app --features cuda --test live_mvp_acceptance --locked -j1 live_mvp_gemma4_e2b_persistent_egress_and_browser_acceptance -- --ignored --nocapture`
  - **Exit 0** (`499.35s`)
  - CUDA load: `6611ms` (Gemma 4 E2B Q4_K_M + BF16 vision projector)
  - **Scenario 1 (`task-1797456140-1`)**: Learned Brave `Ctrl+L` address bar focus -> `lesson-task-1797456140-1-1797456186` (`verified=true`, `conf=0.90`, `refs=["art-1797456168-2"]`) -> promoted skill `brave-navigation-how-to-focus-the-address-bar-in v1`.
  - **Scenario 2 (`task-1797456226-2`, `66256ms`)**: Retrieved and recorded relevant Brave skill, opened `https://doc.rust-lang.org/cargo/commands/cargo-test.html` in Brave, visually read the documentation screenshot, and explained `--workspace`.
  - **Scenario 3 (`task-1797456293-3`, `54491ms`)**: Executed Brave honeybee image search (`artifacts=2`, `gui_actions=2`, `conv_msgs=5`).
  - **Scenario 4 (`task-1797456347-4`)**: Verified Pause / Steer / Resume / Cancel, persistent `rustedtap0` + `NftablesHostFirewall` (`allow`), loopback Axum Control Room HTTP `200 OK` (`127.0.0.1:40717`), and 5s QMP scheduler (`status=Live`, `screenshots=45`, `latest_id=shot-45`, `latest_bytes=652766`).
  - **Scenario 5 (Restart Persistence)**: Clean `runtime.shutdown()` and `ApplicationRuntime::start` restart on the same SQLite + `agent-memory` state preserved `task-1797456140-1` (`subtasks=3`, `skills=1`, `lessons=1`), Brave `159.1.101.66`, and outbound guest connectivity.
- **Command 2 (Scenario 6 — 105-Frame 5s QMP Soak):**
  `... cargo test --release -p rusted-app --features cuda --test live_mvp_acceptance --locked -j1 live_mvp_105_frame_screenshot_soak -- --ignored --nocapture`
  - **Exit 0** (`657.45s`)
  - Captured `unique_captures=105` over `520s` at 5s intervals; ring buffer held `ring_len=100` with `shot-1` evicted; `clear_vm_screenshots()` + manual `capture_vm_screenshot()` succeeded (`manual_bytes=34188`).

### Visually Verified (Playwright Chromium Against Live Loopback Control Room)
- Served live Control Room via `control_room_server_and_dom_smoke` (`http://127.0.0.1:44917/`) and captured Playwright Chromium screenshots at `1280x800` (`140,166` bytes) and `1920x1080` (`145,618` bytes).
- Verified `Chat` default tab, `Operator` / `Assistant` / `Verified Evidence` Markdown & clickable link rendering, `Tasks` sidebar, `Live Environment` 5-second countdown & thumbnail strip, and collapsed-by-default `System Telemetry` with zero overlapping panels.

### Incomplete / Known Remaining Limitations
- In Playwright visual QA, the mock guest (`FakeGuestClient`) returned an 8-byte placeholder rather than a real PNG, so the live VM canvas showed the alt-text placeholder in that mock-backed capture (real PNG rendering was separately verified via `live_mvp_acceptance` `652766`-byte QMP frames).
- Interactive modal clicks (`Edit` lesson modal, `Plan` / `Trace` / `Learning` tab switching) were verified by `rusted-ui` / `rusted-api` unit/router tests rather than a separate multi-click Playwright E2E script after the `/favicon.ico` route addition.
- `crates/rusted-app/artifacts/` and `crates/rusted-app/data/` remain untracked and untouched.
