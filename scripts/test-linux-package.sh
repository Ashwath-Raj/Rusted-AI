#!/usr/bin/env bash
# Exercise an actual archive in a throwaway home without launching a VM or changing the host.
set -euo pipefail
[[ $EUID != 0 && $# == 1 ]] || { echo 'usage (unprivileged): scripts/test-linux-package.sh ARCHIVE.tar.gz' >&2; exit 1; }
archive=$(realpath "$1")
(cd "$(dirname "$archive")" && sha256sum -c "$(basename "$archive").sha256")
tmp=$(mktemp -d)
pid=
cleanup() {
    if [[ -n $pid ]]; then kill -TERM "$pid" 2>/dev/null || true; wait "$pid" || true; fi
    rm -rf -- "$tmp"
}
trap cleanup EXIT
export HOME="$tmp/new user"
unset RUSTED_AI_CONFIG XDG_CONFIG_HOME XDG_STATE_HOME XDG_DATA_HOME
mkdir "$HOME"
tar -xzf "$archive" -C "$tmp"
cd "$tmp"/rusted-ai-*-linux-x86_64
version=$(<VERSION)
app=$HOME/.local/bin/rusted-ai
conf=$HOME/.config/rusted-ai/config.toml
state=$HOME/.local/state/rusted-ai
if find . \( -name '*.gguf' -o -name '*.qcow2' -o -name '*.sqlite*' -o -name id_ed25519 -o -type l \) | grep .; then
    echo 'Unexpected package entry' >&2; exit 1
fi
cp packaging/config.toml "$tmp/good"
echo '# corrupt' >>packaging/config.toml
if ./setup.sh >"$tmp/corrupt.log" 2>&1; then echo 'Bad checksum accepted' >&2; exit 1; fi
[[ ! -e $app ]]
cp "$tmp/good" packaging/config.toml
mkdir -p "$HOME/.local/bin"
printf 'keep\n' >"$app"
if ./setup.sh >"$tmp/conflict.log" 2>&1; then echo 'Foreign file replaced' >&2; exit 1; fi
[[ $(<"$app") == keep ]]
rm -- "$app"
./setup.sh
[[ $("$app" --version) == "RUSTED AI $version" ]]
"$app" --help | grep -q 'check-config'
[[ $(stat -c '%a' "$conf") == 600 && $(stat -c '%a' "$state") == 700 ]]
port=$((30000 + RANDOM % 16000))
sed -i "s/port = 8484/port = $port/" "$conf"
cp "$conf" "$tmp/changed"
./setup.sh
cmp "$conf" "$tmp/changed"
"$app" --check-config
sed 's/127.0.0.1/0.0.0.0/g' "$conf" >"$tmp/bad.toml"
if "$app" --config "$tmp/bad.toml" --check-config >"$tmp/bad.log" 2>&1; then
    echo 'Non-loopback profile accepted' >&2; exit 1
fi
code=0
./setup.sh --check >"$tmp/check.log" 2>&1 || code=$?
[[ $code == 2 ]]
mkdir "$tmp/empty"
if ./setup.sh --model-dir "$tmp/empty" >"$tmp/missing.log" 2>&1; then echo 'Bad model accepted' >&2; exit 1; fi
[[ ! -L $state/models/gemma4-e2b ]]
url=http://127.0.0.1:$port
for run in 1 2; do
    "$app" >"$tmp/runtime.log" 2>&1 &
    pid=$!
    for _ in {1..90}; do
        if ! kill -0 "$pid" 2>/dev/null; then cat "$tmp/runtime.log"; exit 1; fi
        if curl --noproxy '*' -fs "$url/health" >"$tmp/health"; then break; fi
        sleep 0.25
    done
    jq -e '.payload | .vm_ready==false and .active_tasks==0 and .pending_approvals==0' "$tmp/health" >/dev/null
    curl --noproxy '*' -fsS "$url/" >"$tmp/ui"
    grep -qi 'RUSTED AI' "$tmp/ui"
    [[ -s $state/data/rusted-ai.sqlite3 ]]
    kill -TERM "$pid"
    wait "$pid"
    pid=
    echo "Control Room run $run passed"
done
./setup.sh --guest-kit
iso=$state/guest-kit.iso
isoinfo -R -f -i "$iso" | sort >"$tmp/entries"
printf '/%s\n' host.pub install-guest.sh rusted-controls rusted-display-observer rusted-guest-agent |sort|diff -u - "$tmp/entries"
vm=$state/state/vm-runtime
[[ $(stat -c '%a' "$vm/id_ed25519") == 600 ]]
isoinfo -R -i "$iso" -x /host.pub |cmp - "$vm/id_ed25519.pub"
ssh-keygen -qt ed25519 -N '' -f "$tmp/guest"
qemu-img create -q -f qcow2 "$tmp/test.qcow2" 8M
sha256sum "$tmp/test.qcow2" >"$tmp/before"
./setup.sh --attach-guest "$tmp/test.qcow2" "$tmp/guest.pub"
qemu-img info --output=json "$vm/guest-overlay.qcow2" | jq -e --arg disk "$tmp/test.qcow2" '.["backing-filename"]==$disk' >/dev/null
ssh-keygen -F 169.254.42.2 -f "$vm/known_hosts" >/dev/null
if ./setup.sh --attach-guest "$tmp/test.qcow2" "$tmp/guest.pub" >"$tmp/reattach.log" 2>&1; then
    echo 'Reattachment overwrote an existing overlay' >&2; exit 1
fi
sha256sum -c "$tmp/before"
echo "RUSTED AI $version installer smoke checks passed"
