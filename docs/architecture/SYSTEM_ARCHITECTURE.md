# RUSTED AI — System Architecture

**Status:** Accepted target architecture  
**Last reviewed:** 2026-12-28

## 1. Architecture summary

RUSTED AI is one local Rust application composed of cooperating Rust crates. It embeds one multimodal model through the mistral.rs Rust SDK, owns a deterministic policy engine, and operates a QEMU-managed Ubuntu guest. The Control Room is served locally by Axum with a Leptos UI.

Under [ADR-0008](../decisions/ADR-0008-OPT-IN-REASONING-CHANNELS.md), an operator may opt into a visible ChatGPT guest browser session. Any additional local model must pass sequential evaluation before use. Rust alone controls state, permissions and dispatch.

The [project workflow](PROJECT_WORKFLOW.md) connects the durable project repository, broker, guest checks and Control Room. A private content store retains immutable checkpoints and reviewed material. The application holds single-instance leases for mutable runtime resources. [ADR-0009](../decisions/ADR-0009-OFFLINE-SPEECH-IO.md) permits opt-in offline CPU transcription and playback. Audio never enters the authorization interface.

```mermaid
flowchart TB
    USER[User] --> UI[Leptos Control Room]
    UI <--> API[Axum loopback control API]
    API <--> ORCH[Rust orchestrator]
    ORCH <--> INF[Embedded mistral.rs + Gemma 4]
    ORCH --> POLICY[Deterministic Rust policy engine]
    POLICY --> TOOLS[Typed Rust tool runtime]
    TOOLS <--> VM[QEMU/KVM Ubuntu guest]
    VM --> OBS[Guest screenshots and tool observations]
    OBS --> ORCH
    ORCH <--> DB[(SQLite / SQLx)]
    TOOLS <--> BROKER[Host workspace broker]
    BROKER <--> HOST[Explicitly granted host workspace]
    QMP[QMP Unix socket] <--> VM
```

## 2. Fixed implementation stack

| Concern | Decision |
|---|---|
| Language | Rust for all first-party application logic |
| Async | Tokio |
| Local Control Room API | Axum, bound to loopback only |
| UI | Leptos, written in Rust and compiled for the browser |
| Inference | Embedded mistral.rs Rust SDK for text and vision. Optional sherpa-onnx for offline speech I/O. |
| Model | `google/gemma-4-E2B-it` (`gemma-4-E2B-it-Q4_K_M.gguf` + `mmproj-gemma-4-E2B-it-BF16.gguf`, per ADR-0002 2026-12-08 addendum; supersedes initial 12B selection) |
| Serialization | Serde |
| Persistence | SQLite via SQLx |
| Diagnostics | tracing |
| Domain errors | thiserror; anyhow only at application boundaries |
| Virtualization | QEMU/KVM |
| VM control | QMP over Unix-domain socket |
| Guest operations | Authenticated SSH/guest channel over private management network |

See ADRs for rationale and constraints. Versions are pinned in Cargo manifests and `Cargo.lock` when implementation begins.

## 3. Process topology

The initial product runs as one supervised host application process with asynchronous internal tasks:

- Axum serves the local Control Room and control API.
- Tokio coordinates task execution, model calls, tool dispatch, and persistence.
- mistral.rs is loaded in-process through its Rust SDK; it is not an independent inference server.
- The VM manager controls the guest through a local QMP Unix socket.
- Guest commands and workspace transfers use an authenticated private management channel.
- SQLite stores task metadata, state transitions, approval records, and audit events.

Long-running inference and VM operations must not block the Axum request executor. Use bounded channels and explicit cancellation/deadline propagation.

## 4. Cargo workspace boundaries

The initial workspace uses these crates. Names may gain internal submodules, but responsibilities must not be merged casually.

| Crate | Owns | Must not own |
|---|---|---|
| `rusted-types` | Versioned IDs, plans, tool schemas, results, shared domain types. | OS calls, model loading, database access. |
| `rusted-inference` | mistral.rs adapter, model loading, prompt assembly, image input, generation configuration. | Tool authorization or direct tool execution. |
| `rusted-policy` | Capability checks, risk tiers, approvals, deterministic authorization. | Model inference, shell execution, direct tool dispatch. |
| `rusted-agent` | Task lifecycle, planning loop, state machine, recovery coordination. | Raw QMP/SSH details, direct host workspace I/O, or UI rendering. |
| `rusted-tools` | Typed tool registry and adapters for guest shell/filesystem/GUI/browser actions. | Host unrestricted filesystem, host shell, or policy bypass (executes only policy-authorized calls). |
| `rusted-vm` | QEMU process configuration, QMP client, guest health and communication. | Model prompts, task planning, or raw QMP exposure to model/tools. |
| `rusted-workspace` | Host workspace grants, snapshot staging, manifests, diff and approved copy-back. | Arbitrary host path access or unapproved copy-back. |
| `rusted-storage` | SQLite schema, migrations, repositories, audit persistence. | Agent policy decisions. |
| `rusted-api` | Axum routes, request validation, loopback server, UI/API boundary. | Direct privileged OS execution, raw QMP/SSH, or inference. |
| `rusted-ui` | Leptos components and user interactions. | Inference/model loading, direct QMP/SSH, or direct filesystem/database access. |
| `rusted-app` | Configuration, dependency wiring, startup/shutdown. | Domain logic that belongs in another crate. |

### Dependency direction

- `rusted-types` is the lowest-level shared contract crate (no OS, network, database, or model dependencies).
- `rusted-policy`, `rusted-inference`, `rusted-vm`, `rusted-workspace`, `rusted-storage`, and `rusted-ui` use `rusted-types`. The workspace broker also depends on `rusted-policy` to verify authorized operations.
- `rusted-inference` returns typed model outputs; it cannot dispatch tools.
- `rusted-tools` depends on `rusted-types`, `rusted-vm`, and `rusted-workspace` interfaces; it executes only `AuthorizedToolCall` values minted by `rusted-policy`.
- `rusted-agent` coordinates `rusted-inference`, `rusted-policy`, `rusted-tools`, `rusted-storage`, and `rusted-types` (never `rusted-vm`, `rusted-workspace`, `rusted-api`, or `rusted-ui` directly).
- `rusted-api` exposes the task and project service contracts. It uses shared types and the agent, storage and workspace interfaces. The app supplies the UI renderer and service implementations.
- `rusted-app` wires implementations together.

Avoid circular crate dependencies. Where an interface is needed across layers, define a narrow Rust trait in the owning domain crate.

## 5. Model-to-tool boundary

The model returns text and/or a structured tool proposal. The inference adapter parses the response into a versioned request type. The orchestrator sends the request to the policy engine. Only an authorized request may reach a registered tool adapter.

Free-form model text is never passed directly to `Command::new`, a shell, QMP, SSH, or a host filesystem API. Tool adapters accept typed arguments and construct their own bounded operations.

## 6. VM and host boundary

The host owns VM lifecycle and the workspace broker. The guest performs task actions. There is no live mount of the host home directory.

- QMP is accessible only through a local Unix-domain socket owned by `rusted-vm` with host-user-only permissions (`0600`) in a private directory; TCP/HTTP/WS QMP listeners are forbidden.
- Guest management traffic uses a private, host-isolated management network (not routed to external internet or host LAN) and per-install or ephemeral authenticated SSH keys with pinned host keys.
- Guest user is unprivileged for ordinary tasks; elevation is denied by default.
- The host workspace broker stages only explicitly granted paths into a per-task guest workspace.
- Guest modifications return as a manifest/diff. Copy-back to the original host workspace requires the policy-defined approval path.
- Guest outbound network access is off by default and requires a task capability plus approval.
- The operator can authorize one [interactive VM internet task](PROJECT_WORKFLOW.md#interactive-vm-internet) for the session. Its renewable deadline is independent of approved website operations. Model tools cannot create or inherit the operator grant.
- No inbound guest port forwarding or bridged guest networking is permitted in the baseline design.

See `docs/security/THREAT_MODEL.md` and ADR-0004/0006.

## 7. Persistence and observability

SQLite is the source of truth for local task records and audit events. `tracing` provides operational diagnostics. Persist the following minimum records:

- Task ID, user objective, creation time, and terminal status.
- Plan version and state transitions.
- Tool request metadata, authorization result, start/end time, and structured result.
- Approval request, approver decision, and timestamp.
- Observation references and verification outcome.
- Runtime/model/VM configuration identifiers needed to reproduce a run.

Do not store credentials, API tokens, or raw secrets in prompts, logs, or audit payloads. Large screenshots may live in a controlled local artifact directory; SQLite stores references and hashes.

## 8. Configuration ownership

Configuration is loaded once at startup, validated, and exposed as immutable runtime configuration except for explicitly dynamic settings. Model paths, VM image paths, socket paths, network profiles, workspace grants, and resource limits must be explicit configuration values. Defaults must be secure and documented.

## 9. External dependencies

QEMU/KVM, Ubuntu, the Gemma model files, and the mistral.rs upstream crate are external components. They are not claimed to be rewritten in Rust. First-party application code and integration logic remain Rust.

## Runtime enforcement details

Before launching QEMU, the application requires the host egress helper to establish default denial. The supervisor uses its private QMP socket for display and lifecycle actions. The SSH agent handles single-file reads and writes separately from broker workspace synchronization. The [agent lifecycle](AGENT_LIFECYCLE.md#guest-file-evidence) defines how file observations become proof.

Headless and desktop launches register SIGINT, SIGTERM and SIGHUP before starting QEMU. Closing the splash also requests cancellation and waits for the startup worker. During boot, cancellation or readiness failure drops the outstanding SSH probe before the supervisor stops the VM. For an incomplete disposable snapshot the supervisor requests QMP `quit`, or terminates the owned child directly before the handshake. Persistent disks and normal shutdown use `system_powerdown` with a bounded fallback. The supervisor waits for child exit before removing its socket and empty runtime directory. Startup refuses an existing QMP path to protect other sessions.

The local memory_search tool uses the observation capability shared by the existing Brave learning tools. It accepts one nonempty query of up to 512 bytes, returns at most four relevant skills and applies the configured tool timeout. An explicit lookup reports repository failure separately from a successful empty result. Optional context retrieval can omit unavailable memory.
