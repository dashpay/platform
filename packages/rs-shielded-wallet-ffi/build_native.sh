#!/usr/bin/env bash
# Build libdashshielded for a phone, with the size-first `release-small` profile.
#
# Usage:
#   ./build_native.sh android [--abi arm64|armv7|all] [--out <dir>]
#   ./build_native.sh ios     [--target device|sim|all] [--out <dir>]
#
# Android writes <out>/<abi>/libdashshielded.so, stripped and linked for 16 KB
# pages. iOS writes <out>/<rust target>/libdashshielded.a, and its C header to
# <out>/include/dash_shielded.h.
#
# Requirements:
#   Android: an NDK (ANDROID_NDK_HOME, or the newest under the SDK's ndk/),
#            cargo-ndk, and the Rust targets aarch64-linux-android and
#            armv7-linux-androideabi.
#   iOS:     Xcode, and the Rust targets aarch64-apple-ios and
#            aarch64-apple-ios-sim.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
PACKAGE="shielded-wallet-ffi"
PROFILE="release-small"
# The oldest systems the library is built for: Android 9 and iOS 15.6.
MIN_SDK=28
IOS_MIN="${IPHONEOS_DEPLOYMENT_TARGET:-15.6}"

usage() { grep '^#' "$0" | sed '1d;s/^# \{0,1\}//'; }

case "${1:-}" in
    -h|--help) usage; exit 0 ;;
esac
PLATFORM="${1:-}"
[[ $# -gt 0 ]] && shift
ABI="all"
IOS_TARGET="all"
OUT="$SCRIPT_DIR/build/$PLATFORM"

while [[ $# -gt 0 ]]; do
    case "$1" in
        --abi)    ABI="$2"; shift 2 ;;
        --target) IOS_TARGET="$2"; shift 2 ;;
        --out)    OUT="$2"; shift 2 ;;
        -h|--help) usage; exit 0 ;;
        *) echo "Unknown option: $1" >&2; exit 1 ;;
    esac
done

export COPYFILE_DISABLE=1
cd "$REPO_ROOT"
# Asked of Cargo, which may be configured to build somewhere else than target/.
TARGET_DIR="$(cargo metadata --format-version 1 --no-deps | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')"

# The manifest also lists `rlib`, for the tests and the example, and Cargo runs
# no link-time optimisation for a library with one. Naming the one crate type
# to build here is what lets the profile's LTO apply: without it the library
# is about 40% larger.
build() {
    local crate_type="$1"; shift
    cargo "$@" rustc --package "$PACKAGE" --lib --profile "$PROFILE" --crate-type "$crate_type"
}

case "$PLATFORM" in
    android)
        if ! command -v cargo-ndk >/dev/null 2>&1; then
            echo "cargo-ndk not found: cargo install cargo-ndk" >&2
            exit 1
        fi
        if [[ -z "${ANDROID_NDK_HOME:-}" ]]; then
            NDK_ROOT="${ANDROID_HOME:-$HOME/Library/Android/sdk}/ndk"
            if [[ -d "$NDK_ROOT" ]]; then
                # BSD sort has no -V; sort the dotted version numerically.
                ANDROID_NDK_HOME="$NDK_ROOT/$(find "$NDK_ROOT" -mindepth 1 -maxdepth 1 -type d -exec basename {} \; | sort -t. -k1,1n -k2,2n -k3,3n | tail -1)"
                export ANDROID_NDK_HOME
            fi
        fi
        if [[ -z "${ANDROID_NDK_HOME:-}" || ! -d "$ANDROID_NDK_HOME" ]]; then
            echo "ANDROID_NDK_HOME is not set and no NDK was found" >&2
            exit 1
        fi
        case "$ABI" in
            arm64) ABIS=(arm64-v8a) ;;
            armv7) ABIS=(armeabi-v7a) ;;
            all)   ABIS=(arm64-v8a armeabi-v7a) ;;
            *) echo "Invalid --abi '$ABI' (arm64|armv7|all)" >&2; exit 1 ;;
        esac
        # rs-x11-hash compiles C with a bare `clang`, which must be the NDK's.
        NDK_BIN="$ANDROID_NDK_HOME/toolchains/llvm/prebuilt"
        NDK_BIN="$NDK_BIN/$(ls "$NDK_BIN" | head -1)/bin"
        export PATH="$NDK_BIN:$PATH"
        # Android 15 loads only libraries linked for 16 KB pages.
        export RUSTFLAGS="${RUSTFLAGS:-} -C link-arg=-Wl,-z,max-page-size=16384"
        for abi in "${ABIS[@]}"; do
            case "$abi" in
                arm64-v8a)   triple="aarch64-linux-android" ;;
                armeabi-v7a) triple="armv7-linux-androideabi" ;;
            esac
            build cdylib ndk -t "$abi" -P "$MIN_SDK"
            mkdir -p "$OUT/$abi"
            cp "$TARGET_DIR/$triple/$PROFILE/libdashshielded.so" "$OUT/$abi/libdashshielded.so"
            echo "Built $OUT/$abi/libdashshielded.so ($(du -h "$OUT/$abi/libdashshielded.so" | cut -f1))"
        done
        ;;
    ios)
        case "$IOS_TARGET" in
            device) TRIPLES=(aarch64-apple-ios) ;;
            sim)    TRIPLES=(aarch64-apple-ios-sim) ;;
            all)    TRIPLES=(aarch64-apple-ios aarch64-apple-ios-sim) ;;
            *) echo "Invalid --target '$IOS_TARGET' (device|sim|all)" >&2; exit 1 ;;
        esac
        export IPHONEOS_DEPLOYMENT_TARGET="$IOS_MIN"
        # build.rs writes the header next to its own output, which Cargo may be
        # configured to keep somewhere else than the library.
        export CARGO_BUILD_BUILD_DIR="$TARGET_DIR"
        for triple in "${TRIPLES[@]}"; do
            cargo rustc --package "$PACKAGE" --lib --profile "$PROFILE" \
                --crate-type staticlib --target "$triple"
            mkdir -p "$OUT/$triple"
            cp "$TARGET_DIR/$triple/$PROFILE/libdashshielded.a" "$OUT/$triple/libdashshielded.a"
            mkdir -p "$OUT/include"
            cp "$TARGET_DIR/$triple/$PROFILE/include/$PACKAGE/dash_shielded.h" "$OUT/include/"
            echo "Built $OUT/$triple/libdashshielded.a ($(du -h "$OUT/$triple/libdashshielded.a" | cut -f1))"
        done
        ;;
    *)
        echo "Usage: $0 android|ios [options] (see --help)" >&2
        exit 1
        ;;
esac
