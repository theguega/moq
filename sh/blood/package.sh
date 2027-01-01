#!/usr/bin/env bash
# Write the release: moq-blood-VERSION.tar.gz, which holds the package's sources, the bindings
# rendered from the published moq-ffi that cpp/moq/FFI_VERSION pins, and a manifest that fetches
# that moq-ffi for each target; and the moq-blood-ffi-*.tar.gz it fetches. Nothing is built here,
# so any host can write every target's.
#
# Usage: package.sh [--output DIR]
set -euo pipefail

output=dist
if [[ $# -gt 0 ]]; then
    if [[ $# != 2 || "$1" != --output ]]; then
        echo "Usage: $0 [--output DIR]" >&2
        exit 1
    fi
    output=$2
fi
mkdir -p "$output"
output=$(cd "$output" && pwd)

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
cd "$root"
python3 -I sh/blood/manifest.py check

name="moq-blood-$(tr -d '[:space:]' <blood/moq/VERSION)"
work="$root/target/blood/package"
rm -rf "${work:?}"
mkdir -p "$work/$name"

host=$(rustc -vV | sed -n 's/^host: //p')
for target in x86_64-unknown-linux-gnu aarch64-unknown-linux-gnu aarch64-apple-darwin x86_64-pc-windows-msvc; do
    python3 sh/cpp/ffi.py fetch --target "$target" --output "$work/ffi/$target"
done
for file in blood/moq/*.blood; do
    case "$file" in
        *_tests.blood | */package.blood) ;;
        *) cp "$file" "$work/$name/" ;;
    esac
done
cp blood/moq/shim.c blood/moq/README.md blood/moq/VERSION LICENSE-APACHE LICENSE-MIT \
    LICENSE-OPUS LICENSE-IJG LICENSE-OPENH264 "$work/$name/"
sh/blood/render.sh "$work/ffi/$host/lib" "$work/$name"
python3 -I sh/blood/manifest.py release "$work/ffi" "$output" >"$work/$name/package.blood"

tar -czf "$output/$name.tar.gz" -C "$work" "$name"
echo "$output/$name.tar.gz"
