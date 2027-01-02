# syntax = docker/dockerfile:1.21

# Docker image for rs-drive-abci
#
# This image is divided multiple parts:
# - deps-base - includes all base dependencies and some libraries
# - deps-sccache - deps image with sccache included
# - deps-compilation - deps image with all compilation dependencies - it's either deps-base or deps-sccache
# - deps-rocksdb - build static rocksdb library
# - deps - all deps, including wasm-bindgen-cli; built on top of either deps-base or deps-sccache
# - build-planner - image used to prepare build plan for rs-drive-abci
# - build-* - actual build process of given image
# - drive-abci, dashmate-helper, platform-test-suite, rs-dapi, platform-consensus-drive (exploratory) - final images
#
# The following build arguments can be provided using --build-arg:
# - CARGO_BUILD_PROFILE - set to `release` to build final binary, without debugging information
# - CARGO_PROFILE_DEV_DEBUG - debug information level of `dev` builds; empty keeps the default of the profile
# - NODE_ENV - node.js environment name to use to build the library
# - ALPINE_VERSION - use different version of Alpine base image; requires also rust:apline...
#   image to be available
# - USERNAME, USER_UID, USER_GID - specification of user used to run the binary
# - SDK_TEST_DATA - set to `true` to create SDK test data on chain genesis
#   (base fixtures: addresses, group token queries, token direct prices).
#   For local devnet workflows use `yarn dashmate config set
#   platform.drive.abci.docker.build.buildArgs.SDK_TEST_DATA true` (the
#   `yarn setup` script does this automatically for the `local` config) —
#   do NOT pass it as a shell env. The value flows through dashmate ->
#   docker-compose `build.args:` -> this ARG.
# - SHIELDED_TEST_DATA - set to `true` to ALSO seed the shielded pool at
#   genesis and bake a snapshot file into the runtime image (the
#   1M-note stress-test path). Implies SDK_TEST_DATA. Off by default —
#   most devnet setups only need the base SDK fixtures, not the shielded
#   pool, and seeding shielded notes is expensive at image-build time.
#
# # sccache cache backends
#
# To enable sccache support and make the following variables available:
#    1. For S3 buckets:
#       - SCCACHE_BUCKET - S3 bucket name
#       - AWS_PROFILE
#       - SCCACHE_REGION
#       - SCCACHE_S3_KEY_PREFIX
#       - SCCACHE_ENDPOINT
#       - also, AWS credentials file ($HOME/.aws/credentials) should be provided as a secret file with id=AWS
#    2. For Github Actions:
#       - SCCACHE_GHA_ENABLED, ACTIONS_CACHE_URL
#       - also, Github Actions token should be provided as a secret file with id=GHA
#    3. For memcached:
#       - SCCACHE_MEMCACHED - set to memcache server URI (eg. tcp://172.17.0.1:11211) to enable sccache memcached backend

#
# BUILD PROCESS
#
# 1. All these --mount... are to cache reusable info between runs.
# See https://doc.rust-lang.org/cargo/guide/cargo-home.html#caching-the-cargo-home-in-ci
# 2. Github Actions have shared networking configured, so we need to set a random SCCACHE_SERVER_PORT port to avoid
# conflicts in case of parallel compilation.
# 3. Configuration variables are shared between runs using /root/env file.

ARG ALPINE_VERSION=3.23

# deps-${RUSTC_WRAPPER:-base}
# If one of SCCACHE_GHA_ENABLED, SCCACHE_BUCKET, SCCACHE_MEMCACHED is set, then deps-sccache is used, otherwise deps-base
ARG SCCACHE_GHA_ENABLED
ARG SCCACHE_BUCKET
ARG SCCACHE_MEMCACHED

# Determine if we have sccache enabled; if yes, use deps-sccache, otherwise use deps-base as a dependency image
ARG DEPS_IMAGE=${SCCACHE_GHA_ENABLED}${SCCACHE_BUCKET}${SCCACHE_MEMCACHED}
ARG DEPS_IMAGE=${DEPS_IMAGE:+sccache}
ARG DEPS_IMAGE=deps-${DEPS_IMAGE:-base}

#
# DEPS: INSTALL AND CACHE DEPENDENCIES
#
FROM node:22-alpine${ALPINE_VERSION} AS deps-base

#
# Install some dependencies
#
RUN apk add --no-cache \
    alpine-sdk \
    bash \
    binutils \
    ca-certificates \
    clang-static clang-dev \
    cmake \
    curl \
    git \
    libc-dev \
    linux-headers \
    llvm-static llvm-dev  \
    openssl-dev \
    snappy-static snappy-dev \
    perl \
    python3 \
    unzip \
    wget \
    xz \
    zeromq-dev

# Configure snappy, dependency of librocksdb-sys
RUN <<EOS
echo "export SNAPPY_STATIC=/usr/lib/libsnappy.a" >> /root/env
echo "export SNAPPY_LIB_DIR=/usr/lib" >> /root/env
echo "export SNAPPY_INCLUDE_DIR=/usr/include" >> /root/env
EOS

# Configure Node.js

RUN npm config set --global audit false

# Install latest Rust toolbox

ARG TARGETARCH

WORKDIR /platform


COPY rust-toolchain.toml .
RUN TOOLCHAIN_VERSION="$(grep channel rust-toolchain.toml | awk '{print $3}' | tr -d '"')" && \
    curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- \
    --profile minimal \
    -y \
    --default-toolchain "${TOOLCHAIN_VERSION}" \
    --target wasm32-unknown-unknown

ONBUILD ENV HOME=/root
ONBUILD ENV CARGO_HOME=$HOME/.cargo

ONBUILD ARG CARGO_BUILD_PROFILE=dev

# Configure Rust toolchain and C / C++ compiler
RUN <<EOS
# It doesn't sharing PATH between stages, so we need "source $HOME/.cargo/env" everywhere
echo 'source $HOME/.cargo/env' >> /root/env

# Enable gcc / g++ optimizations
if [[ "$TARGETARCH" == "amd64" ]] ; then
    if [[ "${CARGO_BUILD_PROFILE}" == "release" ]] ; then
        echo "export CFLAGS=-march=x86-64-v3" >> /root/env
        echo "export CXXFLAGS=-march=x86-64-v3" >> /root/env
        echo "export PORTABLE=x86-64-v3" >> /root/env
    else
        echo "export CFLAGS=-march=x86-64" >> /root/env
        echo "export CXXFLAGS=-march=x86-64" >> /root/env
        echo "export PORTABLE=x86-64" >> /root/env
    fi
else
    echo "export PORTABLE=1" >> /root/env
fi
EOS

# Install protoc - protobuf compiler (pin to 32.0)
# The one shipped with Alpine does not work
ARG PROTOC_VERSION=32.0
RUN if [[ "$TARGETARCH" == "arm64" ]] ; then export PROTOC_ARCH=aarch_64; else export PROTOC_ARCH=x86_64; fi; \
    curl -Ls https://github.com/protocolbuffers/protobuf/releases/download/v${PROTOC_VERSION}/protoc-${PROTOC_VERSION}-linux-${PROTOC_ARCH}.zip \
    -o /tmp/protoc.zip && \
    unzip -qd /opt/protoc /tmp/protoc.zip && \
    rm /tmp/protoc.zip && \
    ln -s /opt/protoc/bin/protoc /usr/bin/

# Switch to clang
# Note that CC / CXX can be updated later on (eg. when configuring sccache)
RUN rm /usr/bin/cc && \
    ln -s /usr/bin/clang /usr/bin/cc
# rs-x11-hash archives its wasm32 build with `llvm-ar`, which Alpine keeps off PATH
RUN ln -s "$(ls -d /usr/lib/llvm*/bin | sort -V | tail -n 1)/llvm-ar" /usr/local/bin/llvm-ar && \
    llvm-ar --version
RUN <<EOS
echo "export CXX='clang++'" >> /root/env
echo "export CC='clang'" >> /root/env
EOS

ARG NODE_ENV=production
ENV NODE_ENV=${NODE_ENV}

#
# DEPS-SCCACHE stage
#
# This stage is used to install sccache and configure it.
# Later on, one should source /root/env before building to use sccache.
#
# Note that, due to security concerns, each stage needs to declare variables containing authentication secrets, like
# ACTIONS_RUNTIME_TOKEN, AWS_SECRET_ACCESS_KEY. This is to prevent leaking secrets to the final image. The secrets are
# loaded using docker buildx `--secret` flag and need to be explicitly mounted with `--mount=type=secret,id=SECRET_ID`.
#
# Available secrets:
#   - AWS: AWS credentials for sccache S3 backend
#   - GITHUB_TOKEN: GitHub token to increase API rate limit from 60 to 5000 req/hour (optional, for local builds)

FROM deps-base AS deps-sccache

# SCCACHE_VERSION must be the same as in github actions, to avoid cache incompatibility
ARG SCCHACHE_VERSION=0.8.2

# Install sccache for caching
RUN if [[ "$TARGETARCH" == "arm64" ]] ; then export SCC_ARCH=aarch64; else export SCC_ARCH=x86_64; fi; \
    curl -Ls \
    https://github.com/mozilla/sccache/releases/download/v$SCCHACHE_VERSION/sccache-v$SCCHACHE_VERSION-${SCC_ARCH}-unknown-linux-musl.tar.gz | \
    tar -C /tmp -xz && \
    mv /tmp/sccache-*/sccache /usr/bin/

#
# Configure sccache
#

# Set args below to use Github Actions cache; see https://github.com/mozilla/sccache/blob/main/docs/GHA.md
ARG SCCACHE_GHA_ENABLED
ARG ACTIONS_CACHE_URL

# Alternative solution is to use memcache
ARG SCCACHE_MEMCACHED

# S3 storage
ARG SCCACHE_BUCKET
ARG AWS_PROFILE
ARG SCCACHE_REGION
ARG SCCACHE_S3_KEY_PREFIX
ARG SCCACHE_ENDPOINT

# Generate sccache configuration variables and save them to /root/env
#
# We only enable one cache at a time. Setting env variables belonging to multiple cache backends may fail the build.
RUN --mount=type=secret,id=AWS <<EOS
    set -ex -o pipefail

    ### Github Actions ###
    if [ -n "${SCCACHE_GHA_ENABLED}" ]; then
        echo "export SCCACHE_GHA_ENABLED=${SCCACHE_GHA_ENABLED}" >> /root/env
        echo "export ACTIONS_CACHE_URL=${ACTIONS_CACHE_URL}" >> /root/env
        # ACTIONS_RUNTIME_TOKEN is a secret so we quote it here, and it will be loaded when `source /root/env` is run
        echo 'export ACTIONS_RUNTIME_TOKEN="$(cat /run/secrets/GHA)"' >> /root/env

    ### AWS S3 ###
    elif [ -n "${SCCACHE_BUCKET}" ]; then
        echo "export SCCACHE_BUCKET='${SCCACHE_BUCKET}'" >> /root/env
        echo "export SCCACHE_REGION='${SCCACHE_REGION}'" >> /root/env
        [ -n "${AWS_PROFILE}" ] && echo "export AWS_PROFILE='${AWS_PROFILE}'" >> /root/env
        echo "export SCCACHE_ENDPOINT='${SCCACHE_ENDPOINT}'" >> /root/env
        echo "export SCCACHE_S3_KEY_PREFIX='${SCCACHE_S3_KEY_PREFIX}'" >> /root/env

        # Configure AWS credentials
        mkdir --mode=0700 -p "$HOME/.aws"
        ln -s /run/secrets/AWS "$HOME/.aws/credentials"
        echo "export AWS_SHARED_CREDENTIALS_FILE=$HOME/.aws/credentials" >> /root/env

        # Check if AWS credentials file is mounted correctly, eg. --mount=type=secret,id=AWS
        echo '[ -e "${AWS_SHARED_CREDENTIALS_FILE}" ] || {
            echo "$(id -u): Cannot read ${AWS_SHARED_CREDENTIALS_FILE}; did you use RUN --mount=type=secret,id=AWS ?";
            exit 1;
        }' >> /root/env

    ### memcached ###
    elif [ -n "${SCCACHE_MEMCACHED}" ]; then
        # memcached
        echo "export SCCACHE_MEMCACHED='${SCCACHE_MEMCACHED}'" >> /root/env
    else
        echo "Error: cannot determine sccache cache backend" >&2
        exit 1
    fi

    echo "export SCCACHE_SERVER_PORT=$((RANDOM+1025))" >> /root/env

    # Disable Rust incremental builds, not supported by sccache
    echo 'export CARGO_INCREMENTAL=0' >> /root/env
    # Keep the server for the whole build step, however long the pauses between compilations
    echo 'export SCCACHE_IDLE_TIMEOUT=0' >> /root/env

    # Start the server once per build step, before the compilers run in parallel. Each compiler that finds no
    # server starts its own, and any one of them fails the build when the cache answers with an error or too late.
    # The default limit is 10 seconds, and a server that misses it exits. `--zero-stats` connects to a running
    # server or starts one. When the cache stays unavailable, the compilers set in deps-base are used directly.
    echo 'server_startup_timeout_ms = 20000' > /root/sccache.toml
    echo 'export SCCACHE_CONF=/root/sccache.toml' >> /root/env
    cat >> /root/env <<'EOF'
if sccache --zero-stats || { sleep 5; sccache --zero-stats; } || { sleep 5; sccache --zero-stats; }; then
    export CXX='sccache clang++'
    export CC='sccache clang'
    export RUSTC_WRAPPER=sccache
else
    echo "WARNING: sccache server did not start, building without the compiler cache" >&2
fi
EOF

    # for debugging, we display what we generated
    cat /root/env
EOS

# Image containing compilation dependencies; used to overcome lack of interpolation in COPY --from
FROM ${DEPS_IMAGE} AS deps-compilation
# Stage intentionally left empty

#
# BUILD ROCKSDB STATIC LIBRARY
#

FROM deps-compilation AS deps-rocksdb

RUN mkdir -p /tmp/rocksdb
WORKDIR /tmp/rocksdb


# RUN --mount=type=secret,id=AWS <<EOS
# echo Testing sccache configuration

# source /root/env
# sccache --start-server

# # Build some test project to check if sccache is working
# mkdir /tmp/sccache-test
# cd /tmp/sccache-test
# echo 'int main() { return 0; }' > a.c
# sccache clang -o a.o -c a.c
# cd -

# sccache -s
# EOS

# Select whether we want dev or release
# This variable will be also visibe in next stages
ONBUILD ARG CARGO_BUILD_PROFILE=dev

RUN --mount=type=secret,id=AWS <<EOS
set -ex -o pipefail
git clone https://github.com/facebook/rocksdb.git -b v11.8.1 --depth 1 .
source /root/env

make -j$(nproc) static_lib

mkdir -p /opt/rocksdb/usr/local/lib
cp librocksdb.a /opt/rocksdb/usr/local/lib/
cp -r include /opt/rocksdb/usr/local/
cd /
rm -rf /tmp/rocksdb
if [[ -x /usr/bin/sccache ]]; then sccache --show-stats; fi
EOS

# Configure RocksDB env variables
RUN <<EOS
echo "export ROCKSDB_STATIC=/opt/rocksdb/usr/local/lib/librocksdb.a" >> /root/env
echo "export ROCKSDB_LIB_DIR=/opt/rocksdb/usr/local/lib" >> /root/env
echo "export ROCKSDB_INCLUDE_DIR=/opt/rocksdb/usr/local/include" >> /root/env
EOS


#
# DEPS: FULL DEPENDENCIES LIST
#
FROM deps-rocksdb AS deps


WORKDIR /platform

# Download and install cargo-binstall
ENV BINSTALL_VERSION=1.10.11
RUN --mount=type=secret,id=AWS \
    set -ex; \
    source /root/env; \
    if [ "$TARGETARCH" = "amd64" ]; then \
    CARGO_BINSTALL_ARCH="x86_64-unknown-linux-musl"; \
    elif [ "$TARGETARCH" = "arm64" ]; then \
    CARGO_BINSTALL_ARCH="aarch64-unknown-linux-musl"; \
    else \
    echo "Unsupported architecture: $TARGETARCH"; exit 1; \
    fi; \
    # Construct download URL
    DOWNLOAD_URL="https://github.com/cargo-bins/cargo-binstall/releases/download/v${BINSTALL_VERSION}/cargo-binstall-${CARGO_BINSTALL_ARCH}.tgz"; \
    # Download and extract the cargo-binstall binary
    curl -A "Mozilla/5.0 (X11; Linux x86_64; rv:60.0) Gecko/20100101 Firefox/81.0" -L --proto '=https' --tlsv1.2 -sSf "$DOWNLOAD_URL" | tar -xvzf -;  \
    # The archive already holds this cargo-binstall version, so install it directly. Letting it
    # reinstall itself queries the GitHub API and, when that is rate limited, falls back to a
    # source build that no longer compiles with the current Rust toolchain
    mv ./cargo-binstall "${CARGO_HOME:-$HOME/.cargo}/bin/cargo-binstall"; \
    cargo binstall -V

RUN --mount=type=secret,id=AWS \
    source /root/env; \
    cargo binstall wasm-bindgen-cli@0.2.108 cargo-chef@0.1.72 wasm-pack \
    --locked \
    --no-discover-github-token \
    --disable-telemetry \
    --no-track \
    --no-confirm

ARG CARGO_PROFILE_DEV_DEBUG
RUN if [ -n "${CARGO_PROFILE_DEV_DEBUG}" ]; then \
    echo "export CARGO_PROFILE_DEV_DEBUG=${CARGO_PROFILE_DEV_DEBUG}" >> /root/env; \
    fi

#
# Rust build planner to speed up builds
#
FROM deps AS build-planner

WORKDIR /platform

COPY --parents \
    Cargo.lock \
    Cargo.toml \
    rust-toolchain.toml \
    .cargo \
    packages/dapi-grpc \
    packages/rs-dash-platform-macros \
    packages/rs-dpp \
    packages/rs-dpp-json-convertible-derive \
    packages/rs-drive \
    packages/rs-platform-value \
    packages/rs-platform-encryption \
    packages/rs-platform-serialization \
    packages/rs-platform-serialization-derive \
    packages/rs-platform-version \
    packages/rs-platform-versioning \
    packages/rs-platform-value-convertible \
    packages/rs-platform-consensus \
    packages/rs-platform-consensus-cli \
    packages/rs-platform-consensus-drive \
    packages/rs-platform-consensus-move \
    packages/rs-platform-consensus-node \
    packages/rs-platform-consensus-p2p \
    packages/rs-platform-consensus-safety \
    packages/rs-platform-consensus-rpc \
    packages/rs-platform-consensus-sim \
    packages/rs-platform-wallet-ffi \
    packages/rs-drive-abci \
    packages/rs-dapi \
    packages/rs-dash-async \
    packages/rs-orchard-prover \
    packages/rs-dash-event-bus \
    packages/dashpay-contract \
    packages/withdrawals-contract \
    packages/masternode-reward-shares-contract \
    packages/dpns-contract \
    packages/wallet-utils-contract \
    packages/token-history-contract \
    packages/document-history-contract \
    packages/keyword-search-contract \
    packages/app-connect-contract \
    packages/moderation-charters-contract \
    packages/decision-proposals-contract \
    packages/token-market-contract \
    packages/key-exchange-contract \
    packages/data-contracts \
    packages/strategy-tests \
    packages/simple-signer \
    packages/rs-json-schema-compatibility-validator \
    # TODO: We don't need those. Maybe dynamically remove them from workspace or move outside of monorepo?
    packages/rs-drive-proof-verifier \
    packages/rs-context-provider \
    packages/rs-core-proof \
    packages/rs-sdk-trusted-context-provider \
    packages/rs-platform-wallet \
    packages/rs-platform-wallet-storage \
    packages/wasm-dpp \
    packages/wasm-dpp2 \
    packages/wasm-drive-verify \
    packages/rs-dapi-client \
    packages/dash-platform-queries \
    packages/rs-sdk \
    packages/rs-sdk-ffi \
    packages/rs-sdk-cxx \
    packages/rs-unified-sdk-ffi \
    packages/rs-unified-sdk-jni \
    packages/rs-shielded-wallet-ffi \
    packages/check-features \
    packages/rs-dpp-default-features-tests \
    packages/rs-sdk-address-scan-tests \
    packages/rs-test-suite \
    packages/rs-platform-wallet-admission-tests \
    packages/dash-platform-balance-checker \
    packages/wasm-sdk \
    packages/rs-scripts \
    /platform/

RUN --mount=type=secret,id=AWS \
    source /root/env && \
    cargo chef prepare $RELEASE --recipe-path recipe.json

#
# STAGE: BUILD RS-DRIVE-ABCI
#
# This will prebuild majority of dependencies
FROM deps AS build-drive-abci

# SDK_TEST_DATA / SHIELDED_TEST_DATA are forwarded by dashmate from each
# `local_N` config's `platform.drive.abci.docker.build.buildArgs.*` fields
# (set by `scripts/setup_local_network.sh` after `dashmate setup local`, as
# part of `yarn setup`). Do NOT set them via shell env — single source of
# truth is the dashmate config.
#
# SHIELDED_TEST_DATA=true ⇒ implies SDK_TEST_DATA=true (the shielded seeder
# runs inside `create_sdk_test_data`); installs the SDK-test-data cargo
# profile (sets `--cfg create_sdk_test_data` for the outer SDK-fixture gate)
# AND passes `--features=shielded_test_data` to cargo. The drive-abci
# `shielded_test_data` feature compiles in the shielded seeder + bake/apply
# code and forwards through `drive/shielded_test_data` →
# `grovedb/unsafe-dump-load` to unlock the underlying grovedb primitives.
ARG SDK_TEST_DATA
ARG SHIELDED_TEST_DATA
ARG ADDITIONAL_FEATURES=""

SHELL ["/bin/bash", "-o", "pipefail", "-e", "-c"]

WORKDIR /platform

COPY --from=build-planner --parents /platform/recipe.json /platform/.cargo /

# Build dependencies - this is the caching Docker layer!
RUN --mount=type=cache,sharing=shared,id=cargo_registry_index,target=${CARGO_HOME}/registry/index \
    --mount=type=cache,sharing=shared,id=cargo_registry_cache,target=${CARGO_HOME}/registry/cache \
    --mount=type=cache,sharing=locked,id=cargo_git,target=${CARGO_HOME}/git/db \
    --mount=type=secret,id=AWS \
    --mount=type=secret,id=GITHUB_TOKEN \
    trap 'rm -f "${HOME}/.gitconfig"' EXIT; \
    if [ -s /run/secrets/GITHUB_TOKEN ]; then \
    git config --global url."https://x-access-token:$(cat /run/secrets/GITHUB_TOKEN)@github.com/".insteadOf "https://github.com/"; \
    fi && \
    source /root/env && \
    export FEATURES_FLAG=""; \
    ADDITIONAL_FEATURES_TRIMMED="$(echo "${ADDITIONAL_FEATURES}" | tr -d '[:space:]')"; \
    if  [[ "${CARGO_BUILD_PROFILE}" == "release" ]] ; then \
    mv .cargo/config-release.toml .cargo/config.toml; \
    fi && \
    FEATURES_LIST=""; \
    if [[ -n "${ADDITIONAL_FEATURES_TRIMMED}" ]]; then \
    FEATURES_LIST="${ADDITIONAL_FEATURES_TRIMMED}"; \
    fi && \
    if [ "${SHIELDED_TEST_DATA}" == "true" ] || [ "${SDK_TEST_DATA}" == "true" ]; then \
    mv .cargo/config-test-sdk-data.toml .cargo/config.toml; \
    fi && \
    if [ "${SHIELDED_TEST_DATA}" == "true" ]; then \
    FEATURES_LIST="${FEATURES_LIST:+${FEATURES_LIST},}shielded_test_data"; \
    fi && \
    if [[ -n "${FEATURES_LIST}" ]]; then \
    export FEATURES_FLAG="--features=${FEATURES_LIST}"; \
    fi && \
    cargo chef cook \
    --recipe-path recipe.json \
    --profile "$CARGO_BUILD_PROFILE" \
    --package drive-abci \
    ${FEATURES_FLAG} \
    --locked && \
    if [[ -x /usr/bin/sccache ]]; then sccache --show-stats; fi

COPY --parents \
    Cargo.lock \
    Cargo.toml \
    rust-toolchain.toml \
    .cargo \
    packages/dapi-grpc \
    packages/rs-dash-platform-macros \
    packages/rs-dapi \
    packages/rs-dash-async \
    packages/rs-orchard-prover \
    packages/rs-dash-event-bus \
    packages/rs-dpp \
    packages/rs-dpp-json-convertible-derive \
    packages/rs-drive \
    packages/rs-platform-value \
    packages/rs-platform-encryption \
    packages/rs-platform-serialization \
    packages/rs-platform-serialization-derive \
    packages/rs-platform-version \
    packages/rs-platform-versioning \
    packages/rs-platform-value-convertible \
    packages/rs-platform-consensus \
    packages/rs-platform-consensus-cli \
    packages/rs-platform-consensus-drive \
    packages/rs-platform-consensus-move \
    packages/rs-platform-consensus-node \
    packages/rs-platform-consensus-p2p \
    packages/rs-platform-consensus-safety \
    packages/rs-platform-consensus-rpc \
    packages/rs-platform-consensus-sim \
    packages/rs-platform-wallet-ffi \
    packages/rs-drive-abci \
    packages/dashpay-contract \
    packages/wallet-utils-contract \
    packages/token-history-contract \
    packages/document-history-contract \
    packages/keyword-search-contract \
    packages/app-connect-contract \
    packages/moderation-charters-contract \
    packages/decision-proposals-contract \
    packages/token-market-contract \
    packages/key-exchange-contract \
    packages/withdrawals-contract \
    packages/masternode-reward-shares-contract \
    packages/dpns-contract \
    packages/data-contracts \
    packages/strategy-tests \
    # These packages are part of workspace and must be here otherwise it builds from scratch
    # See todo below
    packages/simple-signer \
    packages/rs-json-schema-compatibility-validator \
    # TODO: We don't need those. Maybe dynamically remove them from workspace or move outside of monorepo?
    packages/rs-drive-proof-verifier \
    packages/rs-context-provider \
    packages/rs-core-proof \
    packages/rs-sdk-trusted-context-provider \
    packages/rs-platform-wallet \
    packages/rs-platform-wallet-storage \
    packages/wasm-dpp \
    packages/wasm-dpp2 \
    packages/wasm-drive-verify \
    packages/rs-dapi-client \
    packages/dash-platform-queries \
    packages/rs-sdk \
    packages/rs-sdk-ffi \
    packages/rs-sdk-cxx \
    packages/rs-unified-sdk-ffi \
    packages/rs-unified-sdk-jni \
    packages/rs-shielded-wallet-ffi \
    packages/check-features \
    packages/rs-dpp-default-features-tests \
    packages/rs-sdk-address-scan-tests \
    packages/rs-test-suite \
    packages/rs-platform-wallet-admission-tests \
    packages/dash-platform-balance-checker \
    packages/wasm-sdk \
    packages/rs-scripts \
    /platform/

RUN mkdir /artifacts

# Build Drive ABCI
RUN --mount=type=cache,sharing=shared,id=cargo_registry_index,target=${CARGO_HOME}/registry/index \
    --mount=type=cache,sharing=shared,id=cargo_registry_cache,target=${CARGO_HOME}/registry/cache \
    --mount=type=cache,sharing=locked,id=cargo_git,target=${CARGO_HOME}/git/db \
    --mount=type=secret,id=AWS \
    set -ex; \
    source /root/env && \
    export FEATURES_FLAG=""; \
    ADDITIONAL_FEATURES_TRIMMED="$(echo "${ADDITIONAL_FEATURES}" | tr -d '[:space:]')"; \
    if  [[ "${CARGO_BUILD_PROFILE}" == "release" ]] ; then \
    mv .cargo/config-release.toml .cargo/config.toml; \
    export OUT_DIRECTORY=release; \
    else \
    export OUT_DIRECTORY=debug; \
    fi && \
    FEATURES_LIST=""; \
    if [[ -n "${ADDITIONAL_FEATURES_TRIMMED}" ]]; then \
    FEATURES_LIST="${ADDITIONAL_FEATURES_TRIMMED}"; \
    fi && \
    if [ "${SHIELDED_TEST_DATA}" == "true" ] || [ "${SDK_TEST_DATA}" == "true" ]; then \
    mv .cargo/config-test-sdk-data.toml .cargo/config.toml; \
    fi && \
    if [ "${SHIELDED_TEST_DATA}" == "true" ]; then \
    FEATURES_LIST="${FEATURES_LIST:+${FEATURES_LIST},}shielded_test_data"; \
    fi && \
    if [[ -n "${FEATURES_LIST}" ]]; then \
    export FEATURES_FLAG="--features=${FEATURES_LIST}"; \
    fi && \
    # Workaround: as we cache dapi-grpc, its build.rs is not rerun, so we need to touch it
    echo "// $(date) " >> /platform/packages/dapi-grpc/build.rs && \
    cargo build \
    --profile "${CARGO_BUILD_PROFILE}" \
    --package drive-abci \
    ${FEATURES_FLAG} \
    --locked && \
    cp target/${OUT_DIRECTORY}/drive-abci /artifacts/ && \
    if [[ -x /usr/bin/sccache ]]; then sccache --show-stats; fi && \
    # Remove /platform to reduce layer size
    rm -rf /platform


#
# STAGE: BAKE SHIELDED-POOL SNAPSHOT
#
# Self-contained bake step: runs `drive-abci snapshot-bake` against a fresh
# in-container tempdir to produce /artifacts/shielded-pool.snap. The runtime
# image COPYs that file in and sets `DRIVE_SHIELDED_SNAPSHOT` so the
# InitChain hook applies it instead of running the runtime seeder.
#
# Skipped (file replaced with a sentinel) when SHIELDED_TEST_DATA != "true",
# so SDK-only builds (and production) don't carry the shielded fixture.
# The drive-abci binary itself only contains the `snapshot-bake` subcommand
# when built with `--cfg create_shielded_test_data` (selected by the
# SHIELDED_TEST_DATA build arg in the build stage), so invoking it on an
# SDK-only binary would fail with "unknown subcommand" anyway.
#
FROM build-drive-abci AS bake-shielded-snapshot

ARG SHIELDED_TEST_DATA

# libgcc + libstdc++ for the dynamically-linked drive-abci binary (build
# stage's alpine image normally has them; explicit `apk add` is a no-op if
# already present).
RUN apk add --no-cache libgcc libstdc++

RUN set -ex; \
    mkdir -p /artifacts; \
    if [ "${SHIELDED_TEST_DATA}" = "true" ]; then \
        /artifacts/drive-abci snapshot-bake --out /artifacts/shielded-pool.snap ; \
        ls -la /artifacts/shielded-pool.snap ; \
    else \
        echo "SHIELDED_TEST_DATA != true; skipping shielded-pool snapshot bake" ; \
        : > /artifacts/.no-shielded-snapshot ; \
    fi


#
# STAGE: BUILD JAVASCRIPT INTERMEDIATE IMAGE
#
FROM deps AS build-js

WORKDIR /platform

COPY --from=build-planner /platform/recipe.json recipe.json

# Build dependencies - this is the caching Docker layer!
# Note we unset CFLAGS and CXXFLAGS as they have `-march` included, which breaks wasm32 build
RUN --mount=type=cache,sharing=shared,id=cargo_registry_index,target=${CARGO_HOME}/registry/index \
    --mount=type=cache,sharing=shared,id=cargo_registry_cache,target=${CARGO_HOME}/registry/cache \
    --mount=type=cache,sharing=locked,id=cargo_git,target=${CARGO_HOME}/git/db \
    --mount=type=secret,id=AWS \
    --mount=type=secret,id=GITHUB_TOKEN \
    trap 'rm -f "${HOME}/.gitconfig"' EXIT; \
    if [ -s /run/secrets/GITHUB_TOKEN ]; then \
    git config --global url."https://x-access-token:$(cat /run/secrets/GITHUB_TOKEN)@github.com/".insteadOf "https://github.com/"; \
    fi && \
    source /root/env && \
    unset CFLAGS CXXFLAGS && \
    cargo chef cook \
    --recipe-path recipe.json \
    --profile "$CARGO_BUILD_PROFILE" \
    --package wasm-dpp \
    --target wasm32-unknown-unknown \
    --locked && \
    if [[ -x /usr/bin/sccache ]]; then sccache --show-stats; fi


# Rust deps
COPY --parents \
    Cargo.lock \
    Cargo.toml \
    rust-toolchain.toml \
    .cargo \
    packages/scripts \
    packages/rs-dapi \
    packages/rs-dash-async \
    packages/rs-orchard-prover \
    packages/rs-dash-event-bus \
    packages/rs-dpp \
    packages/rs-dpp-json-convertible-derive \
    packages/rs-platform-value \
    packages/rs-platform-encryption \
    packages/rs-platform-serialization \
    packages/rs-platform-serialization-derive \
    packages/rs-platform-version \
    packages/rs-platform-versioning \
    packages/rs-platform-value-convertible \
    packages/rs-platform-consensus \
    packages/rs-platform-consensus-cli \
    packages/rs-platform-consensus-drive \
    packages/rs-platform-consensus-move \
    packages/rs-platform-consensus-node \
    packages/rs-platform-consensus-p2p \
    packages/rs-platform-consensus-safety \
    packages/rs-platform-consensus-rpc \
    packages/rs-platform-consensus-sim \
    packages/rs-platform-wallet-ffi \
    packages/rs-unified-sdk-ffi \
    packages/rs-unified-sdk-jni \
    packages/rs-shielded-wallet-ffi \
    packages/rs-json-schema-compatibility-validator \
    # rs-sdk stack
    packages/rs-context-provider \
    packages/rs-core-proof \
    packages/rs-dapi-client \
    packages/rs-dash-platform-macros \
    packages/rs-drive \
    packages/rs-drive-proof-verifier \
    packages/dash-platform-queries \
    packages/rs-sdk \
    packages/rs-sdk-trusted-context-provider \
    # Common
    packages/simple-signer \
    packages/wasm-dpp \
    packages/wasm-dpp2 \
    packages/wasm-sdk \
    packages/dashpay-contract \
    packages/withdrawals-contract \
    packages/wallet-utils-contract \
    packages/token-history-contract \
    packages/document-history-contract \
    packages/keyword-search-contract \
    packages/app-connect-contract \
    packages/moderation-charters-contract \
    packages/decision-proposals-contract \
    packages/token-market-contract \
    packages/key-exchange-contract \
    packages/masternode-reward-shares-contract \
    packages/dpns-contract \
    packages/data-contracts \
    packages/dapi-grpc \
    # JS deps
    .yarn \
    .pnp* \
    .yarnrc.yml \
    yarn.lock \
    package.json \
    packages/js-grpc-common \
    packages/js-dapi-client \
    packages/wallet-lib \
    packages/js-dash-sdk \
    packages/dash-spv \
    packages/js-evo-sdk \
    /platform/

# We unset CFLAGS CXXFLAGS because they hold `march` flags which break wasm32 build
RUN --mount=type=cache,sharing=shared,id=cargo_registry_index,target=${CARGO_HOME}/registry/index \
    --mount=type=cache,sharing=shared,id=cargo_registry_cache,target=${CARGO_HOME}/registry/cache \
    --mount=type=cache,sharing=locked,id=cargo_git,target=${CARGO_HOME}/git/db \
    --mount=type=cache,sharing=shared,id=unplugged_${TARGETARCH},target=/tmp/unplugged \
    --mount=type=secret,id=AWS \
    source /root/env && \
    unset CFLAGS CXXFLAGS && \
    cp -R /tmp/unplugged /platform/.yarn/ && \
    yarn install --inline-builds && \
    cp -R /platform/.yarn/unplugged /tmp/ && \
    export SKIP_GRPC_PROTO_BUILD=1 && \
    # Build the packages dashmate depends on
    yarn run ultra -r --filter '+@dashevo/wallet-lib' --build && \
    if [[ -x /usr/bin/sccache ]]; then sccache --show-stats; fi && \
    # Remove target directory to save space
    rm -rf target

#
# STAGE: FINAL DRIVE-ABCI IMAGE
#
FROM alpine:${ALPINE_VERSION} AS drive-abci

LABEL maintainer="Dash Developers <dev@dash.org>"
LABEL description="Drive ABCI Rust"

RUN apk add --no-cache libgcc libstdc++

ENV DB_PATH=/var/lib/dash/rs-drive-abci/db
ENV REJECTIONS_PATH=/var/log/dash/rejected

RUN mkdir -p /var/log/dash \
    /var/lib/dash/rs-drive-abci/db \
    ${REJECTIONS_PATH}

COPY --from=build-drive-abci /artifacts/drive-abci /usr/bin/drive-abci
COPY --from=bake-shielded-snapshot /artifacts/ /opt/dashmate/snapshots/
COPY packages/rs-drive-abci/.env.mainnet /var/lib/dash/rs-drive-abci/.env

# Only point InitChain's apply-side at the snapshot when the bake stage
# actually produced one (SHIELDED_TEST_DATA=true). Otherwise the bake stage
# leaves only a `.no-shielded-snapshot` sentinel, so exporting
# DRIVE_SHIELDED_SNAPSHOT unconditionally would make
# create_data_for_shielded_pool try to apply a missing file and fail instead
# of falling back to the runtime seeder. We gate on the real file's existence
# (writing the var into the binary's .env, which is loaded via dotenvy and
# left unset otherwise so the seeder fallback runs).
RUN if [ -f /opt/dashmate/snapshots/shielded-pool.snap ]; then \
        echo "DRIVE_SHIELDED_SNAPSHOT=/opt/dashmate/snapshots/shielded-pool.snap" \
            >> /var/lib/dash/rs-drive-abci/.env ; \
    fi

# Create a volume
VOLUME /var/lib/dash/rs-drive-abci/db
VOLUME /var/log/dash

# Double-check that we don't have missing deps
RUN ldd /usr/bin/drive-abci

#
# Create new non-root user
#
ARG USERNAME=dash
ARG USER_UID=1000
ARG USER_GID=$USER_UID
RUN addgroup -g $USER_GID $USERNAME && \
    adduser -D -u $USER_UID -G $USERNAME -h /var/lib/dash/rs-drive-abci $USERNAME && \
    chown -R $USER_UID:$USER_GID /var/lib/dash/rs-drive-abci /var/log/dash

USER $USERNAME

ENV RUST_BACKTRACE=1
WORKDIR /var/lib/dash/rs-drive-abci
ENTRYPOINT ["/usr/bin/drive-abci"]
CMD ["start"]

# ABCI interface
EXPOSE 26658
EXPOSE 26659
# Prometheus port
EXPOSE 29090

#
# STAGE: DASHMATE HELPER BUILD
#
FROM build-js AS build-dashmate-helper

# Copy dashmate package
COPY packages/dashmate packages/dashmate
RUN node -e 'const fs = require("node:fs"); const file = "packages/dashmate/image-lock.json"; const lock = JSON.parse(fs.readFileSync(file)); lock.flavor = "helper"; fs.writeFileSync(file, JSON.stringify(lock, null, 2) + "\n");'

# Install dashmate dependencies using previous
# node_modules directory to reuse built binaries
RUN yarn workspaces focus --production dashmate

#
#  STAGE: FINAL DASHMATE HELPER IMAGE
#
# Node 24 is the newest usable LTS line: on Node 26 `cbor` (through
# nofilter 3.1.0) fails every decode with "Insufficient data", which breaks
# js-dapi-client, and the image ships neither Yarn nor Corepack.
FROM node:24-alpine${ALPINE_VERSION} AS dashmate-helper

RUN apk add --no-cache docker-cli docker-cli-compose curl

LABEL maintainer="Dash Developers <dev@dash.org>"
LABEL description="Dashmate Helper Node.JS"

WORKDIR /platform

# TODO: Do one COPY with --parents
COPY --from=build-dashmate-helper /platform/.yarn /platform/.yarn
COPY --from=build-dashmate-helper /platform/package.json /platform/yarn.lock /platform/.yarnrc.yml /platform/.pnp* /platform/

# Copy only necessary packages from monorepo
COPY --from=build-dashmate-helper /platform/packages/dashmate packages/dashmate
COPY --from=build-dashmate-helper /platform/packages/dashpay-contract packages/dashpay-contract
COPY --from=build-dashmate-helper /platform/packages/wallet-lib packages/wallet-lib
COPY --from=build-dashmate-helper /platform/packages/js-dapi-client packages/js-dapi-client
COPY --from=build-dashmate-helper /platform/packages/js-grpc-common packages/js-grpc-common
COPY --from=build-dashmate-helper /platform/packages/dapi-grpc packages/dapi-grpc
COPY --from=build-dashmate-helper /platform/packages/dash-spv packages/dash-spv
COPY --from=build-dashmate-helper /platform/packages/wallet-utils-contract packages/wallet-utils-contract
COPY --from=build-dashmate-helper /platform/packages/token-history-contract packages/token-history-contract
COPY --from=build-dashmate-helper /platform/packages/document-history-contract packages/document-history-contract
COPY --from=build-dashmate-helper /platform/packages/keyword-search-contract packages/keyword-search-contract
COPY --from=build-dashmate-helper /platform/packages/app-connect-contract packages/app-connect-contract
COPY --from=build-dashmate-helper /platform/packages/moderation-charters-contract packages/moderation-charters-contract
COPY --from=build-dashmate-helper /platform/packages/decision-proposals-contract packages/decision-proposals-contract
COPY --from=build-dashmate-helper /platform/packages/token-market-contract packages/token-market-contract
COPY --from=build-dashmate-helper /platform/packages/key-exchange-contract packages/key-exchange-contract
COPY --from=build-dashmate-helper /platform/packages/withdrawals-contract packages/withdrawals-contract
COPY --from=build-dashmate-helper /platform/packages/masternode-reward-shares-contract packages/masternode-reward-shares-contract
COPY --from=build-dashmate-helper /platform/packages/dpns-contract packages/dpns-contract
COPY --from=build-dashmate-helper /platform/packages/data-contracts packages/data-contracts
COPY --from=build-dashmate-helper /platform/packages/wasm-dpp packages/wasm-dpp

ENV DASHMATE_HOME_DIR=/home/dashmate/.dashmate
ENV DASHMATE_HELPER=1

ENTRYPOINT ["/platform/packages/dashmate/docker/entrypoint.sh"]

#
# STAGE: BUILD PLATFORM TEST SUITE
#
FROM deps AS build-platform-test-suite

SHELL ["/bin/bash", "-o", "pipefail", "-e", "-c"]

WORKDIR /platform

COPY --from=build-planner --parents /platform/recipe.json /platform/.cargo /

# Build dependencies - this is the caching Docker layer!
RUN --mount=type=cache,sharing=shared,id=cargo_registry_index,target=${CARGO_HOME}/registry/index \
    --mount=type=cache,sharing=shared,id=cargo_registry_cache,target=${CARGO_HOME}/registry/cache \
    --mount=type=cache,sharing=locked,id=cargo_git,target=${CARGO_HOME}/git/db \
    --mount=type=secret,id=AWS \
    --mount=type=secret,id=GITHUB_TOKEN \
    trap 'rm -f "${HOME}/.gitconfig"' EXIT; \
    if [ -s /run/secrets/GITHUB_TOKEN ]; then \
    git config --global url."https://x-access-token:$(cat /run/secrets/GITHUB_TOKEN)@github.com/".insteadOf "https://github.com/"; \
    fi && \
    source /root/env && \
    if  [[ "${CARGO_BUILD_PROFILE}" == "release" ]] ; then \
    mv .cargo/config-release.toml .cargo/config.toml; \
    fi && \
    cargo chef cook \
    --recipe-path recipe.json \
    --profile "$CARGO_BUILD_PROFILE" \
    --package platform-test-suite \
    --locked && \
    if [[ -x /usr/bin/sccache ]]; then sccache --show-stats; fi

# The planner has the workspace sources, including every path dependency.
COPY --from=build-planner /platform/ /platform/

RUN --mount=type=cache,sharing=shared,id=cargo_registry_index,target=${CARGO_HOME}/registry/index \
    --mount=type=cache,sharing=shared,id=cargo_registry_cache,target=${CARGO_HOME}/registry/cache \
    --mount=type=cache,sharing=locked,id=cargo_git,target=${CARGO_HOME}/git/db \
    --mount=type=secret,id=AWS \
    source /root/env && \
    if [[ "${CARGO_BUILD_PROFILE}" == "release" ]]; then \
        mv .cargo/config-release.toml .cargo/config.toml; \
        OUT_DIRECTORY=release; \
    else \
        OUT_DIRECTORY=debug; \
    fi && \
    # Regenerate the gRPC bindings after cargo-chef's dependency build.
    touch packages/dapi-grpc/build.rs && \
    cargo build --locked --profile "${CARGO_BUILD_PROFILE}" --package platform-test-suite --bin platform-test-suite && \
    mkdir -p /artifacts && \
    cp "target/${OUT_DIRECTORY}/platform-test-suite" /artifacts/ && \
    rm -rf /platform

#
# STAGE: PLATFORM TEST SUITE RUNTIME
#
FROM alpine:${ALPINE_VERSION} AS platform-test-suite

LABEL maintainer="Dash Developers <dev@dash.org>"
LABEL description="Dash Platform end-to-end test runner"

RUN apk add --no-cache ca-certificates libgcc libstdc++ libssl3 libcrypto3
COPY --from=build-platform-test-suite /artifacts/platform-test-suite /usr/bin/platform-test-suite
RUN ldd /usr/bin/platform-test-suite && /usr/bin/platform-test-suite --help

WORKDIR /app
ENTRYPOINT ["/usr/bin/platform-test-suite"]

#
# STAGE: BUILD PLATFORM-CONSENSUS-DRIVE (EXPLORATORY)
#
FROM deps AS build-platform-consensus-drive

ARG SDK_TEST_DATA
ARG SHIELDED_TEST_DATA
ARG ADDITIONAL_FEATURES=""

SHELL ["/bin/bash", "-o", "pipefail", "-e", "-c"]

WORKDIR /platform

COPY --from=build-planner --parents /platform/recipe.json /platform/.cargo /

# Build dependencies - this is the caching Docker layer!
RUN --mount=type=cache,sharing=shared,id=cargo_registry_index,target=${CARGO_HOME}/registry/index \
    --mount=type=cache,sharing=shared,id=cargo_registry_cache,target=${CARGO_HOME}/registry/cache \
    --mount=type=cache,sharing=locked,id=cargo_git,target=${CARGO_HOME}/git/db \
    --mount=type=secret,id=AWS \
    --mount=type=secret,id=GITHUB_TOKEN \
    trap 'rm -f "${HOME}/.gitconfig"' EXIT; \
    if [ -s /run/secrets/GITHUB_TOKEN ]; then \
    git config --global url."https://x-access-token:$(cat /run/secrets/GITHUB_TOKEN)@github.com/".insteadOf "https://github.com/"; \
    fi && \
    source /root/env && \
    export FEATURES_FLAG=""; \
    ADDITIONAL_FEATURES_TRIMMED="$(echo "${ADDITIONAL_FEATURES}" | tr -d '[:space:]')"; \
    if  [[ "${CARGO_BUILD_PROFILE}" == "release" ]] ; then \
    mv .cargo/config-release.toml .cargo/config.toml; \
    fi && \
    FEATURES_LIST=""; \
    if [[ -n "${ADDITIONAL_FEATURES_TRIMMED}" ]]; then \
    FEATURES_LIST="${ADDITIONAL_FEATURES_TRIMMED}"; \
    fi && \
    if [ "${SHIELDED_TEST_DATA}" == "true" ] || [ "${SDK_TEST_DATA}" == "true" ]; then \
    mv .cargo/config-test-sdk-data.toml .cargo/config.toml; \
    fi && \
    if [[ -n "${FEATURES_LIST}" ]]; then \
    export FEATURES_FLAG="--features=${FEATURES_LIST}"; \
    fi && \
    cargo chef cook \
    --recipe-path recipe.json \
    --profile "$CARGO_BUILD_PROFILE" \
    --package platform-consensus-drive \
    ${FEATURES_FLAG} \
    --locked && \
    if [[ -x /usr/bin/sccache ]]; then sccache --show-stats; fi

COPY --parents \
    Cargo.lock \
    Cargo.toml \
    rust-toolchain.toml \
    .cargo \
    packages/dapi-grpc \
    packages/rs-dash-platform-macros \
    packages/rs-dapi \
    packages/rs-dash-async \
    packages/rs-dash-event-bus \
    packages/rs-dpp \
    packages/rs-dpp-json-convertible-derive \
    packages/rs-drive \
    packages/rs-platform-value \
    packages/rs-platform-encryption \
    packages/rs-platform-serialization \
    packages/rs-platform-serialization-derive \
    packages/rs-platform-version \
    packages/rs-platform-versioning \
    packages/rs-platform-value-convertible \
    packages/rs-platform-consensus \
    packages/rs-platform-consensus-cli \
    packages/rs-platform-consensus-drive \
    packages/rs-platform-consensus-move \
    packages/rs-platform-consensus-node \
    packages/rs-platform-consensus-p2p \
    packages/rs-platform-consensus-safety \
    packages/rs-platform-consensus-rpc \
    packages/rs-platform-consensus-sim \
    packages/rs-platform-wallet-ffi \
    packages/rs-drive-abci \
    packages/dashpay-contract \
    packages/wallet-utils-contract \
    packages/token-history-contract \
    packages/document-history-contract \
    packages/keyword-search-contract \
    packages/app-connect-contract \
    packages/moderation-charters-contract \
    packages/decision-proposals-contract \
    packages/token-market-contract \
    packages/key-exchange-contract \
    packages/withdrawals-contract \
    packages/masternode-reward-shares-contract \
    packages/dpns-contract \
    packages/data-contracts \
    packages/strategy-tests \
    packages/simple-signer \
    packages/rs-json-schema-compatibility-validator \
    packages/rs-drive-proof-verifier \
    packages/rs-context-provider \
    packages/rs-core-proof \
    packages/rs-sdk-trusted-context-provider \
    packages/rs-platform-wallet \
    packages/rs-platform-wallet-storage \
    packages/wasm-dpp \
    packages/wasm-dpp2 \
    packages/wasm-drive-verify \
    packages/rs-dapi-client \
    packages/dash-platform-queries \
    packages/rs-sdk \
    packages/rs-sdk-ffi \
    packages/rs-sdk-cxx \
    packages/rs-unified-sdk-ffi \
    packages/rs-unified-sdk-jni \
    packages/check-features \
    packages/rs-dpp-default-features-tests \
    packages/rs-sdk-address-scan-tests \
    packages/rs-platform-wallet-admission-tests \
    packages/dash-platform-balance-checker \
    packages/wasm-sdk \
    packages/rs-scripts \
    /platform/

RUN mkdir /artifacts

# Build platform-consensus-drive
RUN --mount=type=cache,sharing=shared,id=cargo_registry_index,target=${CARGO_HOME}/registry/index \
    --mount=type=cache,sharing=shared,id=cargo_registry_cache,target=${CARGO_HOME}/registry/cache \
    --mount=type=cache,sharing=locked,id=cargo_git,target=${CARGO_HOME}/git/db \
    --mount=type=secret,id=AWS \
    set -ex; \
    source /root/env && \
    export FEATURES_FLAG=""; \
    ADDITIONAL_FEATURES_TRIMMED="$(echo "${ADDITIONAL_FEATURES}" | tr -d '[:space:]')"; \
    if  [[ "${CARGO_BUILD_PROFILE}" == "release" ]] ; then \
    mv .cargo/config-release.toml .cargo/config.toml; \
    export OUT_DIRECTORY=release; \
    else \
    export OUT_DIRECTORY=debug; \
    fi && \
    FEATURES_LIST=""; \
    if [[ -n "${ADDITIONAL_FEATURES_TRIMMED}" ]]; then \
    FEATURES_LIST="${ADDITIONAL_FEATURES_TRIMMED}"; \
    fi && \
    if [ "${SHIELDED_TEST_DATA}" == "true" ] || [ "${SDK_TEST_DATA}" == "true" ]; then \
    mv .cargo/config-test-sdk-data.toml .cargo/config.toml; \
    fi && \
    if [[ -n "${FEATURES_LIST}" ]]; then \
    export FEATURES_FLAG="--features=${FEATURES_LIST}"; \
    fi && \
    # Workaround: as we cache dapi-grpc, its build.rs is not rerun, so we need to touch it
    echo "// $(date) " >> /platform/packages/dapi-grpc/build.rs && \
    cargo build \
    --profile "${CARGO_BUILD_PROFILE}" \
    --package platform-consensus-drive \
    ${FEATURES_FLAG} \
    --locked && \
    cp target/${OUT_DIRECTORY}/platform-consensus-drive /artifacts/ && \
    if [[ "${CARGO_BUILD_PROFILE}" == "release" ]]; then \
    strip --strip-debug /artifacts/platform-consensus-drive; \
    fi && \
    if [[ -x /usr/bin/sccache ]]; then sccache --show-stats; fi && \
    rm -rf /platform

#
# STAGE: FINAL PLATFORM-CONSENSUS-DRIVE IMAGE (EXPLORATORY)
#
FROM alpine:${ALPINE_VERSION} AS platform-consensus-drive

LABEL maintainer="Dash Developers <dev@dash.org>"
LABEL description="Drive with exploratory embedded Rust consensus engine"

RUN apk add --no-cache libgcc libstdc++

ENV DB_PATH=/var/lib/dash/rs-drive-abci/db
ENV REJECTIONS_PATH=/var/log/dash/rejected

RUN mkdir -p /var/log/dash \
    /var/lib/dash/rs-drive-abci/db \
    ${REJECTIONS_PATH} \
    /tenderdash/data

COPY --from=build-platform-consensus-drive /artifacts/platform-consensus-drive /usr/bin/platform-consensus-drive
COPY packages/rs-drive-abci/.env.mainnet /var/lib/dash/rs-drive-abci/.env

VOLUME /var/lib/dash/rs-drive-abci/db
VOLUME /var/log/dash
VOLUME /tenderdash

# Double-check that we don't have missing deps
RUN ldd /usr/bin/platform-consensus-drive

ARG USERNAME=dash
ARG USER_UID=1000
ARG USER_GID=$USER_UID
RUN addgroup -g $USER_GID $USERNAME && \
    adduser -D -u $USER_UID -G $USERNAME -h /var/lib/dash/rs-drive-abci $USERNAME && \
    chown -R $USER_UID:$USER_GID /var/lib/dash/rs-drive-abci /var/log/dash /tenderdash && \
    chmod 0775 /tenderdash /tenderdash/data

USER $USERNAME

ENV RUST_BACKTRACE=1
WORKDIR /var/lib/dash/rs-drive-abci
ENTRYPOINT ["/usr/bin/platform-consensus-drive"]
CMD ["node", "--home", "/tenderdash"]

# Consensus P2P, RPC/WebSocket, Prometheus
EXPOSE 26656
EXPOSE 26657
EXPOSE 26660
# Drive gRPC and Prometheus
EXPOSE 26670
EXPOSE 29090

#
# STAGE: BUILD RS-DAPI
#
FROM deps AS build-rs-dapi

SHELL ["/bin/bash", "-o", "pipefail", "-e", "-c"]

WORKDIR /platform

COPY --from=build-planner --parents /platform/recipe.json /platform/.cargo /

# Build dependencies - this is the caching Docker layer!
RUN --mount=type=cache,sharing=shared,id=cargo_registry_index,target=${CARGO_HOME}/registry/index \
    --mount=type=cache,sharing=shared,id=cargo_registry_cache,target=${CARGO_HOME}/registry/cache \
    --mount=type=cache,sharing=locked,id=cargo_git,target=${CARGO_HOME}/git/db \
    --mount=type=secret,id=AWS \
    --mount=type=secret,id=GITHUB_TOKEN \
    trap 'rm -f "${HOME}/.gitconfig"' EXIT; \
    if [ -s /run/secrets/GITHUB_TOKEN ]; then \
    git config --global url."https://x-access-token:$(cat /run/secrets/GITHUB_TOKEN)@github.com/".insteadOf "https://github.com/"; \
    fi && \
    source /root/env && \
    if  [[ "${CARGO_BUILD_PROFILE}" == "release" ]] ; then \
    mv .cargo/config-release.toml .cargo/config.toml; \
    fi && \
    cargo chef cook \
    --recipe-path recipe.json \
    --profile "$CARGO_BUILD_PROFILE" \
    --package rs-dapi \
    --locked && \
    if [[ -x /usr/bin/sccache ]]; then sccache --show-stats; fi

COPY --parents \
    Cargo.lock \
    Cargo.toml \
    rust-toolchain.toml \
    .cargo \
    packages/dapi-grpc \
    packages/rs-dash-platform-macros \
    packages/rs-dpp \
    packages/rs-dpp-json-convertible-derive \
    packages/rs-drive \
    packages/rs-platform-value \
    packages/rs-platform-encryption \
    packages/rs-platform-serialization \
    packages/rs-platform-serialization-derive \
    packages/rs-platform-version \
    packages/rs-platform-versioning \
    packages/rs-platform-value-convertible \
    packages/rs-platform-consensus \
    packages/rs-platform-consensus-cli \
    packages/rs-platform-consensus-drive \
    packages/rs-platform-consensus-move \
    packages/rs-platform-consensus-node \
    packages/rs-platform-consensus-p2p \
    packages/rs-platform-consensus-safety \
    packages/rs-platform-consensus-rpc \
    packages/rs-platform-consensus-sim \
    packages/rs-platform-wallet-ffi \
    packages/rs-drive-abci \
    packages/rs-dapi \
    packages/rs-dash-async \
    packages/rs-orchard-prover \
    packages/rs-dash-event-bus \
    packages/dashpay-contract \
    packages/wallet-utils-contract \
    packages/token-history-contract \
    packages/document-history-contract \
    packages/keyword-search-contract \
    packages/app-connect-contract \
    packages/moderation-charters-contract \
    packages/decision-proposals-contract \
    packages/token-market-contract \
    packages/key-exchange-contract \
    packages/withdrawals-contract \
    packages/masternode-reward-shares-contract \
    packages/dpns-contract \
    packages/data-contracts \
    packages/strategy-tests \
    # These packages are part of workspace and must be here otherwise it builds from scratch
    packages/simple-signer \
    packages/rs-json-schema-compatibility-validator \
    packages/rs-drive-proof-verifier \
    packages/rs-context-provider \
    packages/rs-core-proof \
    packages/rs-sdk-trusted-context-provider \
    packages/wasm-dpp \
    packages/wasm-dpp2 \
    packages/wasm-drive-verify \
    packages/rs-dapi-client \
    packages/dash-platform-queries \
    packages/rs-sdk \
    packages/rs-sdk-ffi \
    packages/rs-sdk-cxx \
    packages/rs-unified-sdk-ffi \
    packages/rs-unified-sdk-jni \
    packages/rs-shielded-wallet-ffi \
    packages/rs-platform-wallet \
    packages/rs-platform-wallet-storage \
    packages/check-features \
    packages/rs-dpp-default-features-tests \
    packages/rs-sdk-address-scan-tests \
    packages/rs-test-suite \
    packages/rs-platform-wallet-admission-tests \
    packages/dash-platform-balance-checker \
    packages/wasm-sdk \
    packages/rs-scripts \
    /platform/

RUN mkdir /artifacts

# Build rs-dapi
RUN --mount=type=cache,sharing=shared,id=cargo_registry_index,target=${CARGO_HOME}/registry/index \
    --mount=type=cache,sharing=shared,id=cargo_registry_cache,target=${CARGO_HOME}/registry/cache \
    --mount=type=cache,sharing=locked,id=cargo_git,target=${CARGO_HOME}/git/db \
    --mount=type=secret,id=AWS \
    set -ex; \
    source /root/env && \
    if  [[ "${CARGO_BUILD_PROFILE}" == "release" ]] ; then \
    mv .cargo/config-release.toml .cargo/config.toml; \
    export OUT_DIRECTORY=release; \
    else \
    export OUT_DIRECTORY=debug; \
    fi && \
    # Workaround: as we cache dapi-grpc, its build.rs is not rerun, so we need to touch it
    echo "// $(date) " >> /platform/packages/dapi-grpc/build.rs && \
    cargo build \
    --profile "${CARGO_BUILD_PROFILE}" \
    --package rs-dapi \
    --locked && \
    cp target/${OUT_DIRECTORY}/rs-dapi /artifacts/ && \
    if [[ -x /usr/bin/sccache ]]; then sccache --show-stats; fi && \
    # Remove /platform to reduce layer size
    rm -rf /platform

#
# STAGE: RS-DAPI RUNTIME
#
FROM alpine:${ALPINE_VERSION} AS rs-dapi

LABEL maintainer="Dash Developers <dev@dash.org>"
LABEL description="Dash Platform API (DAPI) - Rust Implementation"

RUN apk add --no-cache libgcc libstdc++

ENV RUST_BACKTRACE=1
ENV RUST_LOG=info

COPY --from=build-rs-dapi /artifacts/rs-dapi /usr/bin/rs-dapi

# Create example .env file
RUN mkdir -p /app
COPY packages/rs-dapi/.env.example /app/.env

# Double-check that we don't have missing deps
RUN ldd /usr/bin/rs-dapi

#
# Create new non-root user
#
ARG USERNAME=dapi
ARG USER_UID=1000
ARG USER_GID=$USER_UID
RUN addgroup -g $USER_GID $USERNAME && \
    adduser -D -u $USER_UID -G $USERNAME -h /app $USERNAME && \
    mkdir -p /var/log/rs-dapi && \
    chown -R $USER_UID:$USER_GID /app /var/log/rs-dapi

USER $USERNAME

WORKDIR /app
ENTRYPOINT ["/usr/bin/rs-dapi", "start"]

# Default gRPC port
EXPOSE 3010
# Optional HTTP/REST port (if implemented)
EXPOSE 3000
