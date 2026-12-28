# RUSTED AI — Control Room Functional Specification

**Status:** Owner-approved UX defaults applied in `crates/rusted-ui`. See [verification evidence](../PROJECT_STATUS.md).
**Date:** 2026-12-09  
**Governing ADRs & Rules:**
- [`ADR-0005`](../decisions/ADR-0005-LEPTOS-AXUM-CONTROL-ROOM.md) (Leptos + Axum local-only Control Room)
- [`ADR-0006`](../decisions/ADR-0006-WORKSPACE-BROKER.md) (Task-scoped workspace broker; no live host mount)
- [`THREAT_MODEL.md`](../security/THREAT_MODEL.md)
- [`.agents/rules/02-control-room-owner-input-gate.md`](../../.agents/rules/02-control-room-owner-input-gate.md)

> [!IMPORTANT]
> This document defines **functional capabilities, API/data contract mappings, and security invariants only**. It is **not** `CONTROL_ROOM_UX_SPEC.md` and intentionally omits screen layouts, visual design, CSS, navigation, and interaction flows. Per the owner-input gate, `crates/rusted-ui` implementation and `CONTROL_ROOM_UX_SPEC.md` must not begin until the project owner completes the UX interview in Section 3.

---

## 1. Functional Capability to `rusted-api` Contract Mapping

Console operations use `rusted_api::ControlRoomService` and its HTTP/SSE transport. Projects use `rusted_api::ProjectService`. The Leptos renderer consumes typed views and sends form actions through the local Axum server. It has no direct database, inference or guest access.

| Functional Capability | Requirement IDs | `ControlRoomService` / Endpoint | Request / Query Contract | Response / Event Contract | Functional Semantics & Bounds |
|---|---|---|---|---|---|
| **Submit natural-language task** | FR-001, FR-011 | `submit_task` (`POST /api/v1/tasks`) | `SubmitTaskRequest` (`objective`, optional `workspace_grant_id: Option<GrantId>`, optional `workspace_mode: Option<WorkspaceAccessMode>`) | `VersionedContract<TaskSummary>` (`201 Created`) + `ControlRoomEvent::TaskCreated(TaskSummary)` | Rejects empty/whitespace objectives, objectives `> MAX_OBJECTIVE_LEN` (16,384 bytes), and objectives matching `contains_potential_secret`. Accepts only pre-registered `GrantId` references, never raw host paths. |
| **List & filter task history** | FR-013 | `list_tasks` (`GET /api/v1/tasks`) | `TaskListQuery` (`states: Option<Vec<TaskState>>`, `limit: Option<usize>`, `offset: Option<usize>`) | `VersionedContract<Vec<TaskSummary>>` (`200 OK`) | Caps `limit` to `1..=MAX_TASK_LIST_LIMIT` (200). Returns redacted `objective` and `terminal_summary` plus `pending_approval_count`. |
| **Inspect task plan, audit, & outcomes** | FR-012, FR-013, FR-014 | `get_task_detail` (`GET /api/v1/tasks/{id}`) | Path `TaskId` | `VersionedContract<TaskDetailView>` (`200 OK`) | Returns `summary: TaskSummary`, `plan: Option<TaskPlan>`, `approvals: Vec<PersistedApproval>`, `audit_events: Vec<TaskAuditEvent>`, and `artifacts: Vec<ArtifactSummary>`. Preserves failure/blocked/partial/timed-out diagnostic summaries. |
| **Human approval / rejection** | FR-009, FR-016 | `submit_approval` (`POST /api/v1/tasks/{id}/approvals`) | Path `TaskId` + `SubmitApprovalRequest` (`task_id`, `step_id`, `decision: ApprovalDecision`, `reviewer_note: Option<String>`) | `VersionedContract<TaskSummary>` (`200 OK`) + `ControlRoomEvent::ApprovalResolved(ApprovalRecord)` | Verifies `payload.task_id == path_task_id`, enforces `MAX_REVIEWER_NOTE_LEN` (2,048 bytes) and `contains_potential_secret` rejection. |
| **Cancel active task** | FR-009, FR-014 | `cancel_task` (`POST /api/v1/tasks/{id}/cancel`) | Path `TaskId` | `VersionedContract<TaskSummary>` (`200 OK`) + `ControlRoomEvent::TaskStateChanged` | Transitions active task to `TaskState::Cancelled` and records an audit event. |
| **Inspect screenshots & diff artifacts** | FR-008, FR-013 | `get_artifact` (`GET /api/v1/tasks/{id}/artifacts/{artifact_id}`) | Path `TaskId` + `ArtifactId` | `ArtifactPayload` (`summary: ArtifactSummary`, `bytes: Vec<u8>`) | `ArtifactSummary` exposes `artifact_id`, `task_id`, `step_id`, `kind`, `media_type`, `sha256_hex`, `byte_len`, `created_at_epoch_secs`—omitting host storage paths. |
| **Live supervision event stream** | FR-008, FR-009, FR-013 | `subscribe_events` (`GET /api/v1/events`, SSE) | Optional `TaskId` scope | `broadcast::Receiver<ControlRoomEvent>` | Delivers `TaskCreated`, `TaskStateChanged`, `PlanAttached`, `ApprovalRequested`, `ApprovalResolved`, `ToolStepCompleted`, `ArtifactAvailable`, `AuditEventAppended`, and `ConnectionStatus { connected, lagged_count }`. |
| **Subsystem readiness & health** | NFR-005 | `health` (`GET /api/v1/health`) | None | `VersionedContract<HealthReport>` (`200 OK`) | Exposes `status: HealthStatus` (`Healthy | Degraded | Unavailable`), `active_tasks`, `pending_approvals`, `vm_ready`, `inference_ready`—omitting QMP, SSH, and host FS internals. |

---

### Operator evidence

The Learning inspector includes a separately scrollable, read-only knowledge graph at `GET /ui/memory`. It requires the local browser session and can be framed only by the same origin. The graph supports node focus, search, expansion, manual refresh, and links to task evidence. It shares the learning snapshot with `/ui/api/learning`. The workflow projection reads up to 128 completed tasks, with up to 32 successful tool names per task, and joins the relevant layout observations, notes and skills. Desktop workflows are grouped by observed application, objective digest and tool sequence. Matching sequences share a node and a count. The workflow shows any retained shortcuts. Task nodes show the check outcome, evidence reference and source task when available. A sequence indicates a historical relationship and confers no new capability. The history limit does not delete audit data.

The connection indicator reports SSE connectivity. Service, inference and VM readiness come from health checks. Settings displays the configured loopback socket. Telemetry uses the header drawer at desktop width, the shared inspector between 960 and 1279 pixels, and the workspace navigation below 960 pixels.

Inference latency covers the full request. Output rate divides completion tokens by that duration, including prompt processing. A missing first-token measurement stays unset. A pending review displays the policy reason, tool, step, exact arguments and expiry. Trace exposes the ordered audit records under Developer Details.

## 2. Security & Trust-Boundary Invariants

1. **Loopback-Only Binding (`NFR-005`, `ADR-0005`):**
   - `LoopbackBindConfig` permits only `127.0.0.1` or `::1` (default `127.0.0.1:8787`). `0.0.0.0`, `::`, LAN, and public addresses are rejected at startup.
2. **Host, Origin, CSRF, and Per-Session Token Flow (`ADR-0005`, `THREAT_MODEL.md`):**
   - `ApiSecurityGuard` enforces exact `Host` matching (`127.0.0.1:<port>`, `[::1]:<port>`, or `localhost:<port>`).
   - Wildcard CORS (`*`) is forbidden. State-changing methods (`POST`, `PUT`, `PATCH`, `DELETE`) require both a matching `Origin` (`http://<allowed_host>`) and a valid `X-CSRF-Token` header.
   - The versioned API uses bearer authentication. Browser requests use an HttpOnly, SameSite=Strict session cookie. A fresh HTML task link establishes a session and offers an Open task link before reading any task data. The JSON task endpoint still rejects requests without a valid session.
   - Request bodies are bounded (`DEFAULT_MAX_BODY_BYTES` = 1 MiB) before deserialization, and errors return `RedactedErrorResponse` without leaking stack traces, secrets, or host paths.
3. **Zero Privileged Access from `rusted-ui` (`ADR-0004`, `ADR-0005`, `ADR-0006`):**
   - `rusted-ui` depends only on `rusted-types` (plus Leptos in M5).
   - `rusted-ui` must never import or invoke `rusted-vm` (QMP Unix socket, QEMU process control), guest SSH/management channels, `rusted-storage` (SQLite/SQLx), `rusted-inference` (`mistral.rs`), or raw host filesystem APIs.
   - Workspace access in `SubmitTaskRequest` is referenced strictly by opaque `GrantId` and `WorkspaceAccessMode`.
4. **Strict Separation of Execution & Evidence States (`FR-004`, `FR-005`, `FR-008`, `NFR-010`):**
   - The Control Room must preserve the distinction between:
     - **Proposed:** Model-emitted `ToolProposal` or `TaskPlan` (`PlanAttached` / `TaskState::Planning`).
     - **Authorized:** Policy-evaluated `AuthorizedToolCall` or human-approved `ApprovalRecord` (`ApprovalRequested` -> `ApprovalResolved`, `TaskState::Validating` / `AwaitingApproval`).
     - **Executed:** `ToolExecutionResult` (`ToolStepCompleted`, `TaskState::Executing`)—never treated alone as task completion.
     - **Observed:** Post-action guest/workspace evidence (`ArtifactAvailable`, `ToolExecutionResult::observed_state`, `TaskState::Observing`).
     - **Verified:** Deterministic verification outcome (`TaskAuditEventKind::VerificationRecorded`, `TaskState::Verifying` -> `Completed` / `PartiallyCompleted` / `Failed` / `Blocked`).

---

## 3. Owner UX Interview Checklist (Required Before `crates/rusted-ui`)

Per [`.agents/rules/02-control-room-owner-input-gate.md`](../../.agents/rules/02-control-room-owner-input-gate.md) and the `control-room-ux-intake` skill, the following topics must be resolved with the project owner—**asking one focused question at a time**—before authoring `docs/architecture/CONTROL_ROOM_UX_SPEC.md` or writing any `crates/rusted-ui` components:

- [ ] **Primary operator workflows:** Which end-to-end operator tasks are most frequent (submitting tasks, triaging approvals, inspecting failed/blocked runs, reviewing workspace copy-back diffs)?
- [ ] **Task visibility & history:** What summary information and filtering/sorting behavior are needed across active, awaiting-approval, and historical tasks?
- [ ] **Screen hierarchy & navigation:** How should the operator move between overview/queue views and single-task deep inspection without inventing an unapproved generic admin dashboard?
- [ ] **Live desktop & screenshot viewing:** How should post-action screenshots and artifact previews (`ArtifactAvailable` / `ArtifactPayload`) be presented alongside step timelines?
- [ ] **Approval & rejection interactions:** What risk-tier context, capability badges, diff previews, and confirmation friction are expected for `ApprovalRequested` -> `SubmitApprovalRequest`?
- [ ] **Audit log & diagnostic presentation:** How should `TaskAuditEvent` entries clearly separate proposed, authorized, executed, observed, and verified states and highlight failure/blocked reasons?
- [ ] **Keyboard & accessibility expectations:** What keyboard shortcuts, focus management, and WCAG/screen-reader expectations apply?
- [ ] **Responsive behavior & information density:** What viewport sizes/window layouts are primary, and what visual density (compact operator console vs. spacious review) is preferred?
- [ ] **Visual direction:** What aesthetic tone, typography, and color/contrast direction does the owner want?
- [ ] **Owner synthesis & spec sign-off:** Present a concise synthesis for owner correction, produce `docs/architecture/CONTROL_ROOM_UX_SPEC.md`, and obtain explicit owner approval before `crates/rusted-ui` implementation begins.

## Project screens and API

The native app starts in the Console by default. Set `start_in_projects = true` under `[control_room]` to start in Projects. The desktop worker binds and retains the configured loopback listener before navigation. A port conflict leaves the app on its startup error screen. The native entry at `GET /projects/start` sends an empty redirect with a Strict, HttpOnly session cookie. Its only destination is `/projects`. The detached VM window keeps its fixed path. A browser with no valid local cookie receives a static entry page and a Strict, HttpOnly cookie before it can read any project data.

See the [operator walkthrough](../../PROJECTS.md) and the [project state machine](PROJECT_WORKFLOW.md). Console and Projects share the session, focus styling and loopback origin. The project list and selected project title remain visible on wide screens. Small screens keep navigation and review actions reachable with keyboard and touch. Overview, Files, Changes, Checks, Handoff, History, Delivery and Private are server-rendered tabs. The active tab determines which evidence, private fields or file preview the service needs to load.

| Request | Purpose |
| --- | --- |
| `GET /projects` and `GET /projects/{id}` | List, create or inspect a project. State changes use POST with the same-origin browser session and form token. |
| `GET /projects?tab=internet` | Display the shared VM permission and how to enable or disconnect it. Console and Projects link to the same page. No probe or grant on GET. |
| `POST /projects/vm/internet` | Accept only `csrf_token`, `revision` and `action=connect` or `action=disconnect` from the local operator form. Reject stale decisions and unknown fields. Redirect to status after a verified transition. |
| `GET /projects?tab=all&search=…&page=N` | List up to 20 summaries per page in descending activity order, with the project ID as the tie breaker. Optional literal name or ID search spans all projects. The regular page sidebar reads up to eight summaries, including the active project. |
| `POST /projects/intake` and `POST /projects/{id}/intake` | Multipart local brief, optional references or editable speech transcript. Transcription cannot implicitly create or approve work. |
| `POST /projects/{id}/upload` | Local reference, single file, ZIP or diff. A candidate requires separate review. |
| `GET /projects/{id}/screen/{item}` | A saved, project-scoped preview PNG with browser session and content checks. The thumbnail and keyboard-accessible full-size view use the same evidence. This route does not capture the current screen. |
| `POST /projects/{id}/play` | Synthesize the current summary after checking the session, form token and project revision. The browser form uses `display=inline` to keep the player and transcript on Checks. Other calls receive WAV. |
| `GET /api/v1/projects` and `GET /api/v1/projects/{id}` | Project summaries or a typed `ProjectView`. The API includes the complete journal and check reports. |
| `GET /projects/{id}?tab=files&search=term&file=path` | Filter by a literal, case-insensitive path fragment. A selected preview must belong to the current snapshot. |
| `GET /projects/{id}?tab=changes&change=N` | Display the comparison at zero-based index N. The first item is labelled #1. In a pending review, display only its scoped comparison. Diff previews stop after 1,500 lines or 192 KiB. |
| `GET /projects/{id}?tab=history&through=N` | Up to 40 events through the indicated revision. |
| `GET /projects/{id}?tab=handoff&advice_through=A&turns_through=B` | Show up to five local suggestions through A and five guest browser events through B. Both positions start at one and default to the latest entry. Paging one retains the selected endpoint of the other. |
| `GET /projects/{id}?tab=checks&run=N` | Display one report with its bounded command logs and screenshot. Run numbers start at one. Default to matching evidence for the current objective, otherwise show the latest report as historical. |
| `POST /api/v1/projects` | Accept `NewProject` and return the new ID. |
| `POST /api/v1/projects/{id}` | Accept `revision` and the typed `command`. A 202 means the request was accepted. Check the latest state and evidence for the actual result. |
| `GET /projects/{id}/download/{item}` and the corresponding `/api/v1/projects` route | Project-scoped source, summary, report, export or a reachable file. Untrusted content is served as an attachment. |

Project intake keeps required checks beside the brief. Examples opens a keyboard-accessible explanation of the four supported check formats. Saved dossier text automatically expands the context section on a returned draft. Local inference failures show specific recovery advice for memory, file integrity and incompatible CUDA builds. Raw SDK messages stay out of project history. Local mode ignores submitted web fields. Returning to local work preserves the linked conversation for a future connected objective.

The browser may retain the bundled stylesheet, script and logo in its private cache. On each visit it must revalidate them against the server's content hashes. Project pages, downloads, reports and generated audio use `no-store`.

Reviews display the specific action, its destination, applicable time and byte limits, material to share and scope of changes. The optional five-second progress refresh is limited to active work. A decision made from a stale revision is rejected. After takeover or cancellation, keep command inspection and recovery visible until the operation can be resolved. During a private session, suppress automatic desktop captures. The operator closes private windows before releasing the desktop.
