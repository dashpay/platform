#!/usr/bin/env bash

set -eo pipefail

# The seed is the group's dedicated node; a one-node group has only one to pick
jq -er '.configs | to_entries | map(select(.value.group == "local"))
  | if any(.[]; .key == "local_seed") then "local_seed"
    elif length == 1 then .[0].key
    else map(select(.value.core.miner.enable) | .key)
      | if length == 1 then .[0] else error("Expected exactly one miner in the local group") end
    end' \
  < "${DASHMATE_HOME_DIR:-$HOME/.dashmate}/config.json"
