#!/usr/bin/env bash
# Per-user Linux installer. No sudo or system configuration changes.
set -euo pipefail
umask 077
fail() { printf 'setup: %s\n' "$*" >&2; exit 1; }
usage() {
    cat <<'HELP'
Usage: ./setup.sh [--download-model | --model-dir DIR] [--guest-kit]
       ./setup.sh --attach-guest DISK.qcow2 HOST_KEY.pub
       ./setup.sh --check
No options installs the local CPU Control Room. Existing profiles are kept.
--download-model   Fetch and verify the pinned Gemma weights and metadata (~4.2 GiB)
--model-dir DIR    Use existing verified model assets in place
--guest-kit        Generate a private identity and a public guest provisioning ISO
--attach-guest     Register a powered-off dedicated guest and its verified SSH public key
--check            Report readiness of the selected installation
--preview          Put this first to configure the unpacked Projects preview.
                   No release install, launcher replacement or shared guest.
                   Example: ./setup.sh --preview --guest-kit
Read setup.md before preparing a guest or downloading model assets.
HELP
}
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
state=${XDG_STATE_HOME:-$HOME/.local/state}/rusted-ai
config=${XDG_CONFIG_HOME:-$HOME/.config}/rusted-ai
releases=${XDG_DATA_HOME:-$HOME/.local/share}/rusted-ai/releases
bin=$HOME/.local/bin
profile=$config/config.toml
launcher=$bin/rusted-ai
preview=0
if [[ ${1:-} == --preview ]]; then
    shift
    preview=1
    state=${XDG_STATE_HOME:-$HOME/.local/state}/rusted-ai-projects
    profile=$state/config.toml
    launcher=$root/rusted-ai
fi
vm=$state/state/vm-runtime
model=$state/models/gemma4-e2b
mode=install
assets=
disk=
pubkey=
kit=0
while (($#)); do
    case $1 in
        --help|-h) usage; exit ;;
        --check) [[ $# == 1 ]] || fail 'Use --check alone'; mode=check ;;
        --download-model) [[ -z $assets ]] || fail 'Choose one model option'; assets=download ;;
        --model-dir)
            [[ -z $assets && $# -ge 2 && -d $2 ]] || fail 'Supply one existing model directory'
            assets=$(realpath -- "$2"); shift ;;
        --guest-kit) kit=1 ;;
        --attach-guest)
            [[ $# -ge 3 && -f $2 && -f $3 ]] || fail 'Supply a QCOW2 disk and verified guest public key file'
            disk=$(realpath -- "$2"); pubkey=$(realpath -- "$3"); shift 2 ;;
        *) usage >&2; fail "Unrecognized argument $1" ;;
    esac
    shift
done
[[ $EUID != 0 ]] || fail 'Do not use sudo. Run setup.sh as your regular user.'
[[ $(uname -sm) == 'Linux x86_64' ]] || fail 'This package needs x86-64 Linux. See setup.md for source builds.'
for path in "$bin" "$config" "$state" "$releases"; do
    [[ $path == /* && $path != *$'\n'* ]] || fail 'Use absolute HOME and XDG directories'
done

if [[ $mode == check ]]; then
    [[ -x $launcher && -f $profile ]] || fail 'Run ./setup.sh to install the Control Room'
    "$launcher" --version
    if ((preview)); then
        "$launcher" --preview --check-config
    else
        RUSTED_AI_CONFIG="$profile" "$launcher" --check-config
    fi
    missing=0
    for path in "$model"/*.gguf "$model/metadata/tokenizer.json" "$vm/id_ed25519" \
        "$vm/known_hosts" "$vm/guest-overlay.qcow2" "$state/vm/ubuntu-desktop-guest.qcow2" \
        /usr/bin/ssh /usr/bin/qemu-system-x86_64 /usr/local/sbin/rusted-ai-egress-ctl; do
        if [[ ! -r $path ]]; then echo "Missing $path"; missing=1; fi
    done
    if [[ -d $model ]] && ! (cd "$model" && sha256sum --check --quiet "$(dirname -- "$(readlink -f -- "$launcher")")/packaging/model.sha256"); then
        echo 'Model verification failed'; missing=1
    fi
    if [[ ! -r /dev/kvm || ! -w /dev/kvm ]]; then echo 'KVM unavailable'; missing=1; fi
    if ! cmp -s /usr/local/sbin/rusted-ai-egress-ctl "$(dirname -- "$(readlink -f -- "$launcher")")/scripts/rusted-ai-egress-ctl"; then
        echo 'Host firewall helper differs from this package. Check timed access in setup.md before connecting.'
        missing=1
    fi
    if [[ ! -e /sys/class/net/rustedtap0 ]]; then echo 'Private guest TAP unavailable'; missing=1; fi
    if ((missing)); then echo 'Control Room installed. Optional task prerequisites are incomplete.'; exit 2; fi
    echo 'Default files and devices present. Start the app to verify live VM and inference readiness.'
    exit
fi

# GitHub's automatic source archives contain no executables.
if [[ ! -f $root/SHA256SUMS ]]; then
    [[ -f $root/Cargo.toml && -x $root/scripts/package-linux.sh ]] ||
        fail 'Missing package manifest. Extract the complete Linux release archive.'
    fail 'This is a source checkout. Run scripts/package-linux.sh first or download the Linux tar.gz asset.'
fi
(cd "$root" && sha256sum --check --quiet --strict SHA256SUMS) || fail 'Damaged archive. Download it again.'
version=$(<"$root/VERSION")
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || fail 'Invalid release version'
if ((preview)); then
    dest=$root
    "$launcher" --preview --check-config
    for path in "$state"/{state,vm,models,data,artifacts} "$vm"; do
        [[ ! -L $path ]] || fail "Refusing symlinked preview directory $path"
        mkdir -p -- "$path"
        [[ -O $path && -d $path ]] || fail "Expected a directory owned by this user at $path"
        chmod 700 "$path"
    done
    stage=$(mktemp -d "$state/.prepare.XXXXXXXX")
else
    dest=$releases/$version
    if [[ -e $launcher || -L $launcher ]]; then
        [[ -L $launcher && $(readlink -- "$launcher") == "$releases/"*/rusted-ai ]] ||
            fail "Refusing to replace an unrelated $launcher"
    fi
    [[ ! -L $profile && ! -L $dest ]] || fail 'Refusing symlinked profile or release directory'
    mkdir -p -- "$bin" "$config" "$releases" "$state"/{data,artifacts,models,vm} "$vm"
    chmod 700 "$state" "$config" "$state/state" "$vm"
    stage=$(mktemp -d "$releases/.install.XXXXXXXX")
fi
tmpmodel=
cleanup() {
    rm -rf -- "$stage"
    if [[ -n $tmpmodel ]]; then rm -rf -- "$tmpmodel"; fi
}
trap cleanup EXIT
if ((!preview)); then
    if [[ ! -e $dest ]]; then
        mkdir "$stage/package"
        # Install only manifest entries, never adjacent downloads or personal files.
        while read -r digest file; do
            [[ $digest =~ ^[[:xdigit:]]{64}$ && $file == ./* && $file != *..* && ! -L $root/$file ]] ||
                fail 'Invalid manifest entry'
            install -Dm600 -- "$root/$file" "$stage/package/$file"
        done <"$root/SHA256SUMS"
        install -m600 "$root/SHA256SUMS" "$stage/package/"
        (cd "$stage/package"; sha256sum --check --quiet --strict SHA256SUMS
         chmod 700 rusted-ai setup.sh bin/* scripts/*)
        [[ $("$stage/package/bin/rusted-app" --version) == "RUSTED AI $version" ]] ||
            fail 'This binary cannot run on this host. See setup.md.'
        mv -T -- "$stage/package" "$dest"
    else
        if ! cmp -s "$dest/SHA256SUMS" "$root/SHA256SUMS" ||
            ! (cd "$dest" && sha256sum --check --quiet --strict SHA256SUMS); then
            fail "Existing $dest differs. Move that directory aside before reinstalling."
        fi
    fi
    if [[ ! -e $profile ]]; then
        install -m600 "$dest/packaging/config.toml" "$profile"
    fi
    (cd "$state" && "$dest/bin/rusted-app" --check-config --config "$profile")
    ln -sfnT -- "$dest/rusted-ai" "$launcher"
    printf 'Installed %s\nProfile   %s\nState     %s\n' "$launcher" "$profile" "$state"
fi

verify_model() { (cd "$1" && sha256sum --check --strict "$dest/packaging/model.sha256"); }
if [[ -n $assets ]]; then
    if [[ -e $model || -L $model ]]; then
        [[ $assets == download || $assets -ef $model ]] || fail "Model directory already exists at $model"
        verify_model "$model"
    elif [[ $assets == download ]]; then
        command -v curl >/dev/null || fail 'Install curl to download model assets'
        tmpmodel=$(mktemp -d "$state/models/.gemma.XXXXXXXX")
        mkdir "$tmpmodel/metadata"
        while read -r digest file; do
            case $file in
                metadata/*) remote=google/gemma-4-E2B-it/resolve/4adf15748de9e1a0097b6274cee9c15836c41c37/${file#metadata/} ;;
                *.gguf) remote=lmstudio-community/gemma-4-E2B-it-GGUF/resolve/eed445ccfb8aef2e279df1a97e133baf06e443b4/$file ;;
                *) fail 'Unknown model file' ;;
            esac
            echo "Fetching $file"
            curl -q --proto '=https' --proto-redir '=https' -fL --retry 2 --progress-bar \
                "https://huggingface.co/$remote" -o "$tmpmodel/$file" ||
                fail 'Download failed. See setup.md for offline installation.'
            (cd "$tmpmodel" && printf '%s  %s\n' "$digest" "$file" | sha256sum -c -)
        done <"$dest/packaging/model.sha256"
        mv -T -- "$tmpmodel" "$model"
        tmpmodel=
    else
        verify_model "$assets"
        ln -sT -- "$assets" "$model"
    fi
fi
if ((kit)); then
    for tool in ssh-keygen genisoimage; do command -v "$tool" >/dev/null || fail "Missing $tool"; done
    [[ ! -L $vm/id_ed25519 && ! -L $vm/id_ed25519.pub && ! -L $state/guest-kit.iso ]] ||
        fail 'Refusing linked guest credentials or provisioning disc'
    if [[ ! -f $vm/id_ed25519 ]]; then
        [[ ! -e $vm/id_ed25519.pub && ! -e $vm/known_hosts ]] || fail 'Incomplete guest identity. Check your backup.'
        ssh-keygen -q -t ed25519 -N '' -C rusted-guest -f "$vm/id_ed25519"
    fi
    mkdir "$stage/kit"
    ssh-keygen -y -f "$vm/id_ed25519" >"$stage/kit/host.pub"
    cp "$dest"/bin/rusted-{controls,guest-agent,display-observer} "$dest/scripts/install-guest.sh" "$stage/kit/"
    genisoimage -quiet -R -J -V RUSTEDKIT -o "$stage/kit.iso" "$stage/kit"
    mv -T "$stage/kit.iso" "$state/guest-kit.iso"
    echo "Provisioning disc for the guest: $state/guest-kit.iso"
fi
if [[ -n $disk ]]; then
    [[ ! -L $vm/id_ed25519 && ! -L $vm/id_ed25519.pub ]] || fail 'Refusing linked guest credentials'
    [[ -f $vm/id_ed25519 && -f $vm/id_ed25519.pub ]] || fail 'Prepare the guest with --guest-kit first'
    [[ $disk != *','* && $disk != *$'\n'* ]] || fail 'Choose a disk path without commas or newlines'
    base=$state/vm/ubuntu-desktop-guest.qcow2
    overlay=$vm/guest-overlay.qcow2
    for file in "$vm/known_hosts" "$overlay" "$base"; do
        [[ ! -e $file && ! -L $file ]] || fail "Refusing to replace existing guest file $file"
    done
    read -r type key _ <"$pubkey" || [[ -n ${key:-} ]] || fail 'Empty guest public key'
    [[ $type == ssh-ed25519 && $key =~ ^[a-zA-Z0-9+/]+=*$ ]] || fail 'Expected an Ed25519 host public key'
    printf '%s %s\n' "$type" "$key" >"$stage/key.pub"
    ssh-keygen -lf "$stage/key.pub"
    printf '169.254.42.2 %s %s\n' "$type" "$key" >"$stage/known_hosts"
    qemu-img info -f qcow2 "$disk" >/dev/null
    qemu-img create -f qcow2 -F qcow2 -b "$disk" "$stage/overlay.qcow2"
    ln -sT -- "$disk" "$base"
    mv -T "$stage/known_hosts" "$vm/known_hosts"
    mv -T "$stage/overlay.qcow2" "$overlay"
    echo 'Attached the guest with a dedicated overlay. Keep its base image in place.'
fi
if ((preview)); then
    printf 'Start the preview with "%s" --preview\n' "$launcher"
else
    printf 'Start with "%s" and open the loopback address printed at startup.\n' "$launcher"
fi
