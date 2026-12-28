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
if [[ $archive == *-projects-linux-x86_64.tar.gz ]]; then
    [[ -s Cargo.lock ]]
    grep -q './rusted-ai --preview' README.md
    ! grep -q 'releases/download/' README.md || { echo 'Preview links to an older release' >&2; exit 1; }
fi
app=$HOME/.local/bin/rusted-ai
[[ -s PROJECTS.md && -s packaging/speech.sha256 ]]
[[ -s docs/V2_ACCEPTANCE.md && -s docs/V2_MODEL_TRIALS.md ]]
# A successful launch on the build host cannot establish the Ubuntu 24.04
# baseline. Check every shipped executable, including the guest-side tools.
for exe in bin/*; do
    newest=$(LC_ALL=C readelf --wide --version-info "$exe" |
        grep -Eo 'GLIBC_[0-9]+(\.[0-9]+)+' | sort -Vu | tail -1)
    if [[ $(printf '%s\n' "$newest" GLIBC_2.39 | sort -V | tail -1) != GLIBC_2.39 ]]; then
        echo "$exe requires $newest. Rebuild for the supported glibc 2.39 baseline." >&2
        exit 1
    fi
done
conf=$HOME/.config/rusted-ai/config.toml
state=$HOME/.local/state/rusted-ai
preview=$HOME/.local/state/rusted-ai-projects
RUSTED_AI_CONFIG="$tmp/missing.toml" ./rusted-ai --preview --check-config
grep -qx 'port = 18484' "$preview/config.toml"
[[ $(stat -c '%a' "$preview/config.toml") == 600 && $(stat -c '%a' "$preview") == 700 ]]
[[ ! -e $app && ! -e $state && ! -e $conf ]]
if ./rusted-ai --preview --check-model >"$tmp/no-model.log" 2>&1; then
    echo 'Empty preview returned a ready model' >&2
    exit 1
fi
grep -q 'local model check failed' "$tmp/no-model.log"
[[ ! -e $preview/state && ! -e $state && ! -e $conf ]]
printf '\n# custom preview setting\n' >>"$preview/config.toml"
./rusted-ai --preview --check-config
grep -qx '# custom preview setting' "$preview/config.toml"
status=0
./setup.sh --preview --check >"$tmp/preview-check.log" 2>&1 || status=$?
[[ $status == 2 ]]
grep -Fq "$preview/models/gemma4-e2b" "$tmp/preview-check.log"
if ! cmp -s /usr/local/sbin/rusted-ai-egress-ctl scripts/rusted-ai-egress-ctl; then
    grep -q 'Host firewall helper differs' "$tmp/preview-check.log"
fi
[[ ! -e $app && ! -e $state && ! -e $conf ]]
if ./rusted-ai --preview --config "$conf" >"$tmp/config-conflict.log" 2>&1; then
    echo 'Preview accepted an alternate installation profile' >&2; exit 1
fi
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
"$app" --help | grep -q 'check-model'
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

# Read only the known hidden fields in this disposable fixture. The session
# and CSRF token must be obtained again after a process restart.
project_field() {
    sed -nE 's/.*name="'"$1"'" value="([^"]+)".*/\1/p' "$tmp/project"
}
wait_for_project() {
    for _ in {1..60}; do
        curl --noproxy '*' -b "$tmp/cookies" -fsS "$project" >"$tmp/project"
        if grep -qF "$1" "$tmp/project"; then return 0; fi
        sleep 0.1
    done
    echo "Missing project state after restart ($1)" >&2
    return 1
}
approve_project_step() {
    local revision approval status
    revision=$(project_field revision)
    approval=$(project_field approval_id)
    [[ -n $revision && -n $approval ]]
    printf %s "$(project_field csrf_token)" >"$tmp/form-token"
    status=$(curl --noproxy '*' -b "$tmp/cookies" -fsS -o /dev/null -w '%{http_code}' \
        -H "Origin: $url" --data-urlencode "csrf_token@$tmp/form-token" \
        --data-urlencode "revision=$revision" --data-urlencode "approval_id=$approval" \
        --data-urlencode 'action=approve' "$project")
    [[ $status == 303 ]]
}

for run in 1 2 preview; do
    command_line=("$app")
    if [[ $run == preview ]]; then
        # Reuse the released socket, but never the installed database.
        sed -i "s/^port = 18484$/port = $port/" "$preview/config.toml"
        command_line=(./rusted-ai --preview)
    fi
    "${command_line[@]}" >"$tmp/runtime.log" 2>&1 &
    pid=$!
    for _ in {1..90}; do
        if ! kill -0 "$pid" 2>/dev/null; then cat "$tmp/runtime.log"; exit 1; fi
        if curl --noproxy '*' -fs "$url/health" >"$tmp/health"; then break; fi
        sleep 0.25
    done
    jq -e '.payload | .vm_ready==false and .active_tasks==0 and .pending_approvals==0' "$tmp/health" >/dev/null
    curl --noproxy '*' -c "$tmp/cookies" -fsS "$url/" >"$tmp/ui"
    grep -qi 'RUSTED AI' "$tmp/ui"
    grep -q 'href="/projects"' "$tmp/ui"
    # A direct visit must obtain a same-site session before seeing any project.
    curl --noproxy '*' -c "$tmp/cookies" -fsS "$url/projects" >"$tmp/gate"
    grep -q 'Open local projects' "$tmp/gate"
    ! grep -Eq 'Package project|csrf_token' "$tmp/gate" || { echo 'Private project data on initial visit' >&2; exit 1; }
    curl --noproxy '*' -b "$tmp/cookies" -fsS "$url/projects?tab=new" >"$tmp/projects"
    grep -q 'New project' "$tmp/projects"
    if [[ $run == 1 ]]; then
        # Check the real session, form and storage path, with no model or VM.
        token=$(sed -nE 's/.*name="csrf_token" value="([^"]+)".*/\1/p' "$tmp/projects")
        [[ -n $token ]]
        printf %s "$token" >"$tmp/form-token"
        created=$(curl --noproxy '*' -b "$tmp/cookies" -fsS -o /dev/null -w '%{http_code} %{redirect_url}' \
            -H "Origin: $url" --data-urlencode "csrf_token@$tmp/form-token" \
            --data-urlencode 'name=Package project' --data-urlencode 'mode=local' \
            --data-urlencode 'objective=Verify the local example' \
            --data-urlencode 'criteria=file README.md' "$url/projects")
        [[ $created == "303 $url/projects/"*"?tab=overview" ]]
        project=${created#303 }
        project=${project%%\?*}
        wait_for_project "Package project"
        revision=$(project_field revision)
        base=$(project_field base)
        [[ -n $revision && -n $base ]]
        printf 'Example project\n' >"$tmp/README.md"
        status=$(curl --noproxy '*' -b "$tmp/cookies" -fsS -o /dev/null -w '%{http_code}' \
            -H "Origin: $url" -F "csrf_token=<$tmp/form-token" -F "revision=$revision" \
            -F "base=$base" -F action=import -F "file=@$tmp/README.md" "$project/upload")
        [[ $status == 303 ]]
        wait_for_project "Apply changes"
        approval_before=$(project_field approval_id)
        [[ -n $approval_before ]]
    elif [[ $run == 2 ]]; then
        wait_for_project "Apply changes"
        [[ $(project_field approval_id) == "$approval_before" ]]
        [[ $(project_field csrf_token) != "$token" ]]
        approve_project_step
        wait_for_project "Run checks"
        [[ $(project_field approval_id) != "$approval_before" ]]
        approve_project_step
        wait_for_project "Review delivery"
        grep -q 'All acceptance conditions matched' "$tmp/project"
    fi
    curl --noproxy '*' -b "$tmp/cookies" -fsS "$url/projects" >"$tmp/list"
    if [[ $run == preview ]]; then
        if grep -q 'Package project' "$tmp/list"; then
            echo 'Preview opened the installed database' >&2; exit 1
        fi
        [[ -s $preview/data/rusted-ai.sqlite3 && ! $preview/data/rusted-ai.sqlite3 -ef $state/data/rusted-ai.sqlite3 ]]
    else
        grep -q 'Package project' "$tmp/list"
    fi
    [[ -s $state/data/rusted-ai.sqlite3 && $(stat -c '%a' "$state/data/rusted-ai.sqlite3") == 600 ]]
    if [[ $run == 1 ]]; then
        # SYS-002. Interrupt only the process launched above while it awaits
        # review, with no graceful cleanup of the SQLite database.
        kill -KILL "$pid"
        code=0
        wait "$pid" 2>/dev/null || code=$?
        [[ $code == 137 ]]
    else
        kill -TERM "$pid"
        wait "$pid"
    fi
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

# A portable preview must be provisionable even beside a same-version
# release. Its ISO, private identity and overlay belong only to that preview.
preview_vm=$preview/state/vm-runtime
sha256sum "$app" "$conf" "$vm"/{id_ed25519,known_hosts,guest-overlay.qcow2} \
    "$state/guest-kit.iso" "$preview/config.toml" >"$tmp/installed-before"
isolated="$tmp/isolated"
mkdir -p "$isolated/rusted-ai-projects"
ln -sT "$state/state" "$isolated/rusted-ai-projects/state"
if XDG_STATE_HOME="$isolated" ./setup.sh --preview --guest-kit >"$tmp/linked.log" 2>&1; then
    echo 'Preview setup followed a link to the release state' >&2; exit 1
fi
grep -q 'symlinked preview directory' "$tmp/linked.log"
./setup.sh --preview --guest-kit
[[ $(stat -c '%a' "$preview_vm/id_ed25519") == 600 ]]
if cmp -s "$vm/id_ed25519.pub" "$preview_vm/id_ed25519.pub"; then
    echo 'Preview setup reused the installed guest key' >&2; exit 1
fi
isoinfo -R -i "$preview/guest-kit.iso" -x /host.pub |cmp - "$preview_vm/id_ed25519.pub"
isoinfo -R -i "$preview/guest-kit.iso" -x /rusted-guest-agent |cmp - bin/rusted-guest-agent
qemu-img create -q -f qcow2 "$tmp/preview.qcow2" 8M
sha256sum "$tmp/preview.qcow2" >"$tmp/preview-before"
./setup.sh --preview --attach-guest "$tmp/preview.qcow2" "$tmp/guest.pub"
qemu-img info --output=json "$preview_vm/guest-overlay.qcow2" |
    jq -e --arg disk "$tmp/preview.qcow2" '.["backing-filename"]==$disk' >/dev/null
ssh-keygen -F 169.254.42.2 -f "$preview_vm/known_hosts" >/dev/null
if ./setup.sh --preview --attach-guest "$tmp/test.qcow2" "$tmp/guest.pub" >"$tmp/second.log" 2>&1; then
    echo 'Preview setup replaced an attached guest' >&2; exit 1
fi
sha256sum --check --quiet "$tmp/preview-before" "$tmp/installed-before"
# A provisioned VM may be unavailable. A local-only launch must not open
# its overlay, touch its credentials, or attempt to start the guest.
exec {overlay_fd}<"$preview_vm/guest-overlay.qcow2"
flock -n "$overlay_fd"
sha256sum "$preview_vm/guest-overlay.qcow2" "$preview_vm/id_ed25519" \
    "$preview_vm/known_hosts" "$preview/config.toml" >"$tmp/attached-before"
./rusted-ai --preview --no-guest >"$tmp/no-guest.log" 2>&1 &
pid=$!
for _ in {1..90}; do
    if ! kill -0 "$pid" 2>/dev/null; then cat "$tmp/no-guest.log"; exit 1; fi
    if curl --noproxy '*' -fs "$url/health" >"$tmp/no-guest-health"; then break; fi
    sleep 0.25
done
jq -e '.payload.vm_ready == false' "$tmp/no-guest-health" >/dev/null
kill -TERM "$pid"
wait "$pid"
pid=
exec {overlay_fd}<&-
sha256sum --check --quiet "$tmp/attached-before"
echo "RUSTED AI $version installer smoke checks passed"
