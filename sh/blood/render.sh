#!/usr/bin/env bash
# Render the Blood bindings from a built moq-ffi library into a package's gen/.
#
# Usage: render.sh LIBRARY_DIR PACKAGE_DIR
set -euo pipefail

if [[ $# != 2 ]]; then
    echo "Usage: $0 LIBRARY_DIR PACKAGE_DIR" >&2
    exit 1
fi
library=$(cd "$1" && pwd)
package=$(cd "$2" && pwd)
cd "$(dirname "${BASH_SOURCE[0]}")/../.."

case "$(uname -s)" in
    Darwin) metadata="$library/libmoq_ffi.dylib" ;;
    MINGW* | MSYS*) metadata="$library/moq_ffi.dll" ;;
    *) metadata="$library/libmoq_ffi.so" ;;
esac
[[ -f "$metadata" ]] || {
    echo "Missing moq-ffi library: $metadata" >&2
    exit 1
}

# The generator is a host tool, so it builds outside the target directory of what it reads.
env -u CARGO_TARGET_DIR cargo run --locked --quiet --package uniffi-bindgen --features blood \
    --bin uniffi-bindgen-blood -- "$metadata" "$package/gen"
