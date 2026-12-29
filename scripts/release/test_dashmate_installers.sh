#!/usr/bin/env bash
set -euo pipefail

distros=(ubuntu:22.04 ubuntu:24.04 debian:12 debian:13)
logs=$(mktemp -d)
declare -A running=()

show_log() {
  echo "::group::Dashmate Debian installer ($1)"
  cat "$logs/$1"
  echo "::endgroup::"
}

trap '
  for distro in "${running[@]}"; do
    if [[ -f "$logs/$distro" ]]; then
      show_log "$distro"
    fi
  done
  rm -rf "$logs"
' EXIT

node=$(command -v node)
for distro in "${distros[@]}"; do
  docker run --rm -v "$PWD:/source:ro" -v "$node:/usr/local/bin/node:ro" \
    "$distro" bash /source/scripts/release/test_dashmate_deb.sh >"$logs/$distro" 2>&1 &
  running[$!]=$distro
done

status=0
while (( ${#running[@]} )); do
  result=0
  wait -n -p pid || result=$?
  distro=${running[$pid]}
  show_log "$distro"
  unset 'running[$pid]'
  if (( result != 0 )); then
    echo "::error::Dashmate Debian installer failed on $distro"
    status=1
  fi
done
exit "$status"
