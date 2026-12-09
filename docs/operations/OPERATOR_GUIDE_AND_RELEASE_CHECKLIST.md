# RUSTED AI — Operator Guide and Release Readiness Checklist

**Status:** Pre-verification operator documentation  
**Last updated:** 2026-12-09  
**Governing ADRs:** `ADR-0001` through `ADR-0007`

---

## 1. Release-Readiness Checklist

All items below must pass on a recorded commit and hardware profile before marking any release candidate `Verified`:

- [ ] **Workspace quality gates:**
  - `cargo fmt --all -- --check`
  - `cargo check --workspace --all-targets --locked -j1`
  - `cargo clippy --workspace --all-targets --locked -j1 -- -D warnings`
  - `cargo test --workspace --locked -j1`
- [ ] **Lockfile integrity:** `Cargo.lock` synchronized with `sqlx` (`0.8.3`), `axum` (`0.8.1`), and `tower` (`0.5.3`) and committed.
- [ ] **M1 model validation (Gemma 4 E2B-it + BF16 projector):**
  - CPU text smoke (`gemma4_smoke_text_generation`) — **PASSED** (`2026-12-08`, `"OK"`, `31.42s`).
  - Live native structured tool-call smoke (`gemma4_smoke_structured_tool_output`) — **Pending**.
  - Live vision smoke (`gemma4_smoke_synthetic_image_input`) — **Pending**.
  - CUDA feasibility / `--features cuda` build with `/usr/local/cuda-13.3/bin` on `PATH` — **Pending**.
- [ ] **M3/M4 disposable guest validation:** QMP Unix-socket lifecycle (`0600`), SSH private management channel, unprivileged guest execution, real screenshot capture, and GUI observe→act→observe cycle.
- [ ] **M5 persistence, workspace, & Control Room:** SQLite migrations (`PRAGMA foreign_keys = ON`), restart recovery, TOCTOU-safe copy-back approval flow, loopback Axum security middleware, and owner-approved Leptos `rusted-ui`.
- [ ] **M6 acceptance & benchmarks:** `security_acceptance` (36 scenarios), `e2e_workflows` (10 scenarios), and `BenchmarkSuite` repeated-observation baseline recorded.

---

## 2. Local Installation and Configuration

- **Host OS:** Ubuntu Linux (x86_64) with KVM (`/dev/kvm`) enabled for the operator user.
- **Rust toolchain:** Pinned via `rust-toolchain.toml` (`rustc 1.100.0` / `cargo 1.100.0`).
- **Configuration validation:**
  ```bash
  cargo run -p rusted-app --locked -- --check-config
  ```
- **Default data directories (relative to working directory unless overridden in config):**
  - SQLite database: `data/rusted-ai.sqlite3`
  - Artifact directory (screenshots, logs, manifests): `artifacts/`
  - VM runtime sockets & overlays: `runtime/vm/` (`0700` dir, `0600` QMP socket)
  - Workspace staging/backups: `runtime/workspace/`

---

## 3. Model Asset Installation (Offline-Capable)

Per `ADR-0002` (2026-12-08 addendum) and `ADR-0003`, RUSTED AI uses **one** model via embedded `mistral.rs` (`rev = 465191d0b0a7e2432d327b0de06204ab3f94d3a2`; Ollama is excluded):

- **GGUF weights (`3.2G`):** `models/gemma4-e2b/gemma-4-E2B-it-Q4_K_M.gguf`  
  Observed SHA-256: `71e6e8cb64a76da1a734fb8f6ba389d2784950d9902f5e87244fca0a15190c94`
- **BF16 Vision Projector (`942M`):** `models/gemma4-e2b/mmproj-gemma-4-E2B-it-BF16.gguf`  
  Observed SHA-256: `04125f8e2a1135824e48064c32157356704e6681a9f3af669af321a3c70c39d7`
- **Metadata directory:** `models/gemma4-e2b/metadata/` containing `config.json`, `tokenizer.json`, `tokenizer_config.json`, `processor_config.json`, `chat_template.jinja`, and `generation_config.json` from `google/gemma-4-E2B-it`.
- **Keep weights outside Git:** Model assets and VM images are ignored by `.gitignore` and must never be committed.

---

## 4. Ubuntu / QEMU / KVM Prerequisites & Guest Image Setup

1. Install host packages: `qemu-system-x86`, `qemu-utils`, `openssh-client` (`/usr/bin/ssh`, `/usr/bin/ssh-keygen`).
2. Verify `/dev/kvm` access for the local user (`kvm` group).
3. **Base Ubuntu Desktop guest image:**
   - Provision an unprivileged guest user (`rusted`; never `root` for agent tasks, `sudo` denied by default).
   - Install `rusted-guest-agent` (or fixed management handler) accepting `GuestChannelEnvelope` JSON over SSH stdin/stdout.
   - Pin the guest's SSH host public key into `known_hosts_path` (`StrictHostKeyChecking=yes`) and provision an Ed25519 keypair (`0600` private key, `0700` parent dir) via `SshGuestTransport::generate_ephemeral_keypair`.
   - Always launch tasks against a **disposable QCOW2 overlay** backed by the read-only base image so the base image stays clean.

---

## 5. Network Profiles

- **Default profile (`GuestEgressPolicy::Denied`):**
  - Guest external internet access is **disabled**.
  - Only the isolated private host/guest management network (`127.0.0.1`/private subnet) is active for authenticated SSH.
  - Bridged networking and inbound port forwarding are forbidden in the baseline architecture.
- **Approved egress profile (`Capability::GuestNetworkEgress`):**
  - Enabled only when explicitly granted in `PolicyContext` (`network_egress_enabled = true`) and approved by the human operator (`ApprovalDecision::Approved`).

---

## 6. Workspace Grant and Copy-Back Procedures

1. Operator configures an explicit `CanonicalHostDir` grant (`ReadOnly` or `ReadWriteStaged`). Sensitive roots (`/`, `$HOME`, `~/.ssh`, credential dirs) are rejected.
2. `WorkspaceBroker` creates a task-scoped snapshot using component-wise `O_NOFOLLOW` traversal, rejecting symlinks, hard links (`nlink > 1`), FIFOs, device nodes, and oversized files, and records SHA-256 hashes in `WorkspaceManifest`.
3. No live host folder is mounted into QEMU.
4. Candidate guest changes are returned to a quarantine return directory, diffed against the original manifest, and presented for human approval (`Capability::WorkspaceCopyBack`).
5. On `ApprovalDecision::Approved`, `apply_copy_back` re-verifies `base_manifest_hash` against live host files (TOCTOU defense), saves backups, and atomically writes/renames files—rolling back from backup if any write fails.

---

## 7. Control Room Access and Session Security

- **Loopback only:** `LoopbackBindConfig` permits only `127.0.0.1` or `::1` (default `127.0.0.1:8787`). `0.0.0.0` and LAN binds fail startup validation.
- **Per-session authentication:** Requests require `Authorization: Bearer <SessionToken>`, matching `Host` header, matching `Origin` header (no wildcard `*` CORS), and `X-CSRF-Token` on all state-changing (`POST`/`PUT`/`PATCH`/`DELETE`) requests.
- **UX Owner Gate:** `crates/rusted-ui` (Leptos) remains gated on completing the owner UX interview in `docs/architecture/CONTROL_ROOM_FUNCTIONAL_SPEC.md` Section 3.

---

## 8. Data Locations, Backup/Recovery, Diagnostics, and Log Redaction

- **Persistence:** SQLite (`data/rusted-ai.sqlite3`) stores tasks, plans, steps, approvals, tool invocations, recovery records, audit trails, and artifact metadata (SHA-256 + relative path only; raw screenshots remain in `artifacts/`).
- **Backup/Recovery:** Back up `data/rusted-ai.sqlite3` (using SQLite backup / WAL checkpoint) together with `artifacts/` and `runtime/workspace/` backups. On restart, `ComposedTaskService::recover_non_terminal_tasks()` reconciles interrupted tasks into `Blocked`/`Observing`/`Cancelled` and writes `RecoveryRecord` entries.
- **Log Redaction:** `rusted-storage` (`contains_potential_secret`, `redact_secrets`) and `rusted-api` (`RedactedErrorResponse`) prevent bearer tokens, private keys, API keys, and host paths from being persisted or returned in API errors.

---

## 9. Safe Shutdown, VM Reset, and Troubleshooting

- **Safe shutdown:** Send `SIGINT`/`SIGTERM` or invoke `ApplicationRuntime::shutdown()`; the runtime drains active task permits, signals cancellation, closes `VmSupervisor` cleanly (QMP `system_powerdown` with bounded wait before owned-child `SIGKILL`), and cleans up the runtime socket directory.
- **VM reset:** Call `VmSupervisor::reset()` (QMP `system_reset`) or discard the disposable QCOW2 overlay and recreate from the clean base image.
- **Troubleshooting common issues:**
  - *CUDA build panics in `mistralrs-quant/build.rs` with CUDA 13.5:* Prepend `/usr/local/cuda-13.3/bin` to `PATH` so `nvcc 13.3` is used (`13.5` exceeds pinned `mistral.rs` `SUPPORTED_CUDA_TOOLKIT_VERSIONS`).
  - *Gemma 4 E2B empty output on tight `max_tokens`:* Ensure `.with_enable_thinking(false)` is set when immediate visible output is required without reasoning-token budget.
  - *SSH transport fails with permission error:* Verify `private_key_path` is `0600` (`chmod 600`) and `known_hosts_path` contains the pinned guest host key.

---

## 10. Known Limitations

1. **Uncompiled/unverified M2–M6 code:** Due to current host disk (`3.1 GiB < 5 GiB` build gate) and RAM (`6.0 GiB < 8 GiB` live-model gate), M2–M6 Rust sources and tests are written/formatted but have not yet been compiled or executed.
2. **Lockfile pending update:** `sqlx` (`0.8.3`) and `axum` (`0.8.1`) are declared in `Cargo.toml` and awaiting `Cargo.lock` resolution when disk headroom clears.
3. **M1 unverified paths:** Live structured tool-call generation, live vision inference, and CUDA execution remain unverified.
4. **Synchronous cancellation:** `mistral.rs` (`465191d`) cannot preempt an active synchronous tensor forward pass mid-kernel; cancellation takes effect at scheduler checkpoints.
5. **Leptos UI pending owner UX intake:** `crates/rusted-ui` awaits owner approval of the UX specification per `.agents/rules/02-control-room-owner-input-gate.md`.
