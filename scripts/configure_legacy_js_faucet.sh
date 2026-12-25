#!/usr/bin/env bash
# configure.sh also sources this script. Keep its variables and shell options local.
(
  set +x
  set -eo pipefail
  umask 077
  root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)
  config=${DASHMATE_HOME_DIR:-$HOME/.dashmate}/config.json
  miner=$(jq -er '
    [.configs | to_entries[] | select(.value.group == "local" and .value.core.miner.enable == true)]
    | if length == 1 then .[0].key else error("Expected exactly one miner in the local group") end
  ' < "$config")

  # configure_dotenv.sh reads this log for wallet-lib and js-dash-sdk.
  # Neither stream is safe to echo, even when the mint fails.
  log="$root/logs/mint.log"
  yarn dashmate wallet mint --verbose --config="$miner" 50 > "$log" 2>/dev/null || {
    status=$?
    echo "Faucet mint failed (exit $status). See logs/mint.log." >&2
    exit "$status"
  }
  address=$(awk '/Address:/ {print $3; exit}' "$log")
  key=$(awk '/Private key:/ {print $4; exit}' "$log")
  if [[ -z "$address" || -z "$key" ]]; then
    echo "Internal error. Missing faucet address or private key."
    exit 1
  fi

  cat > "$root/packages/bench-suite/.env" <<EOF
DAPI_SEED=127.0.0.1:2443:self-signed
FAUCET_ADDRESS=$address
FAUCET_PRIVATE_KEY=$key
DRIVE_LOG_PATH=$root/logs/drive.json
NETWORK=regtest
EOF
)
