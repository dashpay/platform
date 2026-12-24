#!/usr/bin/env bash

set -eo pipefail

jq -er '[.configs | to_entries[] | select(.value.group == "local" and .value.core.miner.enable) | .key]
  | if length == 1 then .[0] else error("Expected exactly one miner in the local group") end' \
  < "${DASHMATE_HOME_DIR:-$HOME/.dashmate}/config.json"
