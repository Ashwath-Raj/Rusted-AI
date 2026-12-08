---
name: qemu-isolation
description: Implements and tests RUSTED AI QEMU/KVM Ubuntu guest management, QMP over Unix sockets, private guest communication, network-denied defaults, and host/guest isolation.
---

# QEMU/KVM guest isolation

Use for M3. Read ADR-0004, ADR-0006, `docs/architecture/SYSTEM_ARCHITECTURE.md`, `docs/REQUIREMENTS.md`, and `docs/security/THREAT_MODEL.md`.

## Fixed boundaries

- Host Ubuntu supervises the application; guest Ubuntu Desktop performs agent operations.
- QMP is a local Unix-domain socket, never a TCP management listener.
- Guest shell and task communication use authenticated channels on a private management network.
- Guest external egress is denied by default; explicit task capability and approval are required to enable it.
- No bridged networking, inbound port forwarding, or live host-home/shared-folder mount in the baseline.
- Host workspace access is mediated by the Rust workspace broker and task-scoped staging.
- Guest runs unprivileged for normal tasks; elevation is denied by default.

## Procedure

1. Inspect host virtualization support and existing VM state before changing it.
2. Develop against disposable QCOW2 overlays/snapshots, not the user's daily VM.
3. Implement QMP lifecycle operations with bounded requests, timeouts, and validated responses.
4. Implement authenticated guest readiness/communication and key lifecycle.
5. Apply and test default-deny egress and verify no TCP QMP exposure.
6. Test start, inspect, reset, stop, snapshot, and failure recovery.
7. Prove the guest cannot read/write host paths outside an explicit broker grant.

Never run destructive storage/network commands on the host without explicit owner approval. Do not equate VM use alone with complete isolation.
