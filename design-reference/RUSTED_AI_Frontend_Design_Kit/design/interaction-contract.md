# Interaction and data contract

Every visible control must have a real action, a meaningful disabled state with an explanation, or be omitted. No decorative buttons, dead links, inert toggles, sample tasks, fabricated charts, or hard-coded changing values.

## Header

- Connection indicator: reflect the actual local API/agent connection; tooltip shows connected/disconnected/reconnecting and last successful update. Clicking opens diagnostics/status details.
- GPU and host RAM chips: show live host values only when a source exists; open the relevant telemetry detail.
- VM chip: display actual guest lifecycle/readiness; open VM details.
- Uptime: derive from the real process/session start timestamp.
- Pause/Resume: invoke the real orchestrator pause/resume capability. If unsupported, mark `In progress`/disabled with a clear reason; do not simulate it.
- Refresh: trigger a genuine telemetry/status refresh; show loading and error states.
- Settings/profile: open implemented settings/account/about menus; do not leave empty menus.

## Tasks and files

- New Task: focus/open the task composer and create a task only on submit.
- Task cards: select a real task/session and show its actual status, timing and history.
- File browser: list and navigate the guest filesystem through the existing approved VM/file APIs. Refresh, expand/collapse, path navigation and file actions must use real results. Respect filesystem boundaries and approvals.
- Quick actions: Open Terminal, Browser, Screenshot and File Manager target the actual guest. Restart VM and Stop Task require confirmation and use real lifecycle/task commands.

## Live environment

- Display the actual VM desktop stream or latest real screenshot with freshness timestamp. Never use a stock desktop image as runtime content.
- Zoom selector, fit-to-window, fullscreen, screenshot capture and split-view controls must work.
- Fullscreen must expand the VM view within the current native window. Pop-out must open a separate native application window if the existing desktop shell supports secondary windows; otherwise implement a real detachable/resizable pane and clearly document the limitation. Do not open a fake browser tab or duplicate a static image.
- Screenshot history contains only captured screenshots. Selecting a thumbnail opens that capture; view-all opens a real gallery. Capture/save/export actions must work.

## Agent activity

- Execution trace shows actual task lifecycle events and actual subgoal states: queued, active, awaiting approval, completed, failed, cancelled.
- Selecting a step shows its real inputs, tool call, concise action rationale, output/observation, timestamps, duration and error details when available.
- Plan view displays the structured plan and subgoals emitted by the application/model. Do not invent plan entries.
- Reasoning view must expose concise model-generated rationale summaries, structured decisions, action proposals and observations—not hidden chain-of-thought or fabricated internal thoughts.
- Logs are real structured application/agent/VM logs. Support level filters, search, pause/resume autoscroll, copy/export and clear-view. Clear-view must not delete the underlying log history unless there is an explicitly separate, confirmed destructive operation.

## Telemetry

Separate **host**, **GPU**, **inference**, and **guest VM** telemetry. Each field needs a real source, unit, timestamp/age and an unavailable/error state.

- Host CPU/RAM: OS metrics source.
- GPU utilization, VRAM, temperature, power: NVIDIA driver telemetry (`nvidia-smi` or existing Rust telemetry adapter) where supported.
- CPU/GPU thermals and package power: hardware sensors only where available. Never substitute estimates without labelling them as estimates.
- Inference TTFT, decode latency, tokens/s, prompt/completion counts: actual inference request instrumentation. Idle state shows last-run data with its timestamp or `—`, not a live-looking number.
- Guest CPU/RAM/disk/network: guest agent/metrics endpoint only. If the guest does not report a metric, show `Unavailable` or `In progress` with an explanation.
- Stale values must be visibly marked stale; polling failures must not leave old values looking live.

## Composer and execution controls

- Prompt editor supports keyboard submission, multiline text, attachment selection and clear validation.
- Run invokes the real orchestrator. While running, state and controls change based on the task lifecycle. Stop/cancel only when supported.
- Execution mode, approval policy and model selectors must be populated from supported backend capabilities/configuration. Never show options that do not exist.
- Policy changes must be validated by the Rust authorization layer; the UI cannot grant itself additional authority.

## Accessibility and desktop behavior

- Every hover affordance also has keyboard focus, tooltip/accessible label and a visible focus ring.
- Use pointer, hover, pressed, selected, loading, disabled, success, warning and error states consistently.
- Support keyboard navigation, sensible tab order, Escape to close transient menus/dialogs, and minimum hit targets around 32–36px.
- Respect operating-system reduced-motion preference. Tooltips must not be the only source of critical information.
