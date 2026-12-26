#!/usr/bin/env bash

set -e

source ./scripts/configure_dashmate.sh
source ./scripts/setup_local_network.sh
source ./scripts/configure_test_suite.sh
source ./scripts/configure_e2e.sh --mint
source ./scripts/configure_dotenv.sh
