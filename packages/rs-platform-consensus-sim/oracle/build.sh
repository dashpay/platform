#!/bin/bash
# Builds rce-oracle with a Tenderdash checkout: build.sh TENDERDASH-CHECKOUT OUTPUT
# The checkout is Tenderdash v2.0.0 with its BLS library built (`make build-bls`).
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
tenderdash=$(cd "$1" && pwd)
output=$(realpath "$2")
mkdir -p "$tenderdash/cmd/rce-oracle"
cp "$here"/*.go "$tenderdash/cmd/rce-oracle/"
bls=$tenderdash/third_party/bls-signatures
export CGO_ENABLED=1
export CGO_LDFLAGS="-L$bls/build/depends/mimalloc -L$bls/build/depends/relic/lib -L$bls/build/src -ldashbls -lrelic_s -lmimalloc-secure -lgmp"
export CGO_CXXFLAGS="-I$bls/build/depends/relic/include -I$bls/src/depends/mimalloc/include -I$bls/src/depends/relic/include -I$bls/src/include"
cd "$tenderdash"
go build -p "${JOBS:-4}" -o "$output" ./cmd/rce-oracle
