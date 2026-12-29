#!/bin/bash
set -euo pipefail

SCRIPT_DIR="$( cd "$( dirname "${BASH_SOURCE[0]}" )" && pwd )"
cd "$SCRIPT_DIR" || exit 1

# Provision an unlocked keychain for CI.
#
# The `WalletStorage` tests write to the user default keychain via `SecItemAdd`.
# On a headless self-hosted runner (agent connected over SSH, no Aqua GUI
# session) that call can fail with `errAuthorizationInternal` (-60008)
# because the Security authorization subsystem has no session to service
# the request, which surfaces as `keychainError(-60008)` and fails the
# suite intermittently (it only passes when the runner happens to have a
# live GUI session).
# Reusing a fixed CI keychain can also preserve stale permissions between
# jobs and surface as `errSecWrPerm` (-61).
#
# Create a dedicated, explicitly-unlocked keychain and make it the user
# default for the duration of the run so `SecItemAdd` targets a keychain
# that needs no interactive authorization. Add it to the user search list
# so later reads and deletes find the same items. Gated to CI so it never
# touches a developer's keychain configuration; the previous default and
# search list are restored on exit.
if [ -n "${CI:-}${GITHUB_ACTIONS:-}" ]; then
  # A headless service account need not have a login/default keychain yet.
  # Only accept that specific absence; other inspection errors must fail
  # before we change any keychain preferences.
  if PREV_DEFAULT_KEYCHAIN_OUTPUT="$(LC_ALL=C security default-keychain -d user 2>&1)"; then
    PREV_DEFAULT_KEYCHAIN="$(printf '%s\n' "$PREV_DEFAULT_KEYCHAIN_OUTPUT" | sed -E 's/^[[:space:]]*"?//;s/"?[[:space:]]*$//')"
  elif [ "$PREV_DEFAULT_KEYCHAIN_OUTPUT" = 'security: SecKeychainCopyDomainDefault user: A default keychain could not be found.' ]; then
    PREV_DEFAULT_KEYCHAIN=""
  else
    printf '%s\n' "$PREV_DEFAULT_KEYCHAIN_OUTPUT" >&2
    exit 1
  fi
  PREV_USER_KEYCHAINS_OUTPUT="$(security list-keychains -d user)"
  PREV_USER_KEYCHAINS=()
  while IFS= read -r keychain_path; do
    keychain_path="$(printf '%s\n' "$keychain_path" | sed -E 's/^[[:space:]]*"?//;s/"?[[:space:]]*$//')"
    if [ -n "$keychain_path" ]; then
      PREV_USER_KEYCHAINS+=("$keychain_path")
    fi
  done <<< "$PREV_USER_KEYCHAINS_OUTPUT"

  CI_KEYCHAIN_DIR="$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/dash-ci-keychain.XXXXXX")"
  CI_KEYCHAIN="$CI_KEYCHAIN_DIR/tests.keychain-db"
  CI_KEYCHAIN_MAY_EXIST=0
  CI_DEFAULT_MAY_HAVE_CHANGED=0
  CI_SEARCH_LIST_MAY_HAVE_CHANGED=0

  cleanup_ci_keychain() {
    original_status=$?
    cleanup_status=0
    trap - EXIT

    if [ "${CI_DEFAULT_MAY_HAVE_CHANGED:-0}" -eq 1 ]; then
      # With no keychain argument, -s clears the default instead of trying
      # to open an empty path. Restore the original absence when applicable.
      if ! security default-keychain -d user -s ${PREV_DEFAULT_KEYCHAIN:+"$PREV_DEFAULT_KEYCHAIN"}; then
        cleanup_status=1
      fi
    fi
    if [ "${CI_SEARCH_LIST_MAY_HAVE_CHANGED:-0}" -eq 1 ]; then
      # Guard the empty array for nounset on macOS's Bash 3.2. No arguments
      # after -s restores an empty search list, which is valid on a new user.
      if ! security list-keychains -d user -s ${PREV_USER_KEYCHAINS[@]+"${PREV_USER_KEYCHAINS[@]}"}; then
        cleanup_status=1
      fi
    fi
    if [ "${CI_KEYCHAIN_MAY_EXIST:-0}" -eq 1 ]; then
      if ! security delete-keychain "$CI_KEYCHAIN"; then
        cleanup_status=1
      fi
    fi
    if [ -d "${CI_KEYCHAIN_DIR:-}" ]; then
      if ! rmdir "$CI_KEYCHAIN_DIR"; then
        cleanup_status=1
      fi
    fi

    if [ "$original_status" -ne 0 ]; then
      exit "$original_status"
    fi
    if [ "$cleanup_status" -ne 0 ]; then
      exit "$cleanup_status"
    fi
  }

  trap cleanup_ci_keychain EXIT
  CI_KEYCHAIN_DIR="$(cd "$CI_KEYCHAIN_DIR" && pwd -P)"
  CI_KEYCHAIN="$CI_KEYCHAIN_DIR/tests.keychain-db"
  chmod 700 "$CI_KEYCHAIN_DIR"

  CI_KEYCHAIN_PASSWORD="$(openssl rand -hex 32)"
  CI_KEYCHAIN_MAY_EXIST=1
  # Creation itself can register the first keychain as the user default and
  # append it to the search list. Restore both even if unlock/setup fails.
  CI_DEFAULT_MAY_HAVE_CHANGED=1
  CI_SEARCH_LIST_MAY_HAVE_CHANGED=1
  security create-keychain -p "$CI_KEYCHAIN_PASSWORD" "$CI_KEYCHAIN"
  security unlock-keychain -p "$CI_KEYCHAIN_PASSWORD" "$CI_KEYCHAIN"
  security set-keychain-settings -u -t 7200 "$CI_KEYCHAIN"
  security list-keychains -d user -s "$CI_KEYCHAIN" ${PREV_USER_KEYCHAINS[@]+"${PREV_USER_KEYCHAINS[@]}"}
  security default-keychain -d user -s "$CI_KEYCHAIN"

  SELECTED_DEFAULT_KEYCHAIN="$(security default-keychain -d user | sed -E 's/^[[:space:]]*"?//;s/"?[[:space:]]*$//')"
  if [ "$SELECTED_DEFAULT_KEYCHAIN" != "$CI_KEYCHAIN" ]; then
    echo "Failed to select the CI test keychain as the user default" >&2
    exit 1
  fi

  KEYCHAIN_SMOKE_ACCOUNT="${GITHUB_ACTOR:-dash-ci}"
  KEYCHAIN_SMOKE_SERVICE="dash-ci-keychain-${GITHUB_RUN_ID:-$$}-${GITHUB_RUN_ATTEMPT:-0}"
  KEYCHAIN_SMOKE_VALUE="writable"
  security add-generic-password \
    -a "$KEYCHAIN_SMOKE_ACCOUNT" \
    -s "$KEYCHAIN_SMOKE_SERVICE" \
    -w "$KEYCHAIN_SMOKE_VALUE" \
    "$CI_KEYCHAIN"
  STORED_SMOKE_VALUE="$(security find-generic-password \
    -a "$KEYCHAIN_SMOKE_ACCOUNT" \
    -s "$KEYCHAIN_SMOKE_SERVICE" \
    -w \
    "$CI_KEYCHAIN")"
  if [ "$STORED_SMOKE_VALUE" != "$KEYCHAIN_SMOKE_VALUE" ]; then
    echo "CI test keychain read-back did not match the stored value" >&2
    exit 1
  fi
  security delete-generic-password \
    -a "$KEYCHAIN_SMOKE_ACCOUNT" \
    -s "$KEYCHAIN_SMOKE_SERVICE" \
    "$CI_KEYCHAIN"
  unset CI_KEYCHAIN_PASSWORD STORED_SMOKE_VALUE KEYCHAIN_SMOKE_VALUE
fi

# Resolve a concrete device: a name-only destination implicitly uses the
# latest OS, which may not contain the named device. SIM_NAME matches exactly;
# SIM_UDID pins a specific available iOS device (both must match if supplied).
# Otherwise select an available iPhone on the newest installed iOS runtime,
# breaking ties by name, then UDID. That device itself is left alone: the tests
# below run on a new simulator of its type and runtime.
SIM_SELECTION="$(xcrun simctl list devices available --json \
  | python3 "$SCRIPT_DIR/scripts/select_simulator.py" \
      --name="${SIM_NAME:-}" --udid="${SIM_UDID:-}")"
read -r SIM_UDID SIM_DEVICE_TYPE SIM_RUNTIME <<< "$SIM_SELECTION"
echo "Simulator tests use a new simulator like $SIM_UDID ($SIM_DEVICE_TYPE, $SIM_RUNTIME)"

framework_start=$SECONDS
if [ -n "${CI:-}${GITHUB_ACTIONS:-}" ]; then
  # The scheme builds the app for testing. Enforce the same warning policy
  # there so Xcode compiles the app and its Swift packages just once.
  SKIP_EXAMPLE_APP_BUILD=1 bash build_ios.sh --target tests --profile dev
else
  bash build_ios.sh --target tests --profile dev
fi
framework_seconds=$((SECONDS - framework_start))

if [ -z "${CI:-}${GITHUB_ACTIONS:-}" ]; then
  swift test
fi

# Run the app's tests on one simulator of their own, and only once it has booted.
# Left to itself, xcodebuild boots up to four clones side by side and launches the
# app on each. On the CI runner some of those launches failed ("No such process"),
# and the app that did start had no window scene, which some tests need. An app
# launched while SpringBoard still starts can be left in the background like that
# for as long as it runs.
(
  # Named after the runner, so a job also removes what a canceled one left there.
  TEST_SIM_NAME="SwiftExampleAppTests ${RUNNER_NAME:-$$}"
  xcrun simctl delete "$TEST_SIM_NAME" >/dev/null 2>&1 || true
  TEST_SIM_UDID="$(xcrun simctl create "$TEST_SIM_NAME" "$SIM_DEVICE_TYPE" "$SIM_RUNTIME")"
  trap 'xcrun simctl delete "$TEST_SIM_UDID" || true' EXIT
  xcode_args=(
    -project SwiftExampleApp/SwiftExampleApp.xcodeproj
    -scheme SwiftExampleApp
    -skip-testing:SwiftExampleAppUITests
    -parallel-testing-enabled NO
    -destination "platform=iOS Simulator,id=$TEST_SIM_UDID"
  )
  if [ -n "${CI:-}${GITHUB_ACTIONS:-}" ]; then
    # Only boot overlaps SwiftPM. Leave Xcode the whole runner for its build.
    phase_start=$SECONDS
    swift test &
    swift_pid=$!
    boot_status=0
    xcrun simctl bootstatus "$TEST_SIM_UDID" -b || boot_status=$?
    boot_seconds=$((SECONDS - phase_start))
    wait "$swift_pid"
    if [ "$boot_status" -ne 0 ]; then
      exit "$boot_status"
    fi
    phase_seconds=$((SECONDS - phase_start))
    xcode_args+=(
      -sdk iphonesimulator EXCLUDED_ARCHS=x86_64
      OTHER_SWIFT_FLAGS=-warnings-as-errors
      SWIFT_TREAT_WARNINGS_AS_ERRORS=YES SWIFT_SUPPRESS_WARNINGS=NO
    )
  else
    xcrun simctl bootstatus "$TEST_SIM_UDID" -b
  fi

  xcode_start=$SECONDS
  xcodebuild test "${xcode_args[@]}"

  if [ -n "${CI:-}${GITHUB_ACTIONS:-}" ]; then
    echo "Framework took ${framework_seconds}s, SwiftPM and simulator boot ${phase_seconds}s together (boot ${boot_seconds}s), Xcode tests $((SECONDS - xcode_start))s."
  fi
)
