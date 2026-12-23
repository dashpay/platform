#!/usr/bin/env bash
# run.sh TENDERDASH NETWORK [NODES]: runs one of Tenderdash's end-to-end networks with the engine
# in the nodes whose names fit the regular expression NODES, which is all of them by default.
#
# TENDERDASH is a v3.0.0-dev.1 checkout in which `make docker runner tests` was done in test/e2e.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
tenderdash=$1
network=$2
nodes=${3:-.*}
image=tenderdash/e2e-node

context=$(mktemp -d)
trap 'rm -rf "$context"' EXIT
cargo build --release -p platform-consensus-cli --manifest-path "$here/../Cargo.toml"
target=${CARGO_TARGET_DIR:-$here/../../../target}
cp "$here/Dockerfile" "$here/entrypoint" "$target/release/platform-consensus" "$context"
mkdir "$context/libraries"
for library in $(ldd "$context/platform-consensus" | grep -oE '/[^ ]+\.so[^ ]*'); do
  cp -L "$library" "$context/libraries"
done

# The runner knows its image by name, so Tenderdash's own gets another one.
docker image inspect "$image:tenderdash" > /dev/null 2>&1 || docker tag "$image" "$image:tenderdash"
docker build --quiet --build-arg "ENGINE_NODES=$nodes" --tag "$image" "$context"
trap 'rm -rf "$context"; docker tag "$image:tenderdash" "$image"' EXIT
cd "$tenderdash/test/e2e"
./build/runner -f "networks/$network.toml"
