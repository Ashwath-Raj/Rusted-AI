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

All Control Room operations flow through `rusted_api::ControlRoomService` (and its HTTP/SSE transport wrapper `ControlRoomApiHandler`). `rusted-ui` consumes only these typed, versioned JSON/SSE contracts and never accesses `rusted-agent`, `rusted-vm`, `rusted-storage`, or `rusted-workspace` internals directly.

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
