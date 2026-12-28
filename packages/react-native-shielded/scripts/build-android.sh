#!/usr/bin/env bash
# Place the native library, which git does not hold:
#   android/src/main/jniLibs/<abi>/libdashshielded.so
#
# Usage: scripts/build-android.sh [--abi arm64|armv7|all]
#
# Requirements are those of packages/rs-shielded-wallet-ffi/build_native.sh.

set -euo pipefail

PACKAGE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
REPO_ROOT="$(cd "$PACKAGE_DIR/../.." && pwd)"
CRATE_DIR="$REPO_ROOT/packages/rs-shielded-wallet-ffi"

ABI="all"
while [[ $# -gt 0 ]]; do
    case "$1" in
        --abi) ABI="$2"; shift 2 ;;
        -h|--help) grep '^#' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
        *) echo "Unknown option: $1" >&2; exit 1 ;;
    esac
done

"$CRATE_DIR/build_native.sh" android --abi "$ABI" --out "$PACKAGE_DIR/android/src/main/jniLibs"

case "$ABI" in
    arm64) BUILT=(arm64-v8a) ;;
    armv7) BUILT=(armeabi-v7a) ;;
    *)     BUILT=(arm64-v8a armeabi-v7a) ;;
esac
node "$PACKAGE_DIR/scripts/check-native.mjs" record "${BUILT[@]}"
