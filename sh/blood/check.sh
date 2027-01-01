#!/usr/bin/env bash
# Test the generator, build moq-ffi, render the Blood bindings from it, and check, lint, and test blood/moq. The doc
# samples and the interop client compile against it in the same workspace (workspace.blood).
#
# --archive FILE checks a release archive instead: the package's tests and the doc samples, as a
# package that depends on it, linked against the moq-ffi archive package.sh wrote beside it.
set -euo pipefail

if [[ "${GITHUB_ACTIONS:-}" != true && "${LOCAL_SUPERVISED:-}" != 1 ]]; then
    exec bash "$(dirname "$0")/../local.sh" bash "$0" "$@"
fi

archive=""
if [[ $# -gt 0 ]]; then
    if [[ $# != 2 || "$1" != --archive ]]; then
        echo "Usage: $0 [--archive FILE]" >&2
        exit 1
    fi
    archive="$(cd "$(dirname "$2")" && pwd)/$(basename "$2")"
    [[ -f "$archive" ]] || {
        echo "Archive not found: $archive" >&2
        exit 1
    }
fi

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
cd "$root"

# The doc samples, one function each, as a file of the `samples` package.
samples() {
    mkdir -p "$1"
    bash doc/lib/samples.sh blood doc/lib/blood/*.md >"$1/samples.blood"
}

if [[ -n "$archive" ]]; then
    name="moq-blood-$(tr -d '[:space:]' <blood/moq/VERSION)"
    if [[ "$(basename "$archive")" != "$name.tar.gz" ]]; then
        echo "Expected $name.tar.gz, got $archive" >&2
        exit 1
    fi
    work="$root/target/blood/archive"
    rm -rf "${work:?}"
    mkdir -p "$work/samples"
    tar -xzf "$archive" -C "$work"
    cp blood/moq/*_tests.blood "$work/$name/"
    cp blood/samples/*.blood "$work/samples/"
    samples "$work/samples/gen"
    printf 'Workspace { members: ["%s", "samples"] }\n' "$name" >"$work/workspace.blood"

    # Blood fetches native archives by hash, and the release that will serve this one does not
    # exist yet, so put it in a cache of its own where a fetch would have. Blood
    # refuses a cache inside a checkout.
    BLOOD_PKG_CACHE=$(mktemp -d)
    export BLOOD_PKG_CACHE
    trap 'rm -rf "${BLOOD_PKG_CACHE:?}"' EXIT
    native=$(find "$(dirname "$archive")" -name "moq-blood-ffi-*-$(rustc -vV | sed -n 's/^host: //p').tar.gz")
    hash=$(python3 -Ic 'import hashlib, sys; print(hashlib.sha256(open(sys.argv[1], "rb").read()).hexdigest())' "$native")
    mkdir -p "$BLOOD_PKG_CACHE/native/$hash"
    tar -xzf "$native" -C "$BLOOD_PKG_CACHE/native/$hash"
    echo "$hash" >"$BLOOD_PKG_CACHE/native/$hash/.archive-sha256"

    cd "$work"
    blood check
    blood test --release
    exit 0
fi

python3 -I sh/blood/manifest.py check
bash sh/clang-format.sh --check blood/moq
# A host tool, as in render.sh.
env -u CARGO_TARGET_DIR cargo test --locked --quiet --package uniffi-bindgen --features blood --bin uniffi-bindgen-blood
sh/blood/stage.sh blood/moq
samples blood/samples/gen
blood check
blood lint
blood test
