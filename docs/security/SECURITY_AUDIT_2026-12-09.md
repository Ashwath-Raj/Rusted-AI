# RUSTED AI — Independent Security Architecture Audit

**Date:** 2026-12-09  
**Auditor:** Architecture and Security Engineer (`arch-sec`)  
**Scope:** Full workspace crates (`crates/*`), configuration (`crates/rusted-app/src/config.rs`), logging (`crates/rusted-app/src/logging.rs`), inference parser (`crates/rusted-inference/src/parser.rs`), policy (`crates/rusted-policy/src/lib.rs`), agent lifecycle (`crates/rusted-agent/src/lib.rs`), domain contracts (`crates/rusted-types/src/*`), and M0 scaffolds (`rusted-vm`, `rusted-tools`, `rusted-workspace`, `rusted-storage`, `rusted-api`, `rusted-ui`).

> **Note:** Several subsystems (`rusted-vm`, `rusted-tools`, `rusted-workspace`, `rusted-storage`, `rusted-api`, `rusted-ui`) are currently M0 scaffolds. Findings below cover both **active code gaps** in M0–M2 crates and **unimplemented/hardening requirements** for M3–M6.

---

## Prioritized Findings

### 1. [Critical] Default `PolicyContext` Grants Elevated Capabilities (`GuestShell`, `GuestFilesystemWrite`, `GuestGuiInput`, `WorkspaceStage`)
- **Crate:** `rusted-policy` (`crates/rusted-policy/src/lib.rs`)
- **Requirement IDs:** `FR-005`, `NFR-004`
- **Concrete attack scenario:** A prompt injection in a read-only observation task proposes `guest_fs_write` (classified as `RiskTier::Medium`, `requires_approval: false`). Because `PolicyContext::default()` pre-populates `GuestFilesystemWrite`, `GuestShell`, `GuestGuiInput`, and `WorkspaceStage`, `guest_fs_write` is auto-authorized without explicit task write grant or human approval.
- **Regression test expectation:** Assert `PolicyContext::default()` grants only `R0` observation capabilities (`GuestRead`, `GuestGuiObserve`) and denies `guest_fs_write`, `guest_shell`, `guest_gui_act`, and `workspace_stage` unless explicitly granted for the task.

### 2. [Critical] QEMU/KVM & QMP Socket Isolation Unimplemented + Weak `qmp_socket_path` Validation
- **Crates:** `rusted-vm` (M0 scaffold), `rusted-app` (`crates/rusted-app/src/config.rs`)
- **Requirement IDs:** `FR-010`, `NFR-004`, `NFR-006`
- **Concrete attack scenario:** `VmConfig::validate()` only rejects `qmp_socket_path` starting with `tcp:`, `http:`, `https:`, `ws:`, `wss:`. A crafted config using `unix:/tmp/public/qmp.sock,server=on` or `fd:...` or placing the socket in a world-writable directory allows local users or a compromised process to connect to QMP and inject monitor commands (`chardev-add`, `migrate`, `screendump`, host file access).
- **Regression test expectation:** Reject non-local/option-injected QMP paths (commas, `fd:`, `chardev:`, `..` traversal), enforce parent directory `0700` and socket `0600` ownership in `rusted-vm`, and verify QMP is unreachable from guest/LAN.

### 3. [Critical] Default Network Egress Denial & Private Management Network Unimplemented at VM Layer
- **Crates:** `rusted-vm` (M0 scaffold), `rusted-policy` (`crates/rusted-policy/src/lib.rs`)
- **Requirement IDs:** `FR-015`, `FR-016`
- **Concrete attack scenario:** Even with `PolicyContext.network_egress_enabled = false` blocking `guest_network_request`, an approved `guest_shell` or `guest_gui_act` action (e.g., `curl` or browser) can exfiltrate staged workspace data if QEMU's `-netdev` is not strictly isolated from external/LAN routing by `rusted-vm`. Additionally, `guest_network_request` only checks non-empty `url` without blocking `file://`, `127.0.0.1`, `169.254.169.254`, or RFC1918 addresses.
- **Regression test expectation:** Integration test against disposable QEMU guest proves outbound TCP/UDP/DNS fails in default profile (`FR-015`), management SSH network cannot route to LAN/internet, and `guest_network_request` rejects non-`http(s)` or private/loopback URLs.

### 4. [Critical] Workspace Path Confinement, Symlink Escape, and TOCTOU Risks
- **Crates:** `rusted-workspace` (M0 scaffold), `rusted-app` (`crates/rusted-app/src/config.rs`)
- **Requirement IDs:** `FR-011`, `NFR-004`
- **Concrete attack scenario:** `AppConfig::validate()` does not validate `workspace.granted_paths` (allowing `/`, `/home/user/.ssh`, or non-canonical paths). During M5 staging/copy-back, naive `canonicalize()` + `starts_with()` followed by `std::fs::copy` is vulnerable to TOCTOU symlink swaps, or a compromised guest returns a manifest containing symlinks, FIFOs, device nodes, or `../` paths to overwrite host files outside the grant.
- **Regression test expectation:** Reject sensitive/root grants in config, use `O_NOFOLLOW`/directory-fd-relative operations (`openat`) and `symlink_metadata` regular-file-only checks, reject symlinks/devices/FIFOs/hardlinks/`..` in guest manifests, and verify TOCTOU symlink-swap tests fail closed.

### 5. [Critical] Control Room Host/Origin/CSRF/Session Token Controls Missing
- **Crates:** `rusted-api` (M0 scaffold), `rusted-ui` (M0 scaffold), `rusted-app` (`crates/rusted-app/src/config.rs`)
- **Requirement IDs:** `FR-001`, `FR-009`, `FR-013`, `NFR-005`
- **Concrete attack scenario:** While `AppConfig::validate()` enforces loopback binding (`127.0.0.1`/`::1`), `ControlRoomConfig` lacks an unguessable per-session token and CSRF/Host/Origin policy. Without strict `Host` and `Origin` validation and CSRF/session tokens on state-changing routes, a malicious website visited in the user's browser can use DNS rebinding or cross-origin POST/WebSocket requests to submit tasks or approve `R2`/`R3` actions.
- **Regression test expectation:** Axum middleware tests reject non-loopback `Host` headers, foreign `Origin`/`Referer` headers, wildcard CORS, and state-changing requests (`POST`/`PUT`/`DELETE`/WS) lacking valid session + CSRF tokens.

### 6. [High] `PolicyEngine` Argument Validation Allows Extra Keys & Weak Shell Destructiveness Detection
- **Crate:** `rusted-policy` (`crates/rusted-policy/src/lib.rs`)
- **Requirement IDs:** `FR-004`, `FR-005`, `NFR-008`
- **Concrete attack scenario:** `ToolProposal.arguments` is an open `BTreeMap<String, Value>`, allowing unknown keys to pass `classify()`. Meanwhile, `is_destructive_shell_command()` relies on naive substring matching (`rm -rf`, `mkfs`, `dd if=`, `shutdown`, `reboot`, `:(){`), which is trivially bypassed by `rm -fr`, `rm -r -f`, `\rm -rf`, or `sh -c "..."`, misclassifying `Critical` (`R3`) actions as `High` (`R2`).
- **Regression test expectation:** Enforce per-tool strict argument key allowlists (reject unknown keys), bound string argument lengths, and test obfuscated destructive shell variants (`rm -fr`, `rm -r -f`, `sh -c`) against `RiskTier::Critical`.

### 7. [High] Approval Requests Lack Expiry, Request ID Binding, and Context Re-validation
- **Crates:** `rusted-types` (`crates/rusted-types/src/task.rs`), `rusted-agent` (`crates/rusted-agent/src/lib.rs`), `rusted-policy`
- **Requirement IDs:** `FR-009`, `NFR-011`, `NFR-012`
- **Concrete attack scenario:** `ApprovalRequest` has no `request_id`, `expires_at`, or proposal digest, and `TaskRecord::resolve_approval_and_dispatch()` does not re-check `PolicyContext` before dispatching. A stale approval or one where task capabilities were revoked while `AwaitingApproval` could still execute.
- **Regression test expectation:** Bind approvals to a unique `request_id`, proposal hash, and explicit deadline; re-evaluate `PolicyContext` at approval resolution; test expired and revoked-grant approvals transition to `TimedOut`/`Blocked` without dispatch.

### 8. [High] Secret Redaction & Audit Minimization Gaps
- **Crates:** `rusted-app` (`crates/rusted-app/src/logging.rs`), `rusted-types` (`crates/rusted-types/src/task.rs`), `rusted-storage` (M0 scaffold)
- **Requirement IDs:** `NFR-010`, `NFR-012`
- **Concrete attack scenario:** `init_tracing()` has no secret-scrubbing/redaction filter, and `TaskAuditEvent.summary` / `ToolExecutionResult.summary` have no length bounds. Large tool outputs or environment/SSH/session tokens accidentally included in errors or summaries could be persisted unredacted in SQLite or logs.
- **Regression test expectation:** Enforce bounded summary lengths in `rusted-types`/`rusted-agent`, add a redaction helper/layer in `rusted-app`/`rusted-storage` for tokens/keys/passwords, and test that known secret patterns are redacted from logs and SQLite audit rows.

### 9. [High] Unknown-Outcome Recovery & Missing `Unverified` Outcome Representation
- **Crates:** `rusted-agent` (`crates/rusted-agent/src/lib.rs`), `rusted-types` (`crates/rusted-types/src/task.rs`)
- **Requirement IDs:** `FR-008`, `FR-014`, `NFR-008`
- **Concrete attack scenario:** `ToolExecutionStatus::UnknownOutcome` correctly transitions `Executing -> Observing`, but `record_observation_and_verify()` only accepts `observed_ok: bool` and `TaskState` lacks an `Unverified` terminal state (required by `FR-014`). Furthermore, there is no step-level guard preventing a model from re-proposing the same non-idempotent action in a subsequent `Planning` turn after an `UnknownOutcome`.
- **Regression test expectation:** Add explicit `Unverified` outcome/state handling for unobservable steps (`FR-014`) and enforce a guard blocking re-planning/re-execution of non-idempotent steps whose prior `UnknownOutcome` could not be disproved.

### 10. [Medium] Unbounded Plan Strings, Step Timeouts, and Config Upper Limits (Resource Exhaustion)
- **Crates:** `rusted-types` (`crates/rusted-types/src/task.rs`), `rusted-agent` (`crates/rusted-agent/src/lib.rs`), `rusted-app` (`crates/rusted-app/src/config.rs`)
- **Requirement IDs:** `FR-002`, `NFR-007`
- **Concrete attack scenario:** `TaskPlan::validate()` caps `MAX_PLAN_STEPS = 64` but leaves `goal`, `step.description`, `step.expected_outcome`, and `step.timeout_secs` unbounded (e.g., `u64::MAX` or multi-megabyte strings). `AppConfig::validate()` also lacks upper bounds on `vm.memory_mb`, `vm.vcpus`, `inference.context_length`, `limits.max_concurrent_tasks`, and `workspace.max_snapshot_bytes`, and `TaskRecord.audit_log` grows unboundedly in memory.
- **Regression test expectation:** Enforce upper bounds on plan text fields, step `timeout_secs`, config resource limits, and in-memory `audit_log` retention/flushing; verify oversized plans and configs are rejected with `DomainError::Invalid`.

### 11. [Medium] Guest Management Network Key Lifecycle & Host-Key Pinning Unimplemented
- **Crate:** `rusted-vm` (M0 scaffold)
- **Requirement IDs:** `FR-010`, `NFR-004`
- **Concrete attack scenario:** If M3 guest SSH/management communication uses static/shared keys or disables host-key verification (`StrictHostKeyChecking=no`), a compromised guest or local network spoofing could intercept management commands or escalate privileges.
- **Regression test expectation:** M3 `rusted-vm` tests must verify per-install/ephemeral key generation with `0600` permissions, pinned guest host key verification, and unprivileged guest user execution (`sudo` denied by default).

### 12. [Low] `rusted-policy` / `rusted-types` `DomainError` & `ErrorCategory` Naming Drift
- **Crates:** `rusted-policy` (`crates/rusted-policy/src/lib.rs`), `rusted-types` (`crates/rusted-types/src/lib.rs`)
- **Requirement IDs:** `NFR-011`
- **Observation:** `rusted-policy/src/lib.rs` references `DomainError::validation`, `DomainError::permission_denied`, `ErrorCategory::Validation`, and `ErrorCategory::PermissionDenied`, whereas `rusted-types/src/lib.rs` defines `DomainError::Invalid`, `DomainError::Denied`, `ErrorCategory::Invalid`, and `ErrorCategory::Denied` (note: `rusted-types/src/task.rs` also calls `DomainError::validation`). Resolving this compile-time contract drift in M2/Wave 2 is required before workspace-wide builds.
- **Regression test expectation:** `cargo test --workspace` compiles cleanly with all `ErrorCategory` variants mapped deterministically.
