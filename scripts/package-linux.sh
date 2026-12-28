#!/usr/bin/env bash
# Build and stage the same CPU application as the public Linux download.
set -euo pipefail
export LC_ALL=C
umask 022
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
[[ $(uname -sm) == 'Linux x86_64' ]] || { echo 'Build on x86-64 Linux' >&2; exit 1; }
for tool in cargo jq sha256sum tar gzip; do command -v "$tool" >/dev/null || { echo "Missing $tool" >&2; exit 1; }; done
case ${1:-} in
    '') suffix='' ;;
    --preview) suffix=-projects ;;
    *) echo 'Usage: scripts/package-linux.sh [--preview]' >&2; exit 1 ;;
esac
(( $# <= 1 )) || { echo 'Unexpected packaging arguments' >&2; exit 1; }
destination=$PWD/dist
if [[ -n $suffix ]]; then destination+=/projects-preview; fi
out=${RUSTED_PACKAGE_OUT:-$destination}
mkdir -p "$out"
tmp=$(mktemp -d "$out/.package.XXXXXXXX")
trap 'rm -rf -- "$tmp"' EXIT
# Separate CPU artifacts from desktop/CUDA binaries. Avoid developer home paths in panic strings.
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$PWD/target/linux-cpu}
export CARGO_PROFILE_RELEASE_STRIP=symbols
export RUSTFLAGS=${RUSTFLAGS:---remap-path-prefix=$HOME=/build}
features=(--no-default-features --features 'rusted-app/axum-server,rusted-app/sqlite-sqlx')
packages=(-p rusted-app -p rusted-vm)
cargo metadata --locked --format-version 1 --filter-platform x86_64-unknown-linux-gnu "${features[@]}" >"$tmp/meta"
version=$(jq -er '.packages[] | select(.name=="rusted-app") | .version' "$tmp/meta")
name=rusted-ai-$version$suffix-linux-x86_64
stage=$tmp/$name
mkdir -p "$stage"/{bin,scripts,packaging}
jobs=${CARGO_BUILD_JOBS:-2}
cargo build --release --locked "${packages[@]}" --bins "${features[@]}" -j "$jobs"
# Optional older ABI link directory when building on a newer Ubuntu host.
if [[ -n ${RUSTED_LINK_LIBDIR:-} ]]; then
    [[ -f $RUSTED_LINK_LIBDIR/libm.so ]] || { echo 'Expected a libm.so linker input' >&2; exit 1; }
    cargo rustc --locked --release -p rusted-app --bin rusted-app "${features[@]}" -j "$jobs" \
        -- -L "native=$RUSTED_LINK_LIBDIR"
fi
for exe in rusted-app rusted-guest-agent rusted-display-observer rusted-controls; do
    install -m755 "$CARGO_TARGET_DIR/release/$exe" "$stage/bin/"
done
[[ $("$stage/bin/rusted-app" --version) == "RUSTED AI $version" ]]
printf '%s\n' "$version" >"$stage/VERSION"
install -m644 LICENSE Cargo.lock PROJECTS.md setup.md CHANGELOG.md "$stage/"
install -Dm644 -t "$stage/docs" docs/V2_ACCEPTANCE.md docs/V2_MODEL_TRIALS.md
# Keep the two preview reports readable offline. Source paths in the
# checkout are useful references but aren't files in a binary distribution.
sed -Ei 's@\[([^][]+)\]\(((\.\./(crates/|Cargo\.lock)|architecture/|engineering/)[^)]*)\)@\1 (source checkout \2)@g' "$stage/docs"/V2_*.md
if [[ -n $suffix ]]; then
    install -m644 packaging/PROJECTS_PREVIEW.md.in "$stage/README.md"
else
    sed "s@](docs/@](https://github.com/Ashwath-Raj/Rusted-AI/blob/v$version/docs/@g" README.md >"$stage/README.md"
fi
install -m755 setup.sh packaging/rusted-ai "$stage/"
install -m644 packaging/{config.toml,model.sha256,speech.sha256} "$stage/packaging/"
install -m755 scripts/{setup-host-tap-and-firewall.sh,rusted-ai-egress-ctl,install-guest.sh} "$stage/scripts/"
# Collect notices for the binary's dependency graph. Only public package metadata is written.
cargo tree --locked "${packages[@]}" "${features[@]}" --edges normal --prefix none --format '{p}' |
    awk '$2 ~ /^v[0-9]/ && $1 !~ /^rusted-/ {print $1"-"substr($2,2)}' | sort -u >"$tmp/deps"
jq -r '.packages[] | [.name+"-"+.version,.license//"See upstream",.manifest_path,
    (.repository//("https://crates.io/crates/"+.name+"/"+.version)),(.authors|join(", "))] | @tsv' "$tmp/meta" |
    awk -F '\t' 'NR==FNR{deps[$1];next} $1 in deps' "$tmp/deps" - | sort >"$tmp/credits"
[[ -s $tmp/credits ]] || { echo "Missing third-party package credits" >&2; exit 1; }
shopt -s nocaseglob nullglob
{
    echo 'RUSTED AI | Third-party packages, declared terms, attribution and available notices'
    echo 'For the exact upstream sources see the included Cargo.lock.'
    echo 'Crates.io source archives are at https://crates.io/api/v1/crates/NAME/VERSION/download.'
    echo 'Mozilla Public License 2.0: https://www.mozilla.org/MPL/2.0/'
    while IFS=$'\t' read -r id terms manifest repo authors; do
        printf '\n--- %s | %s | %s | %s ---\n' "$id" "$terms" "$repo" "$authors"
        dir=${manifest%/*}
        case "$id" in mistralrs-*|candle-*) dir=${dir%/*} ;; esac
        for notice in "$dir"/{license*,notice*,copying*,copyright*}; do
            if [[ -f $notice ]]; then cat "$notice"; printf '\n'; fi
        done
    done <"$tmp/credits"
    cat packaging/NOTICE.txt
} >"$stage/THIRD-PARTY-NOTICES.txt"
(
    cd "$stage"
    find . -type f -print0 | sort -z | xargs -0 sha256sum >"$tmp/manifest"
    mv "$tmp/manifest" SHA256SUMS
    sha256sum -c --quiet SHA256SUMS
)
archive=$name.tar.gz
tar --sort=name --owner=0 --group=0 --numeric-owner --mtime="@${SOURCE_DATE_EPOCH:-0}" \
    -C "$tmp" -cf - "$name" | gzip -n >"$tmp/$archive"
mv -T "$tmp/$archive" "$out/$archive"
(cd "$out" && sha256sum "$archive" >"$archive.sha256")
if [[ -z $suffix ]]; then
    read -r digest _ <"$out/$archive.sha256"
    sed -e "s/@VERSION@/$version/g" -e "s/@SHA256@/$digest/g" packaging/install.sh.in >"$out/install.sh"
    chmod 755 "$out/install.sh"
fi
echo "Built $out/$archive"
