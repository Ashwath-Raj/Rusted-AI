# RUSTED AI

[Download 1.0.0 for Linux x86-64](https://github.com/Ashwath-Raj/Rusted-AI/releases/download/v1.0.0/rusted-ai-1.0.0-linux-x86_64.tar.gz) · [Setup guide](setup.md) · [Release notes](CHANGELOG.md) · [Verification results](docs/PROJECT_STATUS.md)

RUSTED AI runs a computer-use agent on your own machine. Give it a task in the local Control Room, review the actions it proposes, and follow its progress on a disposable Ubuntu desktop. The activity log keeps the tool results, approvals and screenshots so you can check what happened.

## Quick start

Use an ordinary user account on x86-64 Ubuntu. The CPU download serves the Control Room in your browser. You can try the interface without Rust, a GPU, model weights or a virtual machine.

Download and review the [standalone installer](https://github.com/Ashwath-Raj/Rusted-AI/releases/download/v1.0.0/install.sh), then run `bash install.sh` and `"$HOME/.local/bin/rusted-ai"`. The installer checks the archive against the release digest embedded in the script.

To download and verify the package manually, run the following in a new directory.

```bash
release=https://github.com/Ashwath-Raj/Rusted-AI/releases/download/v1.0.0
file=rusted-ai-1.0.0-linux-x86_64.tar.gz
curl -fLO "$release/$file" && curl -fLO "$release/$file.sha256" &&
sha256sum -c "$file.sha256" &&
tar -xzf "$file" &&
cd rusted-ai-1.0.0-linux-x86_64 &&
./setup.sh &&
"$HOME/.local/bin/rusted-ai"
```

Open [127.0.0.1:8484](http://127.0.0.1:8484/) and leave the terminal running. Press Ctrl+C to stop. The first launch reports the guest offline and may show degraded health until you provision it.

**For actual tasks**, follow [setup.md](setup.md). It covers the model download, a dedicated guest, private networking and a first verified task. The archive excludes the model, OS image, private keys and personal data. Only the optional host networking step requires administrator access on your PC.

## What you can try

| Objective | What to inspect |
| --- | --- |
| Create a file in the guest and read it back | Compare the approved text with the recorded guest read. |
| Research a topic and save a summary | Watch the guest browser and editor, then check the saved content. |
| Research a numeric table and save a spreadsheet with a bar chart | Check the source rows, screenshot and native chart references. |
| Repeat a workflow after restarting | Open the [memory graph](http://127.0.0.1:8484/ui/memory) to see the prior task, the observed layout and which steps were reused. |

[Two live spreadsheet runs](docs/GUI_SPREADSHEET_ACCEPTANCE_2026-12-21.md) used Firefox and Gnumeric across a complete CUDA and QEMU restart. Each task used one user prompt and separate policy approvals. These results cover the recorded hardware, applications and layouts. The download uses CPU inference. Complex websites, other desktop layouts and unsupported file formats can still cause a task to stop.

## How it works

- **Local inference.** One Gemma 4 E2B-it Q4_K_M model with a BF16 vision projector handles reasoning and screenshots through embedded mistral.rs.
- **Execution.** Rust validates typed tool calls, checks policy and asks for approval when required. QEMU/KVM runs the guest. QMP uses a private Unix socket.
- **Control Room.** Leptos and Axum serve the loopback interface. SQLite stores task history and workflow evidence. The source build also offers a native Tao/Wry window.
- **Isolation.** Guest internet access starts disabled. Browser tasks need explicit approval. There is no live host-home mount. The workspace broker stages granted files and reviews returned changes. A VM reduces risk but cannot eliminate it.

Snapshot changes disappear when the guest shuts down. Preserve important work through an approved transfer before stopping the app. Keep the Control Room and guest display local to a trusted machine.

## Build from source

With the [build prerequisites](setup.md#build-from-source) installed, create the Linux CPU archive from a checkout.

```bash
./scripts/package-linux.sh
```

For native desktop and CUDA builds see [source build options](setup.md#build-from-source). Contributors can start with the [documentation index](docs/INDEX.md), [architecture](docs/architecture/SYSTEM_ARCHITECTURE.md), [threat model](docs/security/THREAT_MODEL.md) and [test strategy](docs/engineering/TESTING_STRATEGY.md).

The project uses the [Apache License 2.0](LICENSE). Included third-party components retain their own terms. Model files are obtained separately from their publishers.
