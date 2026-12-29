#!/usr/bin/env bash
set -euo pipefail

distros=(ubuntu:22.04 ubuntu:24.04 debian:12 debian:13)
logs=$(mktemp -d)
trap 'rm -rf "$logs"' EXIT
node=$(command -v node)
pids=()
for distro in "${distros[@]}"; do
  docker run --rm -v "$PWD:/source:ro" -v "$node:/usr/local/bin/node:ro" \
    "$distro" bash /source/scripts/release/test_dashmate_deb.sh >"$logs/$distro" 2>&1 &
  pids+=("$!")
done

status=0
for i in "${!distros[@]}"; do
  distro=${distros[i]}
  echo "::group::Dashmate Debian installer ($distro)"
  if ! wait "${pids[i]}"; then
    echo "::error::Dashmate Debian installer failed on $distro"
    status=1
  fi
  cat "$logs/$distro"
  echo "::endgroup::"
done
exit "$status"
