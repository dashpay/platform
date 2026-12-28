#!/usr/bin/env bash
# Place the native library, which git does not hold, with its C header:
#   ios/vendor/DashShieldedFFI.xcframework
#
# Usage: scripts/build-ios.sh [--target device|sim|all]
#
# A build for one target makes an xcframework with only that one, for local
# work. Requirements are those of packages/rs-shielded-wallet-ffi/build_native.sh.

set -euo pipefail

PACKAGE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
REPO_ROOT="$(cd "$PACKAGE_DIR/../.." && pwd)"
CRATE_DIR="$REPO_ROOT/packages/rs-shielded-wallet-ffi"
VENDOR_DIR="$PACKAGE_DIR/ios/vendor"

TARGET="all"
while [[ $# -gt 0 ]]; do
    case "$1" in
        --target) TARGET="$2"; shift 2 ;;
        -h|--help) grep '^#' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
        *) echo "Unknown option: $1" >&2; exit 1 ;;
    esac
done

WORK_DIR="$(mktemp -d)"
trap 'rm -rf "$WORK_DIR"' EXIT

"$CRATE_DIR/build_native.sh" ios --target "$TARGET" --out "$WORK_DIR/lib"

# Clang finds a module map on a header search path only under this name.
mkdir -p "$WORK_DIR/headers"
cp "$WORK_DIR/lib/include/dash_shielded.h" "$WORK_DIR/headers/"
cat > "$WORK_DIR/headers/module.modulemap" <<'MODULEMAP'
module DashShieldedFFI {
    header "dash_shielded.h"
    export *
}
MODULEMAP

LIBRARIES=()
for library in "$WORK_DIR"/lib/*/libdashshielded.a; do
    LIBRARIES+=(-library "$library" -headers "$WORK_DIR/headers")
done

rm -rf "$VENDOR_DIR"
mkdir -p "$VENDOR_DIR"
xcodebuild -create-xcframework "${LIBRARIES[@]}" -output "$VENDOR_DIR/DashShieldedFFI.xcframework"

case "$TARGET" in
    device) BUILT=(ios-arm64) ;;
    sim)    BUILT=(ios-arm64-simulator) ;;
    *)      BUILT=(ios-arm64 ios-arm64-simulator) ;;
esac
node "$PACKAGE_DIR/scripts/check-native.mjs" record "${BUILT[@]}"
