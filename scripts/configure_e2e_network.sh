#!/usr/bin/env bash
(
  set +x
  set -euo pipefail
  umask 077

  fail() {
    echo "$1" >&2
    exit 1
  }

  [[ -z ${GITHUB_ACTIONS+x} ]] || fail "Remote E2E credentials are disabled in GitHub Actions"
  [[ $# -ge 1 && $# -le 2 ]] || fail "Usage: configure_e2e_network.sh <devnet-name|testnet> [configs dir]"
  root=$(dirname "$(dirname "$(realpath "${BASH_SOURCE[0]}")")")
  configs=${2:-"$root/../dash-network-configs"}
  network=$1
  config="$configs/$network.yml"
  inventory="$configs/$network.inventory"
  if [[ $network == testnet ]]; then
    kind=testnet
    scheme=https
  elif [[ $network =~ ^devnet-[a-zA-Z0-9][a-zA-Z0-9-]*$ ]]; then
    kind=devnet
    scheme=http
  else
    fail "Expected devnet-<name> or testnet"
  fi
  name=${network#devnet-}
  [[ -f $config && -f $inventory ]] || fail "Missing network config or inventory"
  command -v yq >/dev/null || fail "Install Mike Farah's yq v4"

  # Match the inventory field by name since Ansible variables can be reordered.
  addresses=$(awk -v scheme="$scheme" '
    $1 ~ /^hp-masternode/ {
      host = ""
      for (i = 2; i <= NF; i++) {
        if ($i ~ /^ansible_host=/) host = substr($i, 14)
      }
      if (host !~ /^[a-zA-Z0-9.-]+$/) exit 1
      printf "%s%s://%s:1443", (count++ ? "," : ""), scheme, host
    }
    END { if (!count) exit 1 }
  ' "$inventory") || fail "Missing or invalid hp-masternode host"

  # Resolve symlinks before creating any file. Never put keys in a checkout
  # where a CI job might cache the environment with the local chain.
  home=${XDG_CONFIG_HOME:-"$HOME/.config"}
  [[ $home == /* ]] || fail "Expected an absolute config directory"
  mkdir -p "$home"
  home=$(realpath "$home")
  dir="$home/platform-e2e"
  [[ $dir != "$root" && $dir != "$root/"* && ! -L $dir ]] || fail "Unsafe config directory"
  mkdir -p "$dir"
  file="$dir/$network.env"
  [[ ! -L $file && ! -d $file ]] || fail "Unsafe config file"
  tmp=$(mktemp "$file.XXXXXX")
  trap 'rm -f "$tmp"' EXIT
  {
    echo "DASH_E2E_NETWORK=$kind"
    if [[ $kind == devnet ]]; then
      echo "DASH_E2E_DEVNET_NAME=$name"
    fi
    echo "DASH_E2E_DAPI_ADDRESSES=$addresses"
    echo "DASH_E2E_INSIGHT_URL=http://insight.$name.networks.dash.org:3001/insight-api"
    # Never put the key in process arguments or replay YAML diagnostics.
    yq -er '.faucet_privkey, .faucet_address' < "$config" 2>/dev/null | awk '
      $0 == "null" || $0 !~ /^[a-zA-Z0-9]+$/ { exit 1 }
      NR == 1 { print "DASH_E2E_FAUCET_PRIVATE_KEY=" $0 }
      NR == 2 { print "DASH_E2E_FAUCET_ADDRESS=" $0 }
      END { if (NR != 2) exit 1 }
    ' || fail "Missing or invalid faucet settings"
  } > "$tmp"
  chmod 600 "$tmp"
  mv -f "$tmp" "$file"
  echo "$file"
)
