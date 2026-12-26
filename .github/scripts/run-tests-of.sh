#!/usr/bin/env bash
# A cargo target runner that runs a test binary only if RUN_TESTS_OF names its
# package, so that one `cargo test` can build every package and test a few.
set -euo pipefail

case " ${RUN_TESTS_OF:?} " in
  *" ${CARGO_PKG_NAME:?} "*) exec "$@" ;;
esac
echo "Not selected: tests of $CARGO_PKG_NAME"
