#!/usr/bin/env bash
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
cd "$here/../.."
export PYTHONDONTWRITEBYTECODE=1
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-6}"
export RUST_MIN_STACK="${RUST_MIN_STACK:-4194304}"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$HOME/.cache/gate13-v2-target}"
if [[ "$(uname)" = Darwin && -x "$HOME/.cache/acl-protoc-35.1/bin/protoc" ]]; then
    export PROTOC="${PROTOC:-$HOME/.cache/acl-protoc-35.1/bin/protoc}"
    export DYLD_FALLBACK_LIBRARY_PATH="${DYLD_FALLBACK_LIBRARY_PATH:-/opt/homebrew/Cellar/abseil/20260107.1/lib}"
fi
exec python3 -u "$here/runner.py" "$@"
