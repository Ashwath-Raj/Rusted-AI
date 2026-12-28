# Install RUSTED AI 1.0.0 on Linux

The [Projects walkthrough](PROJECTS.md) covers features in this source tree beyond the published 1.0.0 package. Rebuild the application and guest kit together for these features.

**Start with the Control Room.** The download includes the CPU runtime and three guest tools. A local browser displays the Control Room. To run a computer task, add the model and connect a dedicated Ubuntu guest. You can stop after any stage and continue later.

| Stage | What you need |
| --- | --- |
| Control Room | x86-64 Linux, glibc 2.39 or newer, Bash, GNU coreutils, gzip, tar and a browser. Ubuntu 24.04 or 26.04 is the target. |
| Reasoning and screenshots | About 4.2 GiB for the model pair and metadata. For a full CPU setup, plan for at least 16 GiB of host RAM and close other heavy workloads. Inference speed depends on your CPU. |
| Desktop automation | Hardware virtualization, access to `/dev/kvm`, QEMU, an X11 guest and free space for its disk. A dedicated Xubuntu 24.04 installation with Xfce and LightDM is the reference setup. |
| Network tasks | A private TAP, the administrator-installed firewall helper and an explicit decision for the task. |

## Use the unpacked Projects preview

With the Projects archive, run `./rusted-ai --preview` from the extracted directory. Open [Projects](http://127.0.0.1:18484/projects). The following commands operate only on the preview. They verify the unpacked files and keep its own configuration, model path, guest identity and overlay. Stop the app before changing the guest.

```bash
# Optional, to use a verified local model
./setup.sh --preview --model-dir "$HOME/models/gemma4-e2b"
./rusted-ai --preview --check-model

# For the dedicated guest, use these commands in step 3
./setup.sh --preview --guest-kit
state="${XDG_STATE_HOME:-$HOME/.local/state}/rusted-ai-projects"

# After the new guest is shut down and its public key is verified
./setup.sh --preview --attach-guest "$HOME/projects-guest.qcow2" "$HOME/projects-guest-host.pub"
./setup.sh --preview --check
```

Use the same new disk name throughout guest setup. Never attach two guests to the same TAP. The preview still needs the administrator-installed TAP and firewall for VM operations. The rest of this guide describes the standard release paths and port. Use the preview commands above in place of the corresponding release commands.

## 1. Install the Control Room

**Quick install.** Download [install.sh](https://github.com/Ashwath-Raj/Rusted-AI/releases/download/v1.0.0/install.sh) and inspect it. Run `bash install.sh` as your regular user. It fetches the archive over HTTPS, verifies its embedded checksum and runs the packaged installer. For the subsequent stages, change to the installed directory with `cd "${XDG_DATA_HOME:-$HOME/.local/share}/rusted-ai/releases/1.0.0"`. Skip the manual download below.

### Manual or offline install

Download the **Linux tar.gz** and its **.sha256** file from [the 1.0.0 release](https://github.com/Ashwath-Raj/Rusted-AI/releases/tag/v1.0.0). GitHub's automatic source archives require compilation. To download, check and install from a terminal, run the following as your regular user.

```bash
release=https://github.com/Ashwath-Raj/Rusted-AI/releases/download/v1.0.0
file=rusted-ai-1.0.0-linux-x86_64.tar.gz
curl -fLO "$release/$file" && curl -fLO "$release/$file.sha256" &&
sha256sum -c "$file.sha256" &&
tar -xzf "$file" &&
cd rusted-ai-1.0.0-linux-x86_64 &&
./setup.sh
```

If verification fails, stop and download a fresh copy. The installer checks the extracted files, installs under your user account and preserves an existing profile. It refuses to replace unrelated launchers. No Rust toolchain, CUDA toolkit, administrative privileges or internet access is needed for the basic installation from a verified archive.

```bash
"$HOME/.local/bin/rusted-ai" --version
"$HOME/.local/bin/rusted-ai" --check-config
"$HOME/.local/bin/rusted-ai"
```

Open [the Control Room](http://127.0.0.1:8484/) on this machine. Check [health](http://127.0.0.1:8484/health). On first launch the guest will be offline and health may show `degraded`. The model loads on demand. A successful configuration check validates TOML settings only.

Press Ctrl+C and let shutdown finish before changing guest files. Continue in the extracted directory for the commands below. You can also use the installed copy of `setup.sh` from the release directory in the paths table.

## 2. Install the model

Review the [Gemma model card and terms](https://huggingface.co/google/gemma-4-E2B-it) and [GGUF distribution](https://huggingface.co/lmstudio-community/gemma-4-E2B-it-GGUF) before downloading. Choose **one** option.

```bash
./setup.sh --download-model
```

This downloads two GGUF files and six metadata files over HTTPS. The installer checks each file's SHA-256 before activating the directory. The download needs curl, CA certificates and access to the publisher. It does not send your tasks to a hosted inference API.

For an offline installation, transfer the following files to one directory on this machine. Obtain the GGUF pair from [revision eed445c](https://huggingface.co/lmstudio-community/gemma-4-E2B-it-GGUF/tree/eed445ccfb8aef2e279df1a97e133baf06e443b4) and metadata from [revision 4adf157](https://huggingface.co/google/gemma-4-E2B-it/tree/4adf15748de9e1a0097b6274cee9c15836c41c37).

```text
gemma4-e2b/
├── gemma-4-E2B-it-Q4_K_M.gguf
├── mmproj-gemma-4-E2B-it-BF16.gguf
└── metadata/
    ├── chat_template.jinja
    ├── config.json
    ├── generation_config.json
    ├── processor_config.json
    ├── tokenizer.json
    └── tokenizer_config.json
```

```bash
./setup.sh --model-dir "$HOME/models/gemma4-e2b"
```

This verifies [the published hashes](packaging/model.sha256) and links the directory in place. Keep the original files there. The launcher sets `HF_HUB_OFFLINE=1`. Model assets are never part of the release archive.

## 3. Prepare a dedicated guest

To work on local files without booting a configured guest, use `./rusted-ai --no-guest` or `./rusted-ai --preview --no-guest`. The native app also offers **Open Projects without guest** after a VM startup failure. The next normal launch uses the original configuration.

Skip this stage if you only want to explore the UI. **Use a new VM.** Do not supply a daily-use machine, personal accounts, private browser profiles or mounted host folders. The guest setup changes login and network configuration inside the VM.

On the Ubuntu **host**, install the tools and verify virtualization access.

```bash
sudo apt-get update
sudo apt-get install qemu-system-x86 qemu-system-gui qemu-utils openssh-client \
  genisoimage nftables iproute2 sudo
test -r /dev/kvm && test -w /dev/kvm && echo "KVM ready"
./setup.sh --guest-kit
state="${XDG_STATE_HOME:-$HOME/.local/state}/rusted-ai"
```

If KVM is unavailable, enable virtualization in firmware. On Ubuntu, add your account to the KVM group with `sudo usermod -aG kvm "$USER"` if necessary, then sign out and back in. The kit contains the guest executables, setup script and a **public** key. The private key remains under `$state/state/vm-runtime`.

### Build the base image

Start from an [Xubuntu desktop ISO](https://xubuntu.org/download/). Verify the publisher's checksum. Use a fresh QCOW2 image with a virtio disk and the q35 machine type. The following example uses the ISO saved at `$HOME/Downloads/xubuntu.iso`. Change that one path to match your download.

```bash
disk="$HOME/rusted-guest.qcow2"
iso="$HOME/Downloads/xubuntu.iso"
test -f "$iso" && test ! -e "$disk" &&
qemu-img create -f qcow2 "$disk" 40G &&
qemu-system-x86_64 -enable-kvm -machine q35 -cpu host -m 4096 -smp 2 \
  -drive "file=$disk,if=virtio,format=qcow2" -cdrom "$iso" -boot d -nic none
```

Install the OS using a separate temporary administrator account, **not** `rusted`. Shut down after installation. For package installation only, boot the isolated setup guest with ordinary user-mode networking and no port forwards. This is a manual provisioning session. Keep the agent stopped.

```bash
qemu-system-x86_64 -enable-kvm -machine q35 -cpu host -m 4096 -smp 2 \
  -drive "file=$disk,if=virtio,format=qcow2" -cdrom "$state/guest-kit.iso" \
  -nic user,model=virtio-net-pci
```

In the **guest** administrator's terminal, install the tools. Add the graphical applications you want to test. Allow Firefox to finish initial installation.

```bash
sudo apt-get update
sudo apt-get install openssh-server xdotool xclip x11-utils x11-xserver-utils \
  libglib2.0-bin at-spi2-core systemd dbus-user-session netplan.io \
  firefox mousepad gnumeric unzip bubblewrap apparmor util-linux git make \
  gsettings-desktop-schemas dbus-daemon

sudo mkdir -p /mnt/rusted-kit
sudo mount -o ro /dev/sr0 /mnt/rusted-kit
sudo bash /mnt/rusted-kit/install-guest.sh --dedicated-guest
```

Optional English OCR can supplement the visible labels in a project preview. Before sealing the guest, install Tesseract and the pinned [legacy data](https://github.com/tesseract-ocr/tessdata/tree/074c37215b01ab8cc47a0e06ff7356383883d775) inside that guest. The fixed command selects [legacy mode](https://tesseract-ocr.github.io/tessdoc/Command-Line-Usage.html). The project uses OCR only as a reading aid. It may miss small controls.

```bash
sudo apt-get install tesseract-ocr curl
(
  set -eu
  scratch=$(mktemp -d)
  trap 'rm -f "$scratch/eng.traineddata" && rmdir "$scratch"' EXIT
  cd "$scratch"
  curl -fsSL --proto '=https' --proto-redir '=https' -o eng.traineddata \
    'https://raw.githubusercontent.com/tesseract-ocr/tessdata/074c37215b01ab8cc47a0e06ff7356383883d775/eng.traineddata'
  echo 'c0515c9f1e0c79e1069fcc05c2b2f6a6841fb5e1082d695db160333c1154f06d  eng.traineddata' | sha256sum -c -
  sudo install -D -m 644 eng.traineddata /usr/local/share/rusted-ai/ocr/eng.traineddata
)
```

If the disc is already mounted, run the script from its existing mount point. The script installs the guest tools, creates the unprivileged `rusted` user and workspace, sets Xfce auto-login and configures the single virtio network adapter for the next boot. Record the printed **Ed25519 public host key and fingerprint** from the trusted VM console. Never copy a private key. Shut the guest down cleanly and keep its base image offline.

For Projects, install the toolchains your project needs inside this guest. The website and visual preview tools require [Brave for Linux](https://brave.com/linux/) at `/usr/bin/brave-browser`, an English X11 session and the accessibility bus. Keep the browser sandbox enabled. Use a fresh, dedicated profile. The guest installer checks unprivileged bubblewrap operation and enables accessibility for the `rusted` account. If Ubuntu restricts user namespaces it loads a named AppArmor profile selected by the project runner. No host AppArmor changes are required. The runner refuses administrator accounts.

### Attach the guest and initialize the host network

On the **host**, put the single `ssh-ed25519 AAAA…` public key line in `$HOME/rusted-guest-host.pub`. Compare the printed fingerprint with the one you recorded. Stop if they differ.

```bash
ssh-keygen -lf "$HOME/rusted-guest-host.pub"
```

Read [the administrator script](scripts/setup-host-tap-and-firewall.sh) and [the firewall helper](scripts/rusted-ai-egress-ctl) first. Run the following only on a trusted, single-user Linux host. The administrator step creates `rustedtap0` at `169.254.42.1/30`, installs the root-owned helper, sets up its nftables table and grants your local account passwordless sudo for exactly the helper's `deny`, `allow`, `lease`, `status` and `project-status` commands. The source build requires the updated helper and sudoers entry even on hosts configured for 1.0.0. Keep `vm.network_egress_enabled = false` for Projects. A local operator can invoke those commands directly. Keep the app itself unprivileged.

```bash
sudo bash scripts/setup-host-tap-and-firewall.sh
sudo -n /usr/local/sbin/rusted-ai-egress-ctl status
sudo -n /usr/local/sbin/rusted-ai-egress-ctl project-status
./setup.sh --attach-guest "$HOME/rusted-guest.qcow2" "$HOME/rusted-guest-host.pub"
./setup.sh --check
```

Expect `deny` for `status` and `timed-deny` for `project-status`. A missing second reply or an unexpected answer blocks online project work. Stop the guest and have the administrator verify the matching helper and sudoers entry before retrying. After a host reboot, run the administrator setup step again if the TAP is missing. Do not attach another guest to that TAP. The app uses SSH at `169.254.42.2` with a pinned key, a local QMP socket and a loopback display. Never expose the Control Room or the display through a proxy, tunnel or port forward. Approved browsing uses the current default IPv4 interface and enables per-interface IPv4 forwarding. Revocation blocks forwarding on the TAP. It does not reset system interface settings or manage other firewall tables. Existing host firewall rules can also block connectivity.

### VM internet for a session

In the Projects preview, keep `network_egress_enabled = false` and start with the configured guest. Select **VM internet → Give VM full internet access** in the Console or Projects. The button authorizes outbound public IPv4 across the VM for this session. This includes background applications. Approvals for individual AI web actions still apply. The [walkthrough](PROJECTS.md#give-the-vm-internet-access) explains the states.

Use **Disconnect VM internet** before an isolated build, an autonomous Console task or a change of guest. A normal shutdown revokes the grant. A dead controller stops renewing its 90-second firewall lease. If disconnection is unconfirmed, stop the guest and check both status commands above. Never switch the persistent prototype flag on as a workaround.

**VM offline** indicates that the VM has not started. Check the disk, key and adapter setup above and restart without `--no-guest`. An absent `rustedtap0` or an older helper without `project-status` needs administrator setup. The button changes the guest firewall permission only. It cannot install the adapter, sign in to a website or reconnect your laptop to Wi-Fi.

## 4. Verify a first task

Start `"$HOME/.local/bin/rusted-ai"`. Allow time for the VM and authenticated SSH to start. Open [health](http://127.0.0.1:8484/health) and look for `vm_ready`. The model can remain unloaded until the first request. In the [Control Room](http://127.0.0.1:8484/) submit one task.

> Create a new file named first-run.txt inside the guest workspace containing exactly RUSTED_AI_AGENT_EXECUTION_VERIFIED. Read it back and report the result.

Review the destination and contents before approving. Look for the read-back, terminal state and evidence in the task history. For subsequent browser tasks, review each site and network request. You can inspect recorded workflows in [Memory](http://127.0.0.1:8484/ui/memory).

**The guest is disposable.** Shutting down discards guest changes, including new files. Preserve important outputs through a reviewed transfer before shutdown. The local task database and captured evidence persist independently.

## Paths and maintenance

| Default path | Contents |
| --- | --- |
| `~/.local/bin/rusted-ai` | Launcher symlink |
| `~/.local/share/rusted-ai/releases/1.0.0/` | Versioned program, scripts and documentation |
| `~/.config/rusted-ai/config.toml` | Editable profile |
| `~/.local/state/rusted-ai/` | Private working directory, model directory, SQLite database, artifacts and VM state |

XDG data, configuration and state directory overrides are respected. Profile paths are relative to the private working directory. Use `--config FILE` for another profile. To change the port edit `[control_room].port` and keep the bind address at `127.0.0.1`.

- **Reinstall or upgrade.** Stop the app. Run the new archive's `./setup.sh` using the same account. The installer keeps the profile, model, identity and task history. Back up your private state before upgrading.
- **Uninstall.** Stop the app. Remove the launcher symlink and the versioned program directory shown above. Review state and configuration separately before deleting any personal data. If host networking was installed, follow [the administrator removal procedure](https://github.com/Ashwath-Raj/Rusted-AI/blob/v1.0.0/docs/operations/OPERATOR_GUIDE_AND_RELEASE_CHECKLIST.md#remove-the-optional-host-network).
- **Check fails.** `--check` exits 2 for missing optional model or guest prerequisites. A configuration error exits 1. Check `--version` and `--check-config` separately.
- **Dynamic loader error.** Check `uname -m`, `getconf GNU_LIBC_VERSION` and `ldd bin/rusted-app` in the extracted folder. Use the source build on an older distribution. Never replace the system C library by hand.
- **Guest offline.** Confirm the disk, overlay, private identity and host pin are present. Check KVM permissions, the TAP and the helper. Use the physical guest console to confirm the host key before replacing a stale pin. If the private provisioning key changes, update the guest authorized key as well.
- **Control Room unavailable.** Check the printed address, change the port if it is occupied and wait for guest startup. Stop any other test instance that owns the same TAP or display before starting another VM.

## Build from source

Use this checkout with Git, rustup and the pinned toolchain. The [v1.0.0 source tree](https://github.com/Ashwath-Raj/Rusted-AI/tree/v1.0.0) reproduces the earlier release. Budget tens of GiB for a clean build. The CPU packaging command writes the archive and its checksum under `dist/`.

```bash
sudo apt-get install build-essential pkg-config libssl-dev jq git
rustup toolchain install 1.100.0 --component rustfmt --component clippy
./scripts/package-linux.sh
```

For the optional native desktop shell, install the GTK and WebKit development libraries and build the default features.

```bash
sudo apt-get install libgtk-3-dev libwebkit2gtk-4.1-dev
cargo build --release --locked -p rusted-app -p rusted-vm --bins -j2
```

### CUDA on a 6 GiB laptop

Use a driver and toolkit that can load the generated PTX. On the tested RTX 3050 the driver rejected a new CUDA 13.4 build although a cached probe passed. Check [the local trial results](docs/V2_MODEL_TRIALS.md) before selecting a toolkit. The portable CPU archive excludes CUDA.

This example targets the 3050 with a full CUDA 13.1 toolkit under `/usr/local` and the GTK dependencies above. Run it from the checkout. Set up `SHERPA_ONNX_LIB_DIR` as described in [optional speech](PROJECTS.md#optional-speech-build) to include voice features, or omit `,speech` below. Use a different build cache after changing toolkit versions or device family. The low-parallelism profile trades build time for lower peak memory.

```bash
export CUDA_HOME=/usr/local/cuda-13.1
export PATH="$CUDA_HOME/bin:$PATH"
export LD_LIBRARY_PATH="$CUDA_HOME/lib64${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
export CUDARC_CUDA_VERSION=13010 CUDA_COMPUTE_CAP=86
export CUDAFORGE_THREADS=1 RAYON_NUM_THREADS=2
cache="$HOME/.cache/rusted-ai-cuda131-sm86"
export CARGO_BUILD_BUILD_DIR="$cache/build"
export MISTRALRS_CUDA_BUILD_ROOT="$cache/objects"
export CARGO_TARGET_DIR="$PWD/target/linux-desktop-preview"
nvcc --version
cargo --config 'profile.release.package.mistralrs-core.opt-level=1' \
  --config 'profile.release.package.mistralrs-core.codegen-units=256' \
  build --release --locked -p rusted-app --no-default-features \
  --features 'axum-server,sqlite-sqlx,cuda,desktop,speech' -j1
```

Use an absolute path to a separate profile with `backend = "cuda"` in `[inference]`. Model paths must point to the pinned files. On the tested 6 GiB RTX 3050 laptop the [repeated-load profile](docs/V2_MODEL_TRIALS.md#releasing-and-reloading-gemma--loc-004-and-mod-013) uses `gpu_layers = 9` and `context_length = 2048` with the default single sequence. Omit the layer setting for automatic placement on other devices. Set `idle_unload_secs = 600` under `[inference]` for a ten-minute idle release. The default is zero, which keeps the model loaded. For a native launch into the new workspace, set `start_in_projects = true` in `[control_room]`. Run the executable from the intended private state directory.

```bash
export MALLOC_ARENA_MAX=2 MALLOC_TRIM_THRESHOLD_=131072 MALLOC_MMAP_THRESHOLD_=131072
app="$CARGO_TARGET_DIR/release/rusted-app"
profile=/absolute/path/to/config.toml
cd /absolute/path/to/private/state
"$app" --config "$profile" --check-config &&
"$app" --config "$profile" --check-model &&
"$app" --config "$profile"
```

`--check-model` validates files and actually loads the model with its vision projector. It exits before the normal launch, freeing that process's memory. This step is optional for file checks and imports. Leave the guest's network disabled by default.
