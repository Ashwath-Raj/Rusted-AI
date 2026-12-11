# RUSTED AI — approved desktop layout

Reference: `../reference/rusted-ai-approved-ui-reference.png` (1536 × 1024 RGBA).

## Visual hierarchy

1. The live VM desktop is the primary focal area.
2. Task/file navigation sits on the left.
3. Agent execution trace and live logs sit to the right of the VM.
4. Host/guest/inference telemetry is in a dedicated far-right column.
5. The command composer and execution policies occupy a persistent bottom dock.

## Main regions

- **Top status strip:** logo/product identity; host connectivity; GPU; host RAM; VM state; uptime; pause/resume; refresh; settings; profile.
- **Left rail/column:** task queue and history; VM file browser; quick actions; system health.
- **Centre column:** live VM display; view controls (zoom, fit, fullscreen, screenshot, split/detach); screenshot history.
- **Agent inspector:** execution trace; plan/subgoals; action/rationale summaries; tool invocation and observation details; logs.
- **Telemetry column:** resource use; temperatures; power/utilization; inference metrics; VM metrics.
- **Bottom dock:** task prompt; attachments; run/stop; execution mode; approval policy; selected model.

## Proportions and resizing

The supplied 1536 × 1024 image is a composition reference, not a fixed-size canvas. Preserve its relative priorities, not its pixel dimensions.

At wide desktop widths, use a four-region CSS grid approximately equivalent to 18% / 42% / 21% / 15%, with sensible minimums and 10–14px gutters. Suggested desktop minimums: left 250px, live view 420px, agent inspector 270px, telemetry 215px. Use `minmax(0, ...)`, `min-width: 0`, and `min-height: 0` to prevent grid overflow.

At medium widths, keep the live VM dominant and turn the agent/telemetry inspector into accessible tabs or a collapsible dock; do not silently remove functionality. At narrow widths, use a compact navigation rail and a single active workspace pane with explicit tabs for Tasks, VM, Activity, Telemetry, and Logs. All controls must remain reachable. Never solve resizing by shrinking text to unreadable sizes or by allowing panels to overlap.

Use a resizable application layout where appropriate. Keep the header and command dock visible; allow the content panels to scroll independently. The live VM aspect ratio should follow its actual remote desktop resolution, with contain/fit behavior by default and optional fill/zoom.

## Surface treatment

Use low-glare graphite/navy panels and restrained blue/cyan accents. Brushed-metal cues are subtle edge highlights, not large reflective textures. Avoid mirror chrome, bright silver panels, heavy gradients, glassmorphism, decorative noise, oversized glow, and generic AI-dashboard ornamentation.
