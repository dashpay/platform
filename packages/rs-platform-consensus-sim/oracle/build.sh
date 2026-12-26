#!/bin/bash
# Builds rce-oracle with a Tenderdash checkout: build.sh TENDERDASH-CHECKOUT OUTPUT
# The checkout is Tenderdash v3.0.0-dev.1 with its BLS library built (`make build-bls`). The step driver
# needs the checkout patched: `step.patch` replaces the clock, timers and goroutines of the
# consensus package, and leaves its decisions alone.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
tenderdash=$(cd "$1" && pwd)
output=$(realpath "$2")
mkdir -p "$tenderdash/cmd/rce-oracle"
cp "$here"/*.go "$tenderdash/cmd/rce-oracle/"
cp "$here"/consensus/*.go "$tenderdash/internal/consensus/"
bls=$tenderdash/third_party/bls-signatures
export CGO_ENABLED=1
export CGO_LDFLAGS="-L$bls/build/depends/mimalloc -L$bls/build/depends/relic/lib -L$bls/build/src -ldashbls -lrelic_s -lmimalloc-secure -lgmp"
export CGO_CXXFLAGS="-I$bls/build/depends/relic/include -I$bls/src/depends/mimalloc/include -I$bls/src/depends/relic/include -I$bls/src/include"
cd "$tenderdash"
git apply --reverse --check "$here/step.patch" 2>/dev/null || git apply "$here/step.patch"
go build -p "${JOBS:-4}" -o "$output" ./cmd/rce-oracle
