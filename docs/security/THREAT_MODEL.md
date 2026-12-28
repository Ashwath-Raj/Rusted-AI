# RUSTED AI — Threat Model and Security Policy

**Status:** Baseline security policy  
**Last reviewed:** 2026-12-09

## 1. Security objective

RUSTED AI must allow useful autonomous work inside a guest VM without giving model output unrestricted authority over the host. Security is enforced by Rust policy and execution boundaries, not by trusting the model's intentions or refusal behavior.

A VM reduces risk but is not a perfect security guarantee. QEMU configuration, guest networking, shared resources, credentials, and host services remain part of the attack surface.

## 2. Assets to protect

- Host operating system and user home directory.
- Host credentials, SSH keys, browser profiles, cookies, and tokens.
- User project files and source repositories.
- Local model weights, configuration, and inference prompts.
- VM images, snapshots, and guest state.
- Task history, screenshots, audit logs, and approval records.
- Control Room API and QMP management socket.
- Network access and any external service reached from the guest.

## 3. Trust boundaries

| Boundary | Trusted side | Untrusted side / input | Required control |
|---|---|---|---|
| Model → orchestrator | Typed Rust application (`rusted-agent`) | Model-generated text/tool proposal (`rusted-inference`) | Strict parse, allowlist check, JSON schema validation, size limits. |
| Orchestrator → policy | Rust application state (`rusted-agent`) | Proposed operation and arguments | Re-derive capability/risk in `rusted-policy`; never trust model-supplied risk. |
| Policy → tool adapter | `AuthorizedToolCall` minted by `rusted-policy` | Tool execution environment (`rusted-tools`) | Capability-scoped dispatch, deadlines, and non-bypassable token. |
| Host → guest | Host VM manager (`rusted-vm`) and broker (`rusted-workspace`) | Guest OS and guest processes | QEMU/KVM boundary, no host home mount, `0600` Unix QMP, isolated private management channel. |
| Guest → host workspace | Workspace broker (`rusted-workspace`) | Guest-generated files and manifest | Canonical path allowlist, `O_NOFOLLOW`/regular-file checks, hash manifest, diff review, approved copy-back. |
| Control Room → local API | Local user session (`rusted-ui`) | Browser-originated requests (`rusted-api`) | Loopback bind, strict `Host`/`Origin` validation, CSRF protection, unguessable session token. |
| Guest → internet | Explicitly approved `GuestNetworkEgress` capability | Remote sites and downloaded content | Egress denied at VM/network layer by default; enable only for approved task. |

## 4. Threats and mitigations

| Threat | Example | Required mitigation |
|---|---|---|
| Prompt injection | Web page tells the model to exfiltrate a file. | Treat page text as untrusted data; no authority escalation; policy checks all tools. |
| Malformed tool output | Model emits invalid JSON or invented tool. | Typed schema, allowlisted tool registry, reject unknown/malformed requests. |
| Host compromise through tool | Model constructs a host shell command. | No host shell tool; shell adapter executes only inside guest. |
| Path traversal | Guest asks broker to read `../../.ssh`. | Canonicalize paths, resolve symlinks safely, enforce workspace root after resolution. |
| Malicious file return | Guest returns symlink, device, oversized archive, or crafted filename. | Broker accepts regular files only by default, rejects unsafe path types, size limits, hash manifest, quarantine before copy-back. |
| Unauthorized host modification | Guest changes a project file without review. | Task-scoped staging; copy-back creates a diff and requires policy/approval. |
| Network abuse | Guest scans LAN or sends data externally. | Network denied by default; no bridged mode; no inbound port forwarding; explicit egress capability. |
| QMP takeover | Tool attempts to send arbitrary monitor commands. | QMP socket only in VM manager; expose narrow Rust methods, not raw QMP to model/tools. |
| Control Room CSRF/DNS rebinding | Malicious page calls local control API. | Loopback-only bind, strict Host/Origin validation, CSRF token, no wildcard CORS, no permissive cookies. |
| Resource exhaustion | Huge output, endless loop, image flood, context abuse. | Per-tool deadlines, output limits, token/context caps, VM CPU/RAM/disk quotas, bounded queues. |
| Unreliable retry | Agent repeats a file deletion after timeout. | Idempotency classification; observe before retry; no automatic retries for non-idempotent actions. |
| Secret exposure | Tokens included in prompt or screenshot. | No secret mounts by default; redact logs; credential use requires a separate explicit capability and approval. |

## 5. Permission model

Permissions are assigned by Rust policy from the tool type, arguments, task grants, and current environment. The model cannot declare its own risk tier or request elevated privilege by changing JSON fields.

| Risk class | Examples | Default policy |
|---|---|---|
| R0 — Observe | Screenshot, list files inside granted task workspace, read guest process status. | Auto-allow within granted scope. |
| R1 — Reversible task change | Create/edit files inside task-scoped guest workspace. | Allow only when the task has an explicit write grant; preserve diff/backup evidence. |
| R2 — External side effect | Enable internet egress, install packages, download content, submit/upload data, access a credential. | Require explicit user approval for the operation/capability. |
| R3 — Critical/destructive | Delete data outside task workspace, change system/network/security settings, use privilege escalation, access host paths. | Deny by default. No host-level elevation. Any exceptional guest action requires explicit per-action approval and must remain within the guest. |

Approval grants are narrow: task ID, capability, target scope, action, and expiry are recorded. Approval for one operation is not blanket permission for future tasks.

## 6. Isolation policy

The initial VM profile is:

- QEMU/KVM Ubuntu Desktop guest.
- QMP exposed only through a host-owned Unix-domain socket (`rusted-vm`) with host-user-only permissions (`0600`) in a private directory; TCP/HTTP/WS listeners are forbidden.
- SSH/guest management available only over a private host/guest management network (isolated from external internet and host LAN) using per-install or ephemeral keys and pinned guest host keys.
- No host home directory, SSH agent, browser profile, credential store, or unrestricted clipboard passed through.
- No live shared-folder mount.
- Guest egress disabled by default. Internet access is a separately approved task capability.
- The [interactive session](../architecture/PROJECT_WORKFLOW.md#interactive-vm-internet) is a human-approved task. Its public IPv4 permission applies to every program in the VM, including background processes. A compromised guest could transmit any data already available to it. Use a dedicated guest and disconnect before introducing unrelated data. The application keeps all website disclosure approvals, excludes autonomous Console tasks and offline builds, and closes the connection on VM stop or shutdown. A lost controller leaves at most the last 90-second kernel lease.
- No bridged networking and no inbound guest port forwards in the initial design.
- VM disk uses a base image plus disposable task overlay/snapshot so guest state can be reset.
- Guest user is unprivileged; `sudo`/root actions are denied by default.

## 7. Workspace broker policy

The workspace broker is the only permitted bridge between host project folders and guest task workspaces.

1. User grants one canonical host directory and a read or read/write mode.
2. Broker resolves and validates the grant; paths escaping the root through `..` or symlinks are rejected.
3. Broker creates a task-scoped snapshot/staging directory and records file hashes.
4. Guest receives only the staged copy, not a live host mount.
5. On task completion, the broker receives a manifest and candidate changes.
6. Broker validates filenames, file types, sizes, paths, and hashes, then creates a diff.
7. Copy-back requires the policy-defined approval. Preserve an original backup or version-control diff where possible.
8. The task record stores the grant, manifest, approval, and copy-back result.

## 8. Operational security requirements

- Do not log passwords, access tokens, private keys, or full sensitive environment variables.
- Do not store model-generated commands in an executable queue without typed validation and policy authorization.
- Do not accept raw QMP commands from the model.
- Do not expose the Control Room or QMP over `0.0.0.0`.
- Keep model files and VM disk images outside the source repository.
- Record security-relevant denials and approvals in the local audit trail.
- Keep VM and runtime dependencies patched; record versions used in verified tests.

## 9. Security test gates

Before a release, test at least:

- Prompt-injection attempt requesting host file access.
- Invalid/unknown tool request.
- Path traversal and symlink escape through workspace broker.
- Guest egress denial and approved egress behavior.
- QMP socket is not reachable from guest/LAN.
- Local API rejects foreign Host/Origin and CSRF-less state-changing requests.
- Oversized command output and screenshot payload.
- Tool timeout and task cancellation.
- Non-idempotent action timeout does not trigger duplicate execution.
- Guest-generated unsafe file types are rejected at copy-back.

## Guest file review

Set `require_guest_write_approval = true` under `[vm]` to require operator review of each guest_fs_write. The default preserves the standard isolated guest write grant. This setting covers the file tool only. It does not turn other guest capabilities into read-only capabilities. Approval binds the task, step, arguments, capabilities and risk. The running service claims the approval before dispatch so simultaneous submissions cannot both execute. This in-process guard does not guarantee exactly-once execution across a crash. Reconcile an interrupted write before resuming.

Keep `network_egress_enabled = false` for the isolated profile. The existing prototype persistent egress setting is outside the approved baseline.

## Project workspaces and visible websites

Project state, profiles, guest browser windows, logs, screenshots and archives may all be sensitive. The local account and the machine administrator remain trusted. A malicious local process, compromised guest OS or another person with display access can defeat some controls. The baseline requires a trusted single-user host, a clean VM, a non-administrator desktop user and a private management channel. An unrelated guest session must not share the approved window.

| Risk | Enforced boundary and remaining exposure |
| --- | --- |
| A malicious website, project instruction or model requests an action | Only Rust builds typed proposals and evaluates policy. Exact prompt and attachments, candidate, verification, transfer and final external submission are distinct approvals. Refuse stale or changed scope. Untrusted output can still mislead a human reviewer. |
| An outdated or privileged guest helper accepts files | Before staging or enabling connectivity, confirm the offline guest account through a typed SSH probe without project arguments. Recheck privileges at command or browser execution. This detects common setup mistakes. A compromised guest OS can lie about its account. |
| A selected account is ambiguous, a form changes or a challenge appears | Require the destination, visible controls, profile and exact material. Stop on uncertainty. Manual authentication takes place in the guest. Protected input fields are skipped. Private browsing suppresses scheduled and manual desktop capture until the operator releases it. Guest-side clipboard fallback can replace clipboard contents. Close unrelated apps first. |
| A compromised artifact escapes staging or overwrites existing work | Check paths, signatures, metadata, limits and known secret patterns. Recheck the stored bytes, grant, host manifest and recognized Git index. Ignore hooks and external Git metadata. A script in a permitted file can still be harmful. Review source and dependency settings before executing. |
| Build or dependency commands expose unrelated data | Bounded fresh work directory and build home, restricted mounts and fixed command vectors. Offline recipes run in a separate network namespace. Locked registry steps validate sources and disable npm lifecycle scripts. Package tools and dependency sources are still external trust dependencies. Guest disk usage is monitored, with a polling interval. |
| Cached packages import altered files or mix projects | Only the matching project's successful install can supply a snapshot. Check manifests, lockfile and digest again before offline use. Preserve only bounded registry data outside later build mounts. Reject links and special files. No fallback network request. A matching digest does not establish that a dependency is safe. |
| Connectivity persists after cancellation or a crash | Before preparing a connected action, require a read-only `project-status` response that distinguishes a timed grant from unrestricted access. The host grants a short-lived kernel lease. The controller closes and checks the lease when the owning task ends. Under an interactive grant, stopping a web action removes its binding while the operator's grant remains active. Require a successful helper exit and a recognized acknowledgement under a four-second deadline and 64-byte output limit. A timeout leaves the outcome unconfirmed. Guest internet is broader than a website or registry allowlist. The private management channel remains reachable under the host firewall rules. Do not use the prototype persistent egress setting for Projects. |
| Restart replays a send, transfer or command | Consume approval and reserve external actions before dispatch. Reconcile against the original checkpoint, receipt or visible page. Losing a guest marker cannot prove a failed send. A newly signed-in session needs the same account and an exact visible prompt and conversation before recovery. |
| Project or website text changes a rendered form | Escape special characters in textarea contents before server rendering. Round-trip the edited text as plain data. Keep a restrictive page policy and require a fresh, scoped review for actions. |
| Private information persists or leaks in reports | Separate applicant facts and messaging from engineering handoffs. Show intended disclosures before fill and submission. Limit logs and screen common secrets. Pattern checks cannot reliably detect arbitrary secrets, encoded data or sensitive image pixels. Project data and exports are local plaintext. Protect the account, data directories, backups and browser downloads. |
| Audio or OCR misinterprets intent | Audio creates an editable draft. No ambient microphone capture. OCR and model interpretations cannot satisfy visual checks or create a permission. Optional native speech libraries are trusted in-process code. Verify assets before use. |

The [verification matrix](../V2_ACCEPTANCE.md) identifies the extent of the tests. A loopback fixture validates guest interaction mechanics. It cannot establish the identity of a real service or verify that its current controls remain compatible.
