# RUSTED AI

**[Download Projects for Linux x86-64 · CPU preview · 38 MB](https://github.com/Ashwath-Raj/Rusted-AI/releases/download/v1.0.0-projects.1/rusted-ai-1.0.0-projects-linux-x86_64.tar.gz)** &nbsp; [SHA-256](https://github.com/Ashwath-Raj/Rusted-AI/releases/download/v1.0.0-projects.1/rusted-ai-1.0.0-projects-linux-x86_64.tar.gz.sha256) · [Release notes](https://github.com/Ashwath-Raj/Rusted-AI/releases/tag/v1.0.0-projects.1) · [Setup guide](setup.md)

RUSTED AI lets you give an AI a computer of its own. You work in a local **Control Room**. A disposable Ubuntu virtual machine runs desktop apps, browser sessions and project commands. You decide which files go in, which actions can run and which changes come back.

**Start with a file, even without a VM.** The Projects preview can edit files, show diffs, check acceptance criteria and export a verified revision offline. Add Gemma for local reasoning and vision, then attach a guest when you need to run software.

[Quick start](#quick-start) · [Architecture](#architecture) · [Virtualization](#inside-the-virtual-machine) · [Internet access](#vm-internet) · [Deployment](#deployment-options) · [Evidence](#what-has-been-verified)

![A project named Studio with two passing acceptance criteria, one guest command and a source ZIP ready for review](docs/images/project-verified.png)

*An isolated demonstration. The guest ran a command and the application checked both its output and the contents of a file. The website in this exercise was a local test site.*

## Quick start

Use an ordinary account on x86-64 Linux with glibc 2.39 or newer. Ubuntu 24.04 and 26.04 are the targets. The browser preview includes a compiled Rust application and three guest utilities. It needs no Rust toolchain or GPU. Model weights, speech models, VM disks and credentials are separate.

In a new directory, download the preview, check its digest and start it locally.

```bash
release=https://github.com/Ashwath-Raj/Rusted-AI/releases/download/v1.0.0-projects.1
file=rusted-ai-1.0.0-projects-linux-x86_64.tar.gz
curl -fLO "$release/$file" &&
curl -fLO "$release/$file.sha256" &&
sha256sum -c "$file.sha256" &&
tar -xzf "$file" &&
cd "${file%.tar.gz}" &&
sha256sum --check --strict --quiet SHA256SUMS &&
./rusted-ai --preview --no-guest
```

Open **[Projects on this computer](http://127.0.0.1:18484/projects)**. Choose **Open local projects** if prompted. Keep the terminal open and press Ctrl+C to stop the server. On subsequent launches, run `./rusted-ai --preview` from the extracted folder to include a configured VM.

> The preview uses its own profile under `${XDG_STATE_HOME:-$HOME/.local/state}/rusted-ai-projects`. It keeps the 1.0.0 binary version and uses a separate release tag. The [stable 1.0.0 release](https://github.com/Ashwath-Raj/Rusted-AI/releases/tag/v1.0.0) predates Projects and opens the Console on port 8484. Keep its installer and profile separate.

### Your first verified project

1. Select **New project → New private workspace → Local**. Give the project an objective such as *Create a welcome message in notes.txt*. Leave guest commands empty.
2. Add two acceptance criteria, one per line.

   ```text
   file notes.txt
   contains notes.txt | Welcome
   ```

3. Open **Files → New text file**, enter `notes.txt` and write `Welcome`. Choose **Review changes**, inspect the diff, then approve **Apply changes**.
4. Select **Run checks**. Open **Checks** to see why each condition passed. Choose **Review delivery** to save the source ZIP and verification summary.

Try replacing `Welcome` with `Hello`. The file still exists, so the first check passes. The second fails. **History** lets you compare the two revisions and their evidence. This distinction also matters when a build exits successfully but produces the wrong output.

## Architecture

The host keeps the project, policy and evidence. The guest supplies the desktop and execution environment. Two independent boundaries separate a proposed action from a change to your real files.

```mermaid
flowchart TB
  subgraph host["Ubuntu host · durable state"]
    UI["Control Room · Leptos + Axum"]
    A["Rust coordinator · tasks and checkpoints"]
    M["Gemma E2B · embedded mistral.rs"]
    P{"Rust policy and operator approval"}
    B["Workspace broker · staging and diff"]
    S[("SQLite journal and local artifacts")]
    H["Granted host workspace"]
    UI -->|Objective and decisions| A
    A -->|Selected context| M
    M -->|Typed proposal| A
    A --> P
    A --> S
    P -->|Approved transfer| B
    H -->|Scoped snapshot| B
    B -->|Reviewed copy-back| H
  end
  subgraph vm["Disposable Ubuntu guest"]
    D["Desktop · browser and GUI apps"]
    G["Guest agent · staged files and commands"]
  end
  P -->|QMP input| D
  P -->|Typed requests over SSH| G
  B <-->|Task files| G
  D -->|Screenshots| A
  G -->|Receipts and results| A
```

### From a request to a result

| Layer | What it does | Implementation |
| --- | --- | --- |
| Interface | Shows the live desktop, project revisions, approvals and evidence. The native shell hosts the same loopback interface. | [UI](crates/rusted-ui) · [API](crates/rusted-api) |
| Coordination | Turns an objective into steps, tracks budgets and stops for approvals. Tokio runs jobs independently of a browser request. | [Application](crates/rusted-app) · [Agent](crates/rusted-agent) |
| Reasoning | Uses selected text and screenshots to propose the next action. The same local model handles language and vision. | [Inference](crates/rusted-inference) |
| Authority | Validates typed inputs, required capabilities, deadlines and approval scope. A changed revision requires a fresh decision. | [Types](crates/rusted-types) · [Policy](crates/rusted-policy) |
| Execution | Dispatches approved operations, controls QEMU and collects guest observations. Free-form model text cannot become a host shell command. | [Tools](crates/rusted-tools) · [VM](crates/rusted-vm) |
| Persistence | Stores task history and approvals in SQLite through SQLx. The broker keeps file contents, hashes and checkpoints in a private local store. | [Storage](crates/rusted-storage) · [Workspace](crates/rusted-workspace) |

The architecture documents call the deterministic Rust layer **System One**. It decides whether a proposal is valid and what evidence is still missing. Model output, webpages and downloaded files are untrusted inputs. A model can suggest a repair, but it cannot grant itself permission to apply one.

### How the interface maps to the work

- **Console** is for watching a computer task. Inspect the guest display, approvals, activity and resource use. Pause or cancel when the task needs intervention.
- **Projects** is for work that spans several sessions. **Overview** records the objective. **Files** and **Changes** show the current checkpoint and proposed edits. **Checks** connects results to a revision.
- **Handoff** shows what the next model or website will receive. **Private** separates sensitive drafts and destinations from the engineering brief. **History** records decisions. **Delivery** exports the selected source and evidence.

A project can have many objectives. Starting the next objective preserves earlier checkpoints. The [workflow guide](PROJECTS.md) walks through importing an existing repository, reviewing changes and recovering an interrupted operation.

## Inside the virtual machine

**QEMU** supplies virtual hardware. **KVM** lets Linux run the guest using the processor’s virtualization features. The reference desktop is a dedicated Xubuntu 24.04 guest with Xfce, LightDM and X11. The supplied profile assigns two virtual CPUs and 3,072 MiB of guest memory. The host runs the model separately.

| Channel | What crosses it | Why it is separate |
| --- | --- | --- |
| QMP over a Unix socket | VM lifecycle operations, supported keyboard and pointer events, screen capture | Only the VM manager handles the monitor socket. |
| SSH over a private TAP | Authenticated guest requests, staged files and structured results | The pinned guest key identifies the intended VM. The management link works with internet forwarding off. |
| Loopback display | The operator’s view of the desktop, including manual sign-in | With the reference configuration, a local VNC viewer uses `127.0.0.1:5900`. Keep it private. |
| Host firewall | Approved outbound connections from the guest | The guest cannot decide its own host forwarding policy. |

### What survives shutdown?

The base disk contains the guest OS and installed tools. A QCOW2 overlay holds changes separately from that base. With the default snapshot configuration, treat changes made inside the running desktop as disposable. **Export or transfer anything important before shutdown.** The host retains project checkpoints, recorded results and approved artifacts.

The workspace broker copies only the selected grant into staging. The guest has no live mount of your home directory. On return the broker checks paths, sizes, file types and hashes, builds a candidate change and presents the diff. Approving a project checkpoint and copying it back to a writable host grant are separate decisions.

For example, a guest can build a site, serve its output on guest loopback and open it in Brave. The app collects a screenshot and visible labels, then stops the preview server. You can inspect that evidence without exposing a server on your LAN. See [guest commands and preview](PROJECTS.md#guest-commands-and-preview).

### VM internet

The VM starts offline. Your laptop can have working Wi-Fi while the VM has no public access. Choose the permission that fits the job.

| Mode | What can connect | When it ends |
| --- | --- | --- |
| Offline | The private host–guest management channel stays available. Local files and previously cached dependencies remain usable. | Until an operator approves access |
| One operation | The host opens a timed window for an approved website or package step. Other guest processes can also use that window. | Completion, cancellation or the firewall deadline |
| Full session | **VM internet → Give VM full internet access** allows all guest apps to reach public IPv4 destinations. | **Disconnect VM internet**, VM stop or app shutdown |

The controller renews a 90-second firewall lease every 30 seconds during a full session. If the controller dies, the last lease expires. Closing a browser tab alone leaves a headless server running. Public access keeps private network ranges and new inbound connections blocked. Background guest programs can transmit data, so use a dedicated guest.

AI website actions still need individual approvals. Disconnect before isolated builds or autonomous Console tasks. A disabled button means you should check guest readiness and the [host adapter and firewall setup](setup.md#attach-the-guest-and-initialize-the-host-network). Leave `network_egress_enabled = false` in the profile.

<details>
<summary>See the VM internet controls in the offline state</summary>

![VM internet settings with the grant button disabled until a guest starts](docs/images/vm-internet.png)

</details>

## Local models and optional online assistance

**Local mode** uses Gemma 4 E2B-it Q4_K_M with its matching BF16 vision projector through the embedded mistral.rs Rust SDK. Allow about 4.2 GiB of disk for the pair and metadata. Plan for at least 16 GiB of host RAM for the full CPU setup. The app checks available resources before loading. **Release model memory** unloads the model and projector. The packaged profile also unloads them after ten idle minutes.

**Speech** is an optional source build. Silero detects speech, Whisper produces an editable transcript and Kokoro reads a result summary aloud. The CPU adapter runs locally. A transcript is a draft requiring review. See [speech setup](PROJECTS.md#optional-speech-build) and [model trials](docs/V2_MODEL_TRIALS.md) for measured limitations and the experimental models kept out of production routing.

**ChatGPT web** is optional and runs through the visible guest browser. Select **Without sign-in** or **Signed-in account**. The site may require authentication. Use **Private sign-in** for credentials. The app pauses automated observation during that step. Review the exact prompt, attachments and destination before sending. A reply can supply a ZIP, a patch or text files for inspection. The same checkpoint and verification rules apply.

### When a task is interrupted

Before dispatch, the application records the approved operation against its revision. If the controller stops after a command or send, the next session can inspect the receipt or visible conversation. An uncertain external action stays unresolved until there is evidence of its outcome. This prevents a restart from silently resubmitting a message or repeating an irreversible change.

## Deployment options

| Goal | Start here | Additional requirements |
| --- | --- | --- |
| Try Projects offline | `./rusted-ai --preview --no-guest` | Extracted preview and a browser |
| Use local reasoning | [Link the model to the preview](setup.md#use-the-unpacked-projects-preview) | Pinned weights, projector and metadata |
| Automate a desktop | [Provision the guest](setup.md#3-prepare-a-dedicated-guest), then `./rusted-ai --preview` | QEMU, `/dev/kvm`, a dedicated guest, keys and the private TAP |
| Run the stable Console | [Install 1.0.0](setup.md#1-install-the-control-room) | Separate profile on port 8484 |
| Build the native window or CUDA backend | [Build from source](setup.md#build-from-source) | GTK, WebKitGTK and compatible CUDA tooling for GPU builds |

The desktop build wraps the loopback application in Tao and Wry. The browser build serves it directly. Both are designed for one trusted user on one machine. Keep the Control Room, QMP and guest display off public interfaces. For the preview, use `./setup.sh --preview` for provisioning commands so the stable installation retains its own credentials and disk.

To build the CPU preview from a checkout with the [prerequisites](setup.md#build-from-source) installed, run the following from the repository root.

```bash
./scripts/package-linux.sh --preview
./scripts/test-linux-package.sh dist/projects-preview/rusted-ai-1.0.0-projects-linux-x86_64.tar.gz
```

## What has been verified

| Evidence | Scope |
| --- | --- |
| [Projects acceptance matrix](docs/V2_ACCEPTANCE.md) | Local editing and export, guest builds, interrupted work and a repair cycle using a real Ubuntu desktop and an isolated website |
| [VM internet session checks](docs/V2_ACCEPTANCE.md#vm-internet-session) | Operator form, permission ownership, disconnect and expiry with test doubles. A live multi-renewal run remains unverified. |
| [Stable CPU acceptance](docs/CPU_RELEASE_ACCEPTANCE_2026-12-21.md) | A guest file write, independent read-back and restart on the original 1.0.0 release |
| [Desktop examples](docs/GUI_SPREADSHEET_ACCEPTANCE_2026-12-21.md) | Firefox and Gnumeric spreadsheet tasks on the recorded CUDA workstation |

A live signed-out ChatGPT check confirmed that the prompt appeared in the guest browser. A complete live reply, download and follow-up repair remain unverified. A VM reduces risk, but guest tools, networking and credentials still require care. Read the [threat model](docs/security/THREAT_MODEL.md) before granting access to real data.

[Documentation index](docs/INDEX.md) · [System architecture](docs/architecture/SYSTEM_ARCHITECTURE.md) · [Project internals](docs/architecture/PROJECT_WORKFLOW.md) · [Task lifecycle](docs/architecture/AGENT_LIFECYCLE.md) · [Project status](docs/PROJECT_STATUS.md) · [Contributing and release checks](docs/operations/OPERATOR_GUIDE_AND_RELEASE_CHECKLIST.md)

Licensed under [Apache 2.0](LICENSE). Third-party software and separately obtained model files retain their respective licenses.
