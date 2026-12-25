#!/usr/bin/env bash
# Installs the Maestro CLI that e2e/smoke.yaml is written for, from its
# GitHub release. The download is refused unless its SHA-256 is the one
# pinned here, copied from the release's checksums_sha256.txt.
#
#   e2e/install-maestro.sh [<dir>]     default: e2e/.maestro (git-ignored)
#
# Prints the folder that holds the `maestro` command. e2e/run-smoke.sh finds
# it there in the default folder; elsewhere, put it on PATH. Maestro needs
# Java 17 or later.
set -euo pipefail

MAESTRO_VERSION=2.13.0
MAESTRO_SHA256=ccc536679ed35e3a84b7e9e5c364f2371204c291fb331fec8c00e3e496dda5ff

E2E_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
DIR="${1:-$E2E_DIR/.maestro}"
BIN_DIR="$DIR/maestro/bin"

if [ -x "$BIN_DIR/maestro" ] && [ "$(cat "$DIR/VERSION" 2>/dev/null || true)" = "$MAESTRO_VERSION" ]; then
  echo "$BIN_DIR"
  exit 0
fi

sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | cut -d' ' -f1
  else
    shasum -a 256 "$1" | cut -d' ' -f1
  fi
}

TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT

URL="https://github.com/mobile-dev-inc/maestro/releases/download/cli-$MAESTRO_VERSION/maestro.zip"
echo "Downloading Maestro $MAESTRO_VERSION from $URL" >&2
curl -fsSL --retry 3 --retry-connrefused -o "$TMP_DIR/maestro.zip" "$URL"

ACTUAL_SHA256="$(sha256_of "$TMP_DIR/maestro.zip")"
if [ "$ACTUAL_SHA256" != "$MAESTRO_SHA256" ]; then
  echo "Refusing Maestro $MAESTRO_VERSION: its SHA-256 is $ACTUAL_SHA256, not the pinned $MAESTRO_SHA256" >&2
  exit 1
fi

rm -rf "$DIR/maestro" "$DIR/VERSION"
mkdir -p "$DIR"
unzip -q "$TMP_DIR/maestro.zip" -d "$DIR"
echo "$MAESTRO_VERSION" >"$DIR/VERSION"
echo "Installed Maestro $MAESTRO_VERSION in $DIR" >&2
echo "$BIN_DIR"
