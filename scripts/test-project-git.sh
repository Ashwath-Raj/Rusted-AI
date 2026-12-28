#!/bin/sh
# DEV-002/015. Git is a test oracle only. The broker never spawns Git.
set -eu
cd "$(dirname "$0")/.."
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
cargo test -p rusted-workspace --lib --locked --no-run --message-format=json >"$scratch/build"
test_binary=$(jq -r 'select(.reason=="compiler-artifact" and .target.name=="rusted_workspace" and .executable!=null) | .executable' "$scratch/build")
test -x "$test_binary"
mkdir "$scratch/home"
fixture_git() {
    env -i PATH="$PATH" HOME="$scratch/home" GIT_CONFIG_NOSYSTEM=1 GIT_TERMINAL_PROMPT=0 \
        git -C "$repo" -c user.name=Fixture -c user.email=test@example.invalid "$@"
}
for format in sha1 sha256; do
    repo=$scratch/$format
    mkdir "$repo"
    fixture_git init --quiet --initial-branch=main --object-format="$format"
    for name in notes-one notes-two notes-three outside; do
        printf 'original\n' >"$repo/$name.txt"
    done
    fixture_git add -- notes-one.txt notes-two.txt notes-three.txt outside.txt
    fixture_git commit --quiet -m 'Original files'
    fixture_git pack-refs --all --prune
    test ! -f "$repo/.git/refs/heads/main"
    printf 'unstaged\n' >"$repo/notes-one.txt"
    printf 'staged\n' >"$repo/notes-two.txt"
    printf 'private\n' >"$repo/personal.txt"
    rm -- "$repo/notes-three.txt"
    fixture_git add -- notes-two.txt
    RUSTED_TEST_GIT_ROOT=$repo
    RUSTED_TEST_GIT_HEAD=$(fixture_git rev-parse HEAD)
    export RUSTED_TEST_GIT_ROOT RUSTED_TEST_GIT_HEAD
    for version in 2 4; do
        fixture_git update-index --index-version="$version"
        fixture_git status --porcelain=v1 >"$scratch/status"
        printf ' M notes-one.txt\n D notes-three.txt\nM  notes-two.txt\n?? personal.txt\n' | diff -u - "$scratch/status"
        "$test_binary" --ignored --test-threads=1 dev_002_015_real_index_and_packed_head
        fixture_git status --porcelain=v1 | diff -u "$scratch/status" -
    done
done
# An independent reader must reconstruct the candidate and its exact line endings.
RUSTED_TEST_DIFF_DIR=$scratch/roundtrip
export RUSTED_TEST_DIFF_DIR
"$test_binary" --ignored --test-threads=1 pat_001_002_independent_git_roundtrip
repo=$RUSTED_TEST_DIFF_DIR/before
fixture_git apply --check "$RUSTED_TEST_DIFF_DIR/review.diff"
fixture_git apply "$RUSTED_TEST_DIFF_DIR/review.diff"
diff -ru "$repo" "$RUSTED_TEST_DIFF_DIR/after"
