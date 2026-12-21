# RUSTED AI v1.0.0 · CPU acceptance on 21 December 2026

**Pass for one approved file task and a clean restart.** The [public Linux archive](https://github.com/Ashwath-Raj/Rusted-AI/releases/tag/v1.0.0) ran Gemma on CPU, executed a model-proposed write after human approval, read back all 34 bytes and preserved the completed task across an application and QEMU restart. This is post-release evidence for [commit 0fd6632](https://github.com/Ashwath-Raj/Rusted-AI/commit/0fd6632fc32e294c4e20a05b265ffef1b24409a9). The release assets and tag are unchanged.

## Scope

This M6 check covers a single example of FR-001, FR-003 through FR-010, FR-012 through FR-015 and NFR-012. It uses the [quoted file objective](engineering/TESTING_STRATEGY.md#guest-file-acceptance). The [v1.0.0 orchestrator](https://github.com/Ashwath-Raj/Rusted-AI/blob/v1.0.0/crates/rusted-app/src/orchestrator.rs#L5250) recognizes that format, supplies an instruction to write and then read, restricts the tool list to two schemas and checks the proposed path and text. Gemma emitted both native calls and the final answer. The operator provided one prompt and one approval, with no follow-up instructions. This checks the constrained file workflow. It does not establish open-ended planning, GUI or vision performance, or recovery of interrupted approvals.

## Environment and provenance

| Component | Observed configuration |
| --- | --- |
| Host | Ubuntu 26.04.1 LTS, x86-64, AMD Ryzen 5 6600H, 14.4 GiB usable RAM, 4 GiB swap |
| Archive | `rusted-ai-1.0.0-linux-x86_64.tar.gz`, SHA-256 `aaba150afd7cf09d3b2501bfc6df54fddd0fa8c03663c0e567369dd57784f11b` |
| Running executable | `/proc/<pid>/exe` matched the packaged `rusted-app` before and after restart, SHA-256 `06e023d700946d5c09555aa57fbe8c5f7eac167c43c29c4a6ee602bec97c5c7b` |
| Engine | Embedded mistral.rs 0.9.5, revision `465191d0b0a7e2432d327b0de06204ab3f94d3a2`, CPU, 2,048-token context, offline model loading |
| Model | Gemma 4 E2B-it Q4_K_M, BF16 vision projector and six metadata files. All eight local files matched the [release manifest](https://github.com/Ashwath-Raj/Rusted-AI/blob/v1.0.0/packaging/model.sha256). |
| Guest | Ubuntu 24.04.5 LTS with Xfce, LightDM and X11. QEMU 10.2.1, KVM, two vCPUs, 3,072 MiB, disposable QCOW2 snapshot, Unix QMP socket |
| Boundaries | Unprivileged guest account, pinned SSH host key, loopback Control Room, no host workspace grant, write approval required, egress disabled in the profile. No task network access was requested. |

The VM started from a clean Ubuntu cloud image. Cloud-init installed the desktop over temporary user-mode networking during provisioning. The first provisioning phase installed packages but exited before guest enrollment. A second boot without a NIC completed the release kit installation. The three installed guest executable hashes matched the archive. The successful trial used a new download, empty user profile, database and overlay, plus a verified copy of this newly provisioned desktop disk with its matching SSH identity. It reused the workstation's private TAP and previously installed firewall helper. This run did not test a fresh host firewall installation, a new download of model weights or the manual Xubuntu ISO installation path.

## One prompt and the resulting evidence

Task `task-1797873660-1` ran from 17:21:00 to 17:21:54 UTC. The fresh database contained zero tasks, approvals and audit events. An independent SSH listing showed an empty guest workspace. The Control Room received exactly one submission at `/ui/tasks`.

```text
Create guest file `cpu-v100-1797873659.txt` with exact contents `RUSTED_AI_AGENT_EXECUTION_VERIFIED`. Read it back and verify.
```

| Audit sequence | What was checked |
| --- | --- |
| 4–8 | The first native model response proposed `guest_fs_write`. The requested relative path and literal contents matched the prompt. While awaiting approval, SQLite contained zero invocations and the file was absent over SSH. |
| 9–15 | The operator approved the single write. The Control Room recorded the decision before dispatch. The guest acknowledged 34 bytes. |
| 16–25 | The model received the linked write result and proposed `guest_fs_read` for the same path. Policy authorized it. The guest returned the full literal text. |
| 26 | The exact-match event linked both native call IDs, reproduced below. |
| 27–29 | The final inference received both linked results, returned the requested text and stopped. The task reached `completed` with zero pending approvals. |

```json
{
  "exact_byte_match": true,
  "path": "cpu-v100-1797873659.txt",
  "bytes": 34,
  "write_call_id": "call-b69da141-12d4-4225-ae6c-90c08a16227a",
  "read_call_id": "call-dcfc10c8-7264-41ba-9c38-bf028d6a604b"
}
```

An independent read over pinned SSH checked that the path was a regular file, excluded symlinks and compared the raw bytes with `cmp`. The expected bytes and guest bytes both hashed to `5f64b7dbccca873d2417cf9e5c65cb9376af98859726f7c2398de489f4ee846c`. There was no trailing newline. The single screenshot was also verified against its stored hash. The file comparison establishes the content.

The model and projector loaded in 11,077 ms. The three responses took 6,455 ms, 8,978 ms and 8,373 ms. The task's 54 seconds included the 20-second approval wait. The service memory peak, including QEMU, was 8,377,143,296 bytes. These measurements describe one run.

## Restart and persistence

After shutdown, both processes exited and the QMP socket disappeared. The same installed launcher started new app and QEMU processes. The guest was ready and the display was live. The proof file was absent from the new snapshot, as intended. No task was resubmitted.

- The authenticated Control Room task-detail response matched byte for byte before and after restart. Its SHA-256 was `b3dd0379122324534b1ef6f058f0fa80c876ff31d93139d0f4cea70aee94a697`.
- Read-only SQLite JSON exports matched for the task, one approval, two successful tool invocations and all 29 ordered audit events. SQLite integrity and foreign-key checks passed. The final history contained one operator message and one assistant answer.
- A second clean shutdown left the original Ubuntu image, prepared desktop disk and overlay hashes unchanged. Keys, cookies, VM images, logs, databases and captures remain private.

## Interrupted trial and reproduction

In an earlier profile the host OOM killer terminated the app while task `task-1797873253-1` was awaiting approval. No tool executed. After both processes were gone, the stale QMP socket was moved aside. The restarted service showed the pending decision but returned HTTP 409 even after Resume. The file was absent and no approval was replayed. This is an outstanding recovery limitation. The successful trial used a separate task, filename and approval.

To repeat the successful check, follow [setup.md](https://github.com/Ashwath-Raj/Rusted-AI/blob/v1.0.0/setup.md) in an empty profile. Verify the archive and run `./setup.sh --model-dir "$HOME/models/gemma4-e2b" --guest-kit` with the documented files. Prepare and attach the dedicated desktop with `./setup.sh --attach-guest DISK.qcow2 HOST_KEY.pub` and run `./setup.sh --check`. Leave the packaged TOML unchanged. The successful run used these process settings to limit memory pressure.

```bash
RAYON_NUM_THREADS=4 MALLOC_ARENA_MAX=2 \
MALLOC_TRIM_THRESHOLD_=131072 MALLOC_MMAP_THRESHOLD_=131072 \
"$HOME/.local/bin/rusted-ai"
```

Use a fresh filename in the prompt. Check that the target is absent before approving the matching request. Compare the guest bytes independently before stopping. Save the task detail from `/ui/api/tasks/<task-id>` in the authenticated session, restart with the same profile and compare the result from a new session. Recheck the database and the new guest snapshot separately.
