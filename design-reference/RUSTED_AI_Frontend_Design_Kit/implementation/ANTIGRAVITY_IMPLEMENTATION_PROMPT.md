# Antigravity implementation brief — RUSTED AI desktop frontend

You are working in the existing RUSTED AI repository. Implement the approved desktop interface in the existing application. This is a real native desktop/system-window experience, not a marketing website and not a static dashboard mockup.

## Workspace and source of truth

Repository path:
`$HOME/Acadimics/3.Semister3/Projects/RustedAI (Unsensored AI Harness RUST)/Rusted-AI`

Design kit: extract this ZIP into the repository as `design-reference/RUSTED_AI_Frontend_Design_Kit/` (or another clearly named, non-source directory) and use:
- `reference/rusted-ai-approved-ui-reference.png` — approved layout and visual reference.
- `brand/rusted-ai-mark.svg` — vector brand mark.
- `design/design-tokens.json` — visual tokens.
- `design/layout-spec.md` — layout and responsive rules.
- `design/interaction-contract.md` — required behavior and data rules.

The approved screenshot is a visual target, not permission to hard-code its content. Recreate the interface with real components and real application state.

## Non-negotiable repository and architecture rules

1. First inspect the current workspace, `Cargo.toml` files, crate boundaries, existing UI entry points, API routes, state stores, event stream, runtime/orchestrator interfaces, and desktop window shell. Identify the exact current framework and its supported native-window capabilities. Do not assume a web stack or invent a second application shell.
2. Keep first-party application code Rust. Follow the existing Leptos/Rust UI architecture and established conventions. Use CSS/assets only where the current UI stack already supports them. Do not replace the architecture with React, Electron, Tauri, or a browser-only web app.
3. Preserve the working inference implementation, Gemma 4 loading, CUDA/CPU paths, structured tool output, policy layer, and existing API contracts. Do not redesign the backend to make the UI easier.
4. The QEMU/guest/VM runtime is frozen and verified. Do not modify QEMU configuration, guest image, cloud-init, TAP/networking, firewall/NAT, SSH, guest agent, desktop service, VM supervisor, or provisioning. Integrate with existing interfaces only.
5. Do not add Ollama, hosted inference, cloud model endpoints, remote telemetry, swarms, or subagents. Do not introduce new runtime dependencies without proving they are necessary and compatible with the existing lockfile.
6. Preserve every existing user modification. Start with `git status --short`, inspect the current diff, and identify pre-existing uncommitted files. Never run `git reset --hard`, `git clean`, destructive checkout, broad restore, or `git add -A`. Never overwrite a user's existing UI work without merging it deliberately.
7. Do not commit or push unless explicitly requested. Work in small, reviewable phases and report changed files and tests.

## Product objective

Build RUSTED AI as a low-glare, graphite-and-blue **Autonomous Operations Console**. It must communicate:
- what task is running;
- what the agent can actually see in its VM;
- which plan/subgoal/action is active;
- what tool was invoked and what happened;
- what needs human approval;
- actual host/GPU/inference/guest resource use;
- whether the system is healthy, stale, disconnected or unavailable.

This must look like a carefully engineered desktop control system, not generic AI SaaS, not a chatbot with a terminal bolted on, and not an AI-generated dashboard full of decorative cards.

## Visual target

Match the reference composition and hierarchy:

- **Header:** RUSTED AI mark and wordmark; actual connection; GPU; host RAM; VM state; uptime; Pause/Resume; Refresh; Settings; Profile.
- **Left region:** Tasks / New Task / task list; VM Files browser; Quick Actions; System Health.
- **Centre region:** Live Environment / VM desktop; zoom and fit; fullscreen; screenshot; split or detach; Screenshot History.
- **Right activity region:** AI Activity with Reasoning Summary / Execution Trace, Plan and Logs; real subgoal timeline and selected-step detail.
- **Far-right telemetry region:** Resource Usage, Temperatures, Power & Utilization, Inference Metrics, VM Metrics.
- **Bottom dock:** task composer, attachment action, Run/Stop, execution mode, approval policy, model selector.

Use the design tokens. The latest approved direction is matte graphite/navy and blue-grey, with restrained cyan/blue active accents. Metal is only a subtle edge/material cue. Do NOT use heavy brushed-steel textures across the whole UI, reflective chrome, bright silver panels, large diagonal reflections, excessive neon/glow, glassmorphism, giant gradients, noisy backgrounds, or excessive card nesting. Keep the VM screen large and visually dominant.

Use a restrained, consistent icon set already present in the repository. No emoji icons. Do not use random icon libraries or draw decorative icons when the project already has an icon convention. Typography should be compact but legible; use the system font stack or an existing bundled font. Do not download fonts or assets at runtime.

## Layout and resizing requirements

The screenshot is 1536 × 1024, but do not build a fixed 1536px canvas. Preserve the relative layout at the user's normal desktop size and make it robust when the native window is resized.

- Wide desktop: four-region grid, roughly 18% Tasks/Files, 42% VM, 21% Activity/Logs, 15% Telemetry; tune minimums and gaps so content stays usable.
- Medium width: keep VM primary; collapse Activity and Telemetry into accessible, switchable inspector tabs or a collapsible inspector. No feature may become unreachable.
- Narrow window: compact navigation rail plus a single selected workspace panel with explicit Tasks, VM, Activity, Telemetry and Logs navigation. Retain command composer and essential execution controls.
- Use CSS grid/flex with `minmax(0, ...)`, `min-width: 0`, `min-height: 0`, content-aware overflow and independently scrollable panels. Avoid hard-coded absolute positioning for the primary layout. No overlapping, clipping, off-screen controls, horizontal page overflow, or unreadably tiny text.
- Maintain the actual VM aspect ratio. Default to `contain`/fit; provide fit, fill and zoom controls. Don't stretch the remote desktop.
- Header and command dock should remain accessible while inner panel content scrolls. Support resizing at multiple widths/heights and high-DPI scaling.
- Implement true VM fullscreen within the desktop app window. Implement a separate native pop-out window for the VM view only if the existing shell supports secondary native windows. If not, implement an actual detachable/resizable in-app pane and clearly document the limitation. Do not fake pop-out with a static overlay or browser tab.
- Set an appropriate minimum native window size only if required by existing shell constraints; still provide a compact layout below normal desktop dimensions.

## Implement every visible control

### Header
- Logo/wordmark: opens About/product info only if that view exists; otherwise keep it a brand element, not a fake button.
- System Online: actual API/agent connection state; tooltip/details include last successful health check and reconnecting/error states.
- GPU chip: real device name, memory used/total and utilization if available; opens telemetry details.
- RAM chip: real host RAM used/total and percentage.
- VM chip: real VM name/status/readiness from existing supervisor/health interface.
- Uptime: calculate from a real session/process start timestamp.
- Pause/Resume: call existing orchestrator pause/resume if supported. If unsupported, show disabled `In progress` with reason; never fake a paused state.
- Refresh: actual status/telemetry refresh with loading, success timestamp and error state.
- Settings and Profile: functional menus and navigation. Do not leave buttons inert.

### Tasks and files
- New Task opens/focuses the prompt composer; validate empty input and submit through the real task API/orchestrator.
- Task list is populated only from actual persisted/current sessions. Selecting a task loads its details, actual status, timing and logs. Empty state when no tasks exist.
- VM file browser reads the actual guest through existing APIs. Path navigation, refresh, expand/collapse, file/folder selection and context actions must work. Respect guest filesystem boundaries and approval rules. Do not display a fabricated sample tree.
- Quick actions: Open Terminal, Browser, Screenshot and File Manager must invoke the real VM actions. Restart VM and Stop Task must ask for confirmation and invoke actual lifecycle/task operations. Disable actions when VM/task is not in a suitable state and explain why.

### Live Environment
- Render the actual remote desktop/video/screenshot source already provided by the application. If a live stream is unavailable, show the most recent real screenshot with its capture timestamp and a clear stale/disconnected label. If neither exists, show a proper empty/error state—not a stock Ubuntu screenshot.
- Zoom dropdown, Auto-fit, fullscreen, snapshot capture and split-view controls work.
- Fullscreen must have a reliable exit path (Escape and visible control). Pop-out behavior must respect the native app shell as described above.
- Screenshot History includes only genuine captured screenshots; selecting one opens it, View All opens the real gallery, and export/save uses actual stored bytes. No repeated generated thumbnails.

### AI Activity / execution trace
- Provide tabs or segmented navigation for **Execution Trace**, **Plan**, **Reasoning Summary**, and **Logs**.
- Execution Trace subscribes to real orchestrator events; each event has an actual status, timestamp and duration where available. Support queued, running, awaiting approval, completed, failed and cancelled states.
- Plan displays only the real structured plan/subgoals generated for that task. Selecting a subgoal opens its description and execution details.
- Reasoning Summary displays concise model-produced rationale, decisions, action proposals and observations that the system actually emits. Do not claim to expose raw hidden chain-of-thought and do not fabricate internal monologue.
- Tool activity must identify the real tool and show sanitized input/output, result, approval status and error details as appropriate.
- Approval-required actions must show a clear request with Approve / Reject controls connected to the existing Rust policy/approval API. No UI-only approval bypass.

### Logs
- Show real, timestamped application/orchestrator/VM logs. Use severity styling and source labels.
- Implement filter, search, pause/resume autoscroll, clear-view and copy/export.
- Clear-view must clear only the rendered view/filter buffer, not delete persistent logs. Confirm any separate destructive log deletion if that capability exists.
- Handle high-volume output without freezing the UI; use bounded rendering/virtualization where appropriate.

### System Telemetry — no fake metrics
Each number must come from a real telemetry source and show a unit, scope, update timestamp/age, and stale/unavailable state. Distinguish host, GPU, inference and guest VM values.

- Resource Usage: host CPU, host RAM, GPU utilization, VRAM use/total. Read from existing host telemetry or appropriate local OS/NVIDIA interfaces.
- Temperatures: GPU temperature and CPU temperatures only when sensors genuinely report them. Clearly distinguish CPU package, average and maximum when the source supports those meanings. Do not invent VRAM temperature; show unavailable when unsupported.
- Power & Utilization: GPU draw and CPU package power only when available. Mark derived total as an estimate with methodology, or omit it. Never claim exact total system power from incomplete sensors.
- Inference Metrics: TTFT, prompt/completion tokens, decode latency and tokens/s from actual inference instrumentation. During idle, show `Idle` plus last-run timestamp or `—`; don't animate a pretend live metric.
- VM Metrics: guest CPU, RAM, disk and network only from the guest agent/metrics API. If not implemented or not reported, show `In progress` or `Unavailable` with the specific reason. Do not substitute host metrics and label them as VM metrics.
- All metrics need explicit states: Live, Stale, Unavailable, In progress, Error. A failed poll must not leave old data looking live. Use bounded polling/event streams and cancel subscriptions on component teardown.

### Bottom composer and run controls
- Multiline task input with clear placeholder; keyboard shortcuts and validation; attachment picker that actually attaches supported files and shows attachment names/removal.
- Run sends the user objective through the real orchestrator; loading and disabled states prevent duplicate submits.
- Stop/Cancel only when a real task is active and supported.
- Execution Mode options must come from implemented modes. Do not show options that aren't backed by the runtime.
- Approval Policy options must map to real policy configuration and be enforced in Rust. UI settings cannot expand agent authority by themselves.
- Model selector lists only locally available models supported by the current inference backend. No fake alternatives or cloud models.

## Live interactions and polish

For every enabled interactive surface:
- pointer cursor where appropriate;
- visible hover treatment (subtle background/border/accent change, not a huge glow);
- pressed/active state;
- selected state;
- loading state;
- disabled state plus reason;
- keyboard focus ring and accessible label;
- tooltip on icon-only controls;
- keyboard activation and sane tab order.

Hover interactions must not cause layout shifts. Do not scale cards on hover or change panel dimensions. Menus/dialogs must stay within the native window bounds, close on Escape/outside click where suitable, and preserve focus. Avoid animation that makes the UI tiring or reduces responsiveness. Respect reduced-motion settings.

## Engineering approach — work in stages

**Stage 0 — audit (do not code during the audit):** inspect current code and git status. Produce a short map of existing UI entry points, API calls/events, current desktop shell, telemetry sources, supported action list, and missing endpoints. Identify every existing uncommitted change and preserve it. Do not ask me to repeat information already present in the repository. After the audit, continue through the implementation stages without waiting for another prompt unless a genuine destructive/security decision or missing native-shell capability blocks safe progress.

**Stage 1 — structure and visual foundation:** implement design tokens, brand mark, desktop window layout, panel components, responsive grid, shared controls, and empty/loading/error states. Use the reference screenshot as the target. Run format/build checks.

**Stage 2 — live functionality:** connect tasks, files, VM display, screenshots, task composer, quick actions, execution trace, plan, approvals and logs to existing Rust APIs/events. Implement only the narrowest missing API adapters needed to expose already-existing runtime data. Do not alter the frozen VM implementation.

**Stage 3 — telemetry:** wire real host/GPU/inference/guest sources. Build source-aware metric state and stale/unavailable handling. Do not create fake fallback values.

**Stage 4 — native window behavior and responsive QA:** verify fullscreen, pop-out/detach, aspect ratio, resizing, scroll containment, high-DPI, focus, keyboard accessibility and all panel breakpoints.

**Stage 5 — end-to-end verification:** run the application as a native desktop window using the existing launch path. Test every button, menu, dropdown, hover, tooltip, keyboard interaction and state transition. Test with VM offline, VM online, no active task, active task, approval pending, inference idle, inference active, telemetry unavailable, and API disconnected. Confirm that failures are understandable and no fabricated values appear.

## Required acceptance checklist

Do not call the work complete unless all applicable items pass:

- [ ] Native application window launches using the existing app shell; not a browser-only page.
- [ ] Desktop layout closely matches the reference at 1536 × 1024.
- [ ] Layout remains usable at 1440 × 900, 1280 × 800, 1024 × 768 and a smaller supported window size.
- [ ] No overlapping, clipped, inaccessible or off-screen controls; no horizontal overflow.
- [ ] VM view uses actual source, correct aspect ratio, fullscreen and supported pop-out/detach.
- [ ] Every task, file-browser and quick-action control works or is visibly disabled with a real reason.
- [ ] Execution trace, plans, rationale summaries, approvals and logs are real application data.
- [ ] Telemetry values are source-backed, timestamped and correctly scoped; absent metrics show `Unavailable`/`In progress`/`—`.
- [ ] No sample data, random numbers, fabricated tasks, simulated activity, fake temperature/power/usage or static screenshot thumbnails masquerading as live content.
- [ ] Pause/resume/stop/restart and policy changes invoke real backend operations and handle errors.
- [ ] Hover, focus, active, disabled, loading, success, warning and error states are implemented consistently.
- [ ] Keyboard navigation, Escape behavior, tooltips, focus management and reduced-motion are checked.
- [ ] No VM infrastructure, inference architecture, security policy or user changes were accidentally modified.
- [ ] `cargo fmt --all -- --check`, relevant `cargo test`, and `cargo clippy` pass for the changed workspace scope.

## Completion report

At the end, report:
1. Files changed and why.
2. Each UI control and the exact backend method/event it uses.
3. Telemetry source for every displayed metric and which metrics remain unavailable/in progress.
4. Native fullscreen/pop-out support and any shell limitation.
5. Responsive sizes tested.
6. Exact commands/tests run and results.
7. Remaining gaps—do not hide them behind a polished screenshot.

If any capability is absent from the backend, do not fake it. Mark it `In progress` in the UI and list the missing contract and the smallest safe integration work required. Do not silently claim completion.
