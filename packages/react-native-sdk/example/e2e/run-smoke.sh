#!/usr/bin/env bash
# Runs the example app's testnet smoke test, e2e/smoke.yaml, with Maestro on
# one Android emulator or iOS simulator that is already booted. See the
# README's "Smoke test" section.
#
#   e2e/run-smoke.sh <android|ios> [--device <id>] [--app <path>] [--output <dir>]
#
#   --device  the adb serial or the simulator's UDID. Default: the only
#             device running.
#   --app     installs this APK or .app first. Use a Release build: its
#             JavaScript is bundled, so no Metro is needed.
#   --output  where Maestro's JUnit report and debug output go, and on a
#             failure the device's log. Default: e2e/output/<platform>.
#
# Environment:
#   DASH_SMOKE_MNEMONIC  the mnemonic createWallet restores. Default: the
#                        first BIP-39 test vector, which is public. Use a
#                        disposable phrase that holds no funds: the flow only
#                        reads, but the phrase crosses the bridge as text.
#   MAESTRO_BIN          the maestro command. Default: `maestro` on PATH, then
#                        the one e2e/install-maestro.sh installs by default.
set -euo pipefail

E2E_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
FLOW="$E2E_DIR/smoke.yaml"

# BIP-39's first test vector (entropy of zeros): public, testnet use only,
# never to be funded. Anyone can spend what is sent to it.
TEST_VECTOR_MNEMONIC="abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about"

usage() {
  # The header above, from the usage line to the end of the environment list.
  sed -n '6,21p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
}

PLATFORM=""
DEVICE=""
APP=""
OUTPUT=""
while [ $# -gt 0 ]; do
  case "$1" in
    android | ios)
      PLATFORM="$1"
      shift
      ;;
    --device)
      DEVICE="${2:?--device needs a value}"
      shift 2
      ;;
    --app)
      APP="${2:?--app needs a value}"
      shift 2
      ;;
    --output)
      OUTPUT="${2:?--output needs a value}"
      shift 2
      ;;
    -h | --help)
      usage
      exit 0
      ;;
    *)
      echo "Unknown argument: $1" >&2
      usage >&2
      exit 2
      ;;
  esac
done
if [ -z "$PLATFORM" ]; then
  usage >&2
  exit 2
fi
OUTPUT="${OUTPUT:-$E2E_DIR/output/$PLATFORM}"

if [ -n "${MAESTRO_BIN:-}" ]; then
  MAESTRO="$MAESTRO_BIN"
elif command -v maestro >/dev/null 2>&1; then
  MAESTRO="$(command -v maestro)"
elif [ -x "$E2E_DIR/.maestro/maestro/bin/maestro" ]; then
  MAESTRO="$E2E_DIR/.maestro/maestro/bin/maestro"
else
  echo "No maestro command: run \`npm run e2e:install-maestro\` first, or set MAESTRO_BIN." >&2
  exit 1
fi

# No usage reports and no update check from a test run (Maestro reads the
# first as set to anything, the other two only as `true`).
#
# MAESTRO_DRIVER_STARTUP_TIMEOUT is how long, in milliseconds, Maestro waits
# for its driver on the device to start. Maestro 2.13.0 reads it on both
# platforms: the Android driver (default 15 s), which a fresh emulator can
# exceed, and the iOS XCTest driver (default 120 s). Three minutes covers
# both.
export MAESTRO_CLI_NO_ANALYTICS=1
export MAESTRO_CLI_ANALYSIS_NOTIFICATION_DISABLED=true
export MAESTRO_DISABLE_UPDATE_CHECK=true
export MAESTRO_DRIVER_STARTUP_TIMEOUT="${MAESTRO_DRIVER_STARTUP_TIMEOUT:-180000}"

adb_device() {
  if [ -n "$DEVICE" ]; then
    adb -s "$DEVICE" "$@"
  else
    adb "$@"
  fi
}

mkdir -p "$OUTPUT"

if [ -n "$APP" ]; then
  echo "Installing $APP" >&2
  if [ "$PLATFORM" = android ]; then
    adb_device install -r "$APP"
  else
    node "$E2E_DIR/ios-simulator.js" install "${DEVICE:-booted}" "$APP"
  fi
fi

if [ "$PLATFORM" = android ]; then
  adb_device logcat -c || true
fi

MAESTRO_ARGS=(test --platform "$PLATFORM")
if [ -n "$DEVICE" ]; then
  MAESTRO_ARGS+=(--device "$DEVICE")
fi
MAESTRO_ARGS+=(
  --format junit
  --output "$OUTPUT/report.xml"
  --debug-output "$OUTPUT/debug"
  --flatten-debug-output
  -e "DASH_SMOKE_MNEMONIC=${DASH_SMOKE_MNEMONIC:-$TEST_VECTOR_MNEMONIC}"
  "$FLOW"
)

STATUS=0
"$MAESTRO" "${MAESTRO_ARGS[@]}" || STATUS=$?

if [ "$STATUS" -ne 0 ]; then
  echo "The smoke test failed ($STATUS); saving the device log to $OUTPUT" >&2
  if [ "$PLATFORM" = android ]; then
    adb_device logcat -d -v threadtime >"$OUTPUT/logcat.txt" || true
  else
    node "$E2E_DIR/ios-simulator.js" logs "${DEVICE:-booted}" "$OUTPUT/simulator.log" || true
  fi
fi
exit "$STATUS"
