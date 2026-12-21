# Release notes

## 1.0.0 · 2026-12-21

The first packaged RUSTED AI release provides a CPU build for x86-64 Linux with a browser-based Control Room. [Download the archive and checksum](https://github.com/Ashwath-Raj/Rusted-AI/releases/tag/v1.0.0) and follow [setup.md](setup.md).

### Included

- A per-user installer, launcher, configuration template and offline file checks. The optional model download checks the pinned weights, projector and metadata.
- A guest setup disc generator, three Linux guest tools, and an opt-in host TAP and firewall setup step.
- Local model inference and screenshot interpretation, typed tool requests and policy review, disposable guest execution and persistent task evidence.
- A workflow graph with checks for changed desktop layouts. Compatible editors and spreadsheet applications can be discovered from desktop registrations and accessibility controls.
- GUI spreadsheet entry, chart placement and save-dialog handling. Read-only verification checks the native file and visible chart. Consistent numeric units are carried into the heading.

### Operating limits

- The binary archive uses the CPU and a local browser. Native desktop and CUDA builds are available from source. The [earlier live GUI results](https://github.com/Ashwath-Raj/Rusted-AI/blob/v1.0.0/docs/GUI_SPREADSHEET_ACCEPTANCE_2026-12-21.md) used CUDA.
- Model files and an Ubuntu guest are separate prerequisites for autonomous tasks. Task-specific decisions still require operator review.
- Use a dedicated, disposable X11 desktop. Arbitrary apps, Wayland-only sessions and arbitrary web tables are outside the verified configurations.
- Automatic chart bounds and column widths follow the spreadsheet application's defaults. Check the axis scale before interpreting a chart.
