#!/bin/sh
# SYS-011. Never fill the user's workspace. Mount only inside a new private
# namespace and run the compiled test after the bounded mount succeeds.
set -eu
cd "$(dirname "$0")/.."
scratch=$(mktemp -d)
trap 'rm -f "$scratch/build"; rmdir "$scratch"' EXIT
cargo test -p rusted-workspace --lib --locked --no-run --message-format=json >"$scratch/build"
test_binary=$(jq -r 'select(.reason=="compiler-artifact" and .target.name=="rusted_workspace" and .executable!=null) | .executable' "$scratch/build")
test -x "$test_binary"
# Expand $1 and $2 only in the isolated shell, using its positional arguments.
# shellcheck disable=SC2016
unshare --user --map-root-user --mount --propagation private -- sh -eu -c '
    mount -t tmpfs -o size=1m,nodev,noexec,nosuid tmpfs "$1"
    export RUSTED_TEST_FULL_VOLUME="$1"
    exec "$2" --ignored --test-threads=1 sys_011_real_enospc
' sh "$scratch" "$test_binary"
