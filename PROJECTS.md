# Working in Projects

Open [Projects](http://127.0.0.1:8484/projects) in the local Control Room. These instructions apply to the current source build. The published 1.0.0 release predates Projects. Start from [setup.md](setup.md) for guest provisioning or [build from source](setup.md#build-from-source). Keep the application and display on a trusted, single-user computer.

## Try the Linux preview alongside an installation

For a native build, set `start_in_projects = true` under `[control_room]` in the TOML profile to open Projects first. The **Console** tab still opens the guest view. Startup stops if another application is using the configured port.

If the configured VM fails to start, choose **Open Projects without guest** on the native startup screen. For a faster local session launch `rusted-app --no-guest` or use `./rusted-ai --preview --no-guest` in the preview archive. This choice applies to one launch. It skips the VM and its network setup, retains the same project database and leaves guest commands, websites and previews unavailable. You can still use the configured local model, review files, run file checks and export your work. Restart normally to reconnect the guest.

If you received the **Projects preview archive**, verify its checksum and extract it into a new folder. From the extracted folder run `./rusted-ai --preview`, then open [Projects on port 18484](http://127.0.0.1:18484/projects). Stop it with Ctrl+C. This preview keeps a separate configuration and project state in `${XDG_STATE_HOME:-$HOME/.local/state}/rusted-ai-projects`. The default port of a normal install is still 8484. The preview starts with a clean profile and no VM or models. Leave the original database, guest and credentials in your existing install. For offline model linking, a separate guest kit and disk registration, use [preview setup](setup.md#use-the-unpacked-projects-preview). Keep `--preview` first on every setup command to leave the installed release untouched.

## Try a local project first

Open **System status** from the top right to check the guest, model and workspace. On a small screen, use the sliders button. Keyboard users can open it with Enter and return with Escape.

**Guest offline** means the app has no running VM connection. **Guest internet** shows the current permission, independently of the laptop’s Wi-Fi. Opening the panel reads local state only. You can [grant internet for a VM session](#give-the-vm-internet-access) or approve one web action at a time.

File checks work with no model, browser account or virtual machine. This exercise uses a scratch project and leaves your existing workspaces alone.

1. Choose **New project**, **New private workspace** and **Local**. Name the project *Release notes*. Enter *Create a one-line welcome message in notes.txt* as the objective.
2. Under **Acceptance criteria**, enter the two lines below. Choose **Examples** for the four supported check formats. Leave guest commands empty and create the project.

   ```text
   file notes.txt
   contains notes.txt | Welcome
   ```

3. Open **Files → New text file**. Enter `notes.txt` as the path and `Welcome` as the contents. Choose **Review changes**. Inspect the diff and hashes, then approve **Apply changes**.
4. Review the proposed verification, then choose **Run checks**. The overview should show two passing conditions. **Checks** shows the current evidence. Use **Older**, **Newer** or a run number to inspect previous results. **History** links each requested scope and one-use decision to the resulting revision.
5. Choose **Review delivery**. Save the source ZIP and verification summary. Try a **New objective** on the same project. The original checkpoint and evidence remain available.

A file named `notes.txt` with the wrong text should pass only the first condition. A report from an older objective is reusable only for the identical brief and source tree. A completed command alone cannot produce a verified result.

### Make another edit

Choose **Files**, select the path and choose **Edit text**. Review the proposed change, apply it and run the checks again. A draft lasts only on the current page. **Cancel** discards the draft, and rejecting a review keeps the existing file. If another tab changes the project during editing, reopen the current version before trying again.

The editor accepts a single nonempty UTF-8 file up to 64 KiB inside your project scope. New files use LF. Existing files keep their LF or CRLF convention. Binary files, mixed line breaks, concealed controls and likely secrets cannot be edited here. Use **Import a change** for a larger source file, an archive or a patch. Both paths use the same checkpoint review. Nothing is copied to the original host directory when you approve the change.

## Find a saved project

Open **All projects** from the sidebar. On a phone, **All projects** sits beside **New project**. Type part of a project name or ID, choose a status and press **Search**. Either filter can be used on its own. **Review needed** finds pending approvals. **Needs attention** includes blocked, partial, failed and expired objectives. The counts reflect your last text search across every page. The directory shows up to 20 matches per page, ordered by last activity. Choose **Clear filters** to see every project again.

The ID above an open project's title matches the ID in the directory. Select **Projects** beside the ID to return to the directory. The sidebar shows up to eight projects and keeps the open project first. The local browser can retain search text in its history. Avoid including personal details in project titles.

## Bring an existing repository

Register a narrow existing directory in the application TOML profile and restart. Use a separate path outside the app's state. The first example allows inspection and local work. The second allows reviewed copy-back.

```toml
[[workspace.grants]]
grant_id = "example-read"
host_path = "/absolute/path/to/a/small-project"
mode = "read_only"

[[workspace.grants]]
grant_id = "example-write"
host_path = "/absolute/path/to/a/different-project"
mode = "read_write_staged"
include_globs = ["README.md", "Cargo.toml", "Cargo.lock", "src/**", "tests/**"]
exclude_globs = ["tests/private/**"]
```

Use `include_globs` to capture only the parts you need from a larger checkout. Leave it out to include all eligible files. Paths are relative to the grant. A single `*` stays within one path component, `?` matches a single character and a leading `**/` includes zero or more directories. For example, `**/README.md` includes `docs/README.md` and excludes `docs/private-README.md`. Exclusions take priority. For compatibility with earlier grants, an exclusion beginning with `**/` can also exclude a matching filename suffix. The same filters apply when returning files. Include any paths you plan to create.

Select the grant when creating the project. The broker captures eligible files and records an immutable tree digest. When available, it records the Git branch and commit, then compares the selected files with the Git index. **Files** can flag modified, missing or untracked files. This comparison covers only the eligible paths in scope. A missing or unsupported index leaves the comparison unavailable. Changes are made against this private snapshot. Host edits, including untracked files, can invalidate a transfer. Inspect disagreements manually and start from a fresh snapshot to incorporate new host changes. A host grant never creates a live mount into the guest.

- Use **Context** for requirements, authoritative references, design constraints and instructions. **Files** flags repository instructions, manifests and scripts for inspection. Use **File scope** for an allowlist of exact relative paths and directory prefixes, one per line.
- A project tree is limited to 256 files, 2 MiB in total and 16 path components. Use a clean source directory without build caches, package installations, secrets or symlinks. The private project vault has a separate 128 MiB limit. Avoid using a home directory as a grant.
- Open **Context and reference files** on the project form for requirements, design screenshots and supporting documents. On a later objective, saved text opens under **Project context**. Attach new references from Files.
- **References** stay separate from the source tree. Up to eight selected files totalling 2 MiB can accompany a single website message. A reference can include personal information. Check each selection.
- Upload a ZIP, a single file with its relative destination, or a unified diff. An ordinary ZIP updates only the supplied paths. Select explicit whole-tree replacement only after checking the removal list. Checkpoints preserve the prior tree. A unified diff must match the selected base. The guest can additionally run `git apply --check` when ready.
- **Files** lists the source checkpoint. For more than eight files, use **Find** to match any part of a path. Select a result to read it and **Browse files** to return to the list. Previews are limited to 64 KiB of text.
- **Changes** opens the most recent comparison. Select an earlier change by its number and filename. Expand the file count to jump between files. On wider screens the two number columns show the old and new line positions. Narrow screens show one number, using the old position for deletions. If a preview is limited, its counts cover only the displayed lines. Save **Diff** for the complete patch. **History** lets you review a restore as a new change. A restore preserves the audit trail. There is no automatic Git commit, push, deployment or host deletion.

## Decide what counts as success

Use one condition per line. Matching is case-sensitive. Prefer specific text that distinguishes the requested behavior from a generic success message.

| Condition | What counts |
| --- | --- |
| `file README.md` | The checked tree contains this file. |
| `contains index.html \| Welcome` | This file contains the specified text. |
| `output Built offline` | A successful guest command returned this text in untruncated standard output. |
| `visible Open report` | The approved guest preview exposed this text in its visible accessibility labels. |

Other prose remains unverified. With no guest commands selected, file checks examine the checkpoint. After a guest run they read the staged files back, including any generated output. Build outputs do not automatically enter the source ZIP. If a check timed out, failed or produced incomplete evidence, inspect the receipt before deciding whether to run anything again.

### Guest commands and preview

Use the guest helper from the same build as the app. Each approval checks the guest account before sending any project data. If verification fails, check that the host firewall reports **deny** (and **timed-deny** from `project-status` for online tasks), SSH reaches the dedicated guest and the guest user has no administrator permissions. Install the matching helper using the [guest setup instructions](setup.md#3-prepare-a-dedicated-guest). Request a fresh review after fixing the guest.

Review the exact commands under **Execution**. The supported recipes cover Cargo, npm, pytest, Go, Make, a Node syntax check and a static web preview. Provision only the needed toolchains in the guest. The choices have a fixed order and at most eight can be selected. Adjust **Run limits** before creating the objective. A batch reserves all selected commands. If a command fails and the controller confirms that later steps never started, those steps return to your remaining budget. An uncertain run keeps its reservation.

The **Selected** label stays visible when you collapse a command list with a checked step or dependency install. When the guest is offline, you can still save the brief, prepare a handoff and review it. Open **Guest setup** for connection instructions. Approval of guest work becomes available after the guest connects. If the review expires first, request a new one. Leave commands and installation empty to check only the saved files.

- Open **Guest commands → Dependencies**. Choose **Skip installation** for a self-contained project. For new downloads, select Cargo or npm online, then the required build and test commands. The install always runs first and counts toward the eight-command limit. Registry steps validate manifests and lockfiles. Dependency names, versions and network metadata can reach the registry. Install scripts, arbitrary registries, local overrides and Git dependencies are outside this workflow.
- On a later objective in the same project, choose **guest cache (offline)** for the same package manager. **Checks** shows whether the previous install saved a cache, its size and digest. The original guest must still have those files. A changed manifest, lockfile, missing cache or failed integrity check stops reuse. There is no automatic online retry.
- The approved registry step temporarily enables guest internet. Later recipes run offline with a private home and the staged project. Running build scripts and tests still executes project code inside the isolated guest. Review dependencies, scripts, Makefiles and build settings first.
- **Preview web page** checks `dist/index.html`, `build/index.html`, `out/index.html` and `index.html` in that order. It serves the first match on guest loopback, opens a disposable Brave profile and saves a screenshot and visible labels, then stops the server. Inspect the screenshot for layout and color. Optional English OCR and Gemma suggestions are review aids and never satisfy a condition on their own.
- **Review checks** is also available after loading a saved workspace. **Take control** requests a pause and **Cancel** stops the current attempt where possible. A side effect that already happened may still need inspection. **Recheck command receipts** reads an interrupted run without starting another one. A recovered receipt can confirm a command outcome while acceptance remains unverified.

## Give the VM internet access

1. Start RUSTED AI with a [dedicated Ubuntu guest and the current host firewall helper](setup.md#3-prepare-a-dedicated-guest). Leave `vm.network_egress_enabled = false`. The VM starts offline.
2. Select **VM internet** in the Projects header or the Console’s Live Environment toolbar. On a narrow screen select the globe. **System status → Manage VM internet** opens the same page.
3. Choose **Give VM full internet access**. Wait for **Access on**. Every app in the VM can now reach public IPv4 sites and services without a site list or repeated connection prompts. This includes background programs that can send guest data. Host files, private network ranges and new inbound connections remain isolated.
4. Choose **Disconnect VM internet** to return to individual approvals. Stopping the VM or quitting RUSTED AI also ends the session. Closing a browser tab alone leaves a headless server running. If the controller crashes, the last firewall lease expires within 90 seconds. A new session starts offline.

The same approval rules apply to signed-out and signed-in ChatGPT. Web actions, uploads and sends still have their own reviews and deadlines. **End sign-in step** stops the reviewed step but keeps full VM internet on. In the default mode **End network access** ends the temporary connection. Disconnect before running isolated guest builds or autonomous Console tasks. Local project files, checks, exports and local advice remain available.

**VM offline** means you must attach and start the VM first. **Check firewall** means the app could not verify disconnection. Retry Disconnect or stop the VM and check the [network setup](setup.md#vm-internet-for-a-session). **Refresh status** checks local permission state. A website can still be unreachable or require sign-in.

## Work with an assistant

### Locally

Open **Handoff → Model settings** to compare available memory with the requirements for loading Gemma. CUDA profiles show the configured **GPU layers** and **Free VRAM** when a reading is available. Every load needs 5,120 MiB free on the GPU. The driver can retain some buffers until you exit. Refresh Handoff after other GPU work finishes. An unavailable reading gives no assurance of sufficient memory. The app checks resources again when you approve an inference request.

Handoff shows how much text fit in the local request. Gemma needs room for the answer, plus space for an image when you ask about a preview. Long supporting notes may be shortened. The app keeps the objective, question and original file for a replacement intact. If those alone are too big, shorten the question or work on a smaller file.

Use **Release model memory** in Handoff to unload Gemma and the projector while the application remains open. Finish any running work or pending review first. The next approved local request checks the files and available memory again. The preview profile releases the model automatically after ten idle minutes. In your configuration, set `idle_unload_secs` under `[inference]` to change the interval. Zero or an omitted setting keeps the model cached until manual release or shutdown.

Only one RUSTED AI process on this Linux account should load a CUDA model at a time. If another preview or session is using it, release its model first. Closing a browser tab leaves a headless server running. Stop it with Ctrl+C in the terminal where it started.

Before starting the Control Room, run `rusted-app --config /path/to/config.toml --check-model` to test the configured backend. If you extracted the CPU preview, use `./rusted-ai --preview --check-model` after setting up its model files. This reads the pinned files, checks available memory and loads Gemma and the vision projector. It prints the backend and load time or the load error, then exits without opening a guest, starting a server or reading a project. Use `--check-config` on its own for a lighter settings check. A model check requires the same memory as a normal load, so close any other instance using the model first.

Open **Handoff → Preview full handoff** to inspect the brief before saving or sharing it. With the pinned Gemma model and projector configured, choose a local task in **Handoff**. Ask for a plan, an explanation of the current check results, an interpretation of the latest preview or a single-file draft. Existing input files must be text of at most 8 KiB. Review any proposed draft like an imported change. Open **Model and runtime** below a suggestion for model load and inference times, token usage, app memory and optional free VRAM. The full record includes asset hashes. Use **Older** and **Newer** to move through local suggestions and browser activity independently. A model response is a suggestion. The model cannot run commands or approve work. The planner and math candidates remain disabled.

### Through a visible ChatGPT session

Choose **ChatGPT web** when creating the project or a **New objective**. The site runs in Brave inside the Ubuntu guest. Use English accessibility labels and either an approved network window or [full VM session access](#give-the-vm-internet-access). The host can have working Wi-Fi while the guest is offline. Close unrelated guest windows before enabling internet. Use a non-sensitive test project first.

1. Select **ChatGPT access**.
   - **Without sign-in** starts a separate browser profile for this project. Keep that guest window open. The app compares the previous prompt and reply before a follow-up. If the chat is lost, choose **New objective** and **Start a fresh chat in a separate window**. A new chat does not inherit the old conversation. [OpenAI describes the limits of signed-out access](https://help.openai.com/en/articles/9125172-the-chatgpt-home-page). If the website asks you to sign in, you can pause or continue locally.
   - **Signed-in account** uses a dedicated profile. Enter the visible account name and guest profile. Leave the conversation URL blank for a new conversation or enter the exact `https://chatgpt.com/c/…` address. The release checklist still requires a dedicated live account test.
2. If signing in, choose **Handoff → Private sign-in** and approve the time limit. Use the guest display yourself. With the standard configuration a local VNC viewer can connect to `127.0.0.1` on TCP port `5900`. Never expose that display. Enter credentials only on the actual site. Avoid typing secrets into the Control Room. Finish the private sign-in step when done. With session access on, use **Disconnect VM internet** separately to turn internet off. In either mode, **Handoff → Inspect conversation** requests a read-only check of the visible destination.
3. In **Handoff**, add any turn-specific instructions. Select only the required references, source files, accepted diff and preview. Check the entire prompt. It can include the objective, dossier, criteria, file names, branch, digests, changed paths and short failure excerpts even if no files are selected. The review shows the outbound text, attachment names, sizes and hashes. Editing the review invalidates the original approval.
4. Approve a single send. An optional progress setting refreshes the page every five seconds while the attempt is running. RUSTED AI checks the composer, selected access mode and destination, then waits for the response. Required sign-in, a challenge, a limit, ambiguous controls, an incomplete file or a refusal can block progress. Check the actual page and intervene yourself. Never try to bypass a site challenge.
5. Inspect the candidate. A single supported download can go directly to review. For multiple files, select the intended one in **Handoff**. The website cannot approve code or tell the controller that tests passed. Approving the change prepares a separate verification review. If a check fails, inspect the proposed repair prompt and decide whether to include focused evidence. Each new send needs its own approval.
6. To stop, close private windows inside the guest, then confirm **I closed the windows**. Screenshot capture and other desktop work remain suspended until the private session is released. An ephemeral guest loses its profile on shutdown. The local project and any verified conversation address survive. A signed-out chat can be lost even when the local transcript is intact.

Starting a new objective can switch between local and browser reasoning. Switching to Local preserves your linked conversation. Hidden web fields on a local form cannot overwrite it. Local file work stays available when the guest or website is offline. If an attempt was interrupted after submission, inspect the original conversation or download. **Record observation** records your account of what happened. It cannot retroactively verify an outcome. Never send a second copy while the first may be pending.

If the website was interrupted during a transfer, return to **Handoff** and review the file in the original reply. **Check existing download** only inspects the original guest attempt. It will not click the link again. If the guest lost the file or the transfer never finished, inspect the guest window before requesting a replacement. A lost receipt can consume that attempt's full byte allowance.

### When the signed-out site only returns text

The reviewed prompt asks for a download first. If that is unavailable, it gives ChatGPT a second way to propose up to eight new or updated UTF-8 files in a single JSON response of at most 48 KiB. The response must name the current tree and include each complete file. For a site with no upload control, leave attachments unchecked. To ask for a smaller change, describe it in the instructions for this turn.

**Handoff** labels a ZIP assembled locally from the reply. Inspect the diff before you approve anything. The guest does not run instructions from the response. A partial answer, an extra command, a duplicate path or a mismatched checkpoint cannot produce an approved change. Larger projects can use downloads or several small, individually reviewed changes.

## Optional private tasks

Use **Private** for a separate local profile and draft. Keep personal details out of the engineering dossier. A text or Markdown résumé can supply short `Field: value` lines. A flat JSON object with string values or arrays of strings also works. Add the file as a reference, import it and verify each fact. Corrections retain the source entry. An attached PDF can be disclosed in a reviewed application, but it is not parsed as facts.

Role search uses a JSON reference you supply. It matches local listings to a query and highlights gaps in confirmed facts. For example, a file for an offline exercise can contain

```json
[{
  "employer": "Example Studio",
  "title": "Developer",
  "location": "Pune",
  "requirements": ["Rust", "Go"]
}]
```

Only confirmed field values can populate answers. Leave unsupported claims out. Online application handling is limited to recognized forms at `https://jobs.lever.co/<company>/<job-uuid>/apply`. Messaging requires a single WhatsApp Web conversation showing both the intended contact and the approved international number. If those cannot be distinguished, stop.

**Opening**, **inspecting**, **filling** and **submitting** are separate approvals. A website can see text and attachments as soon as a form is filled. Confirm the exact destination and material before disclosure. A final click needs its own approval. An interrupted submission reserves that action across restarts and projects. Check the original page before taking further action.

## Review earlier results

Open **Checks**. Use **Older**, **Newer** or a run number to compare earlier results against the current objective. Select a guest screenshot to inspect it at full size. Use Escape to return to the checks. Earlier results can belong to different files or instructions.

With Kokoro configured, select **Listen · Kokoro** on the current run. After a few seconds, use the player under the written summary. Choose **Close player** to return. Speech is generated locally on demand and is omitted from project exports.

## Deliver, export or remove data

**Save handoff** downloads the text displayed in Handoff. **Save summary** downloads the verification summary. Both are plain text. Links for the source, handoff, summary, report and full export use the revision shown on the page. If the project has changed, refresh it and review the current files before downloading.

| Choice | Contents and effect |
| --- | --- |
| **Source ZIP** | The selected checkpoint. Build directories, private drafts and reference files stay separate. |
| **Project diff** | A comparison with the first checkpoint. This includes previous changes that have already been copied to the host. Binary files are represented by hashes. Use the ZIP for their contents. |
| **Verification summary** | A plain-text objective, evidence for each condition, guest command results, prior runs for the same brief, patch dry runs, changed files and limitations. Earlier runs are separate from current verification. |
| **Report JSON** | Project state, handoff and ordered events. The separate personal workflow record is omitted. The brief, account labels, filenames and logs can still be private. |
| **Full export** | A private ZIP with the report, personal workflow data and hash-verified reachable project files. It excludes browser cookies and login state. |
| **Review host changes** | Download **Host transfer diff** to compare with the last host baseline. Approve only the listed additions and replacements. Overwritten files are backed up. Omitted host files remain in place. A stale review link expires when the project revision changes. |
| **Review deletion** | Removes this project's local records and private vault, including submission deduplication records. Close and release any private browser first. A failed vault cleanup is retried at startup. |

Keep the database, backups, evidence and exported archives private. Deleting a project cannot withdraw a submitted message, remove a remote conversation, undo a host transfer or erase copies you saved elsewhere. Power off the disposable guest to discard its temporary workspaces, downloads and session. Deletion is logical and provides no guarantee of forensic erasure.

## Optional speech build

Speech is off by default. It uses CPU inference in-process and makes no runtime downloads. A WAV upload creates an editable draft. Review it before creating the objective. Only a separate, explicit approval can authorize a tool. **Listen** plays the short status printed in **Checks**, using a US English voice. Audio stays out of project storage. Your browser may retain a downloaded copy.

For a Linux x86-64 source build, obtain the [sherpa-onnx 2.0.4 static library](https://github.com/k2-fsa/sherpa-onnx/releases/download/v2.0.4/sherpa-onnx-v2.0.4-linux-x64-static-lib.tar.bz2). Review upstream terms for the assets you use. Verify the download before unpacking, keep it outside Git, and build from the repository root.

```bash
libdir="$HOME/models/rusted-speech"
(
  cd "$libdir" || exit 1
  echo '26b2dcc7d07885bf3d0662c656bd6f8bdd24f83dad024fead68b1571aba052ed  sherpa-onnx-v2.0.4-linux-x64-static-lib.tar.bz2' | sha256sum -c - &&
    tar -xjf sherpa-onnx-v2.0.4-linux-x64-static-lib.tar.bz2
) || exit 1
export SHERPA_ONNX_LIB_DIR="$libdir/sherpa-onnx-v2.0.4-linux-x64-static-lib/lib"
cargo build --release --locked -p rusted-app --features speech -j1
```

Use the [offline recognition assets](https://github.com/k2-fsa/sherpa-onnx/releases/tag/asr-models) and [offline synthesis assets](https://github.com/k2-fsa/sherpa-onnx/releases/tag/tts-models) below. Download only the sets you need. Verify these SHA-256 digests, then unpack the archives inside the configured directory, preserving their top-level names. Leave `silero_vad.onnx` directly in that directory. The file-level pins are in `packaging/speech.sha256` in the source checkout.

| File | SHA-256 |
| --- | --- |
| `silero_vad.onnx` | `9e2449e1087496d8d4caba907f23e0bd3f78d91fa552479bb9c23ac09cbb1fd6` |
| `sherpa-onnx-whisper-base.tar.bz2` | `911b2083efd7c0dca2ac3b358b75222660dc09fb716d64fbfc417ba6c99ff3de` |
| `sherpa-onnx-whisper-small.tar.bz2` | `486a46afbb7ba798507190ffe02fea2dd726049af212e774537efac6afb210a6` |
| `kokoro-multi-lang-v1_0.tar.bz2` | `554078e536e7f426be00f3bda601307dbc26b3baa3607af962abe61fe167c25c` |

```toml
[speech]
directory = "/absolute/path/to/rusted-speech"
small = false
```

Start the speech-enabled binary with this profile. Transcription requires Silero and either Base or Small, selected by `small`. Playback requires only Kokoro. Missing assets hide the corresponding controls. Mismatched files block use. Avoid symlinks. Use 16-bit PCM WAV up to 28 seconds and 2 MiB. English is the best-tested input. Hindi accuracy was poor and other regional languages are experimental. Prefer a typed objective if the transcript is inaccurate or incomplete.
