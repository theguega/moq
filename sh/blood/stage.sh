#!/usr/bin/env bash
# Build moq-ffi, and give a copy of blood/moq what its package.blood needs from it: the rendered
# bindings in gen/, and the static library in lib/.
#
# Usage: stage.sh PACKAGE_DIR
set -euo pipefail

if [[ $# != 1 ]]; then
    echo "Usage: $0 PACKAGE_DIR" >&2
    exit 1
fi
package=$(cd "$1" && pwd)
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
cd "$root"

export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$root/target/ffi}"
cargo build-ffi
sh/blood/render.sh "$CARGO_TARGET_DIR/debug" "$package"
static=libmoq_ffi.a
if [[ "$(uname -s)" == MINGW* || "$(uname -s)" == MSYS* ]]; then static=moq_ffi.lib; fi
# Blood refuses a symbolic link, and a hard link spares a copy.
mkdir -p "$package/lib"
ln -f "$CARGO_TARGET_DIR/debug/$static" "$package/lib/" 2>/dev/null ||
    cp -f "$CARGO_TARGET_DIR/debug/$static" "$package/lib/"
