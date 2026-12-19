# RUSTED AI execution audit · 2026-12-19

Baseline 30ac9f9. Severity describes the baseline. P0 blocks the live loop, P1 affects correctness or isolation, P2 affects usability and P3 covers refinements. See [execution evidence](docs/PROJECT_STATUS.md) for verification scope.

| Subsystem | Current state | Defect / missing capability | Required action | Verification |
|---|---|---|---|---|
| Desktop and API | Tao/Wry launches Axum, headless mode shares service and shutdown | P0 existing processes have complementary degraded readiness | Require model and guest in one runtime | Session health on 18484 and 18485 |
| Inference | Embedded GGUF, native calls, tool IDs, bounded empty EOS recovery | P1 ambiguous duplicate IDs, P0 actual tool latency unknown | Reject ambiguous calls and benchmark | Parser, adapter, Gemma smoke |
| Planning and policy | TaskRecord authorizes steps, grants gate copy-back, approval resumes dispatch | P1 text-only final may bypass requested action, unresolved blockers at limit | Gate finalization on evidence | Orchestration and policy tests |
| Files | App sends SyncWorkspace to the filename, reads via cat | P0 real sync creates a directory containing payload.bin. Fake client flattens it. Lossy UTF-8 could hide byte differences | Use confined WriteFile and ReadFile, check acknowledgement and exact bytes | Guest handler and round-trip tests |
| GUI, browser, clipboard, shell | Typed executor with bounded guest calls and screenshots | P1 successful capture alone cannot prove semantic success | Validate per objective in a disposable guest | Live visual tests outstanding |
| Network and workspace | SSH management, Unix QMP, broker and capability checks | P1 persistent egress option conflicts with task-only baseline | Keep disabled, verify host enforcement before network work | No firewall changes or outbound tests |
| Memory, plan and learning tools | Local hierarchy and lesson handling, compacted transcript | P1 model-supplied lesson confidence is not verification | Review promotion and replay independently | Learning and compaction tests |
| Storage | SQLx migrations 0001–0003, task recovery, invocation and audit records | P1 write/read correlation needs explicit evidence | Persist paired step and call identifiers | Inspect task detail and reopened SQLite |
| UI | UI and Axum both use control_room_event | P2 generated links labeled verified without proof | Label as model output | UI and router tests |
| Diagnostics | Separate benchmark and smoke targets | P3 results depend on backend and host load | Record conditions per run | No extrapolation from prior runs |
