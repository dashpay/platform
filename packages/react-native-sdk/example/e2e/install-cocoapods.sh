#!/usr/bin/env bash
# Installs CocoaPods for a Mac that has none, without Homebrew and without
# administrator rights: the gems of e2e/cocoapods/Gemfile.lock, on the Ruby
# macOS ships, into one folder.
#
#   e2e/install-cocoapods.sh <dir>
#
# Prints the folder that holds the `pod` command, to put on PATH. Needs
# Xcode or its command line tools, which compile some of the gems.
set -euo pipefail

mkdir -p "${1:?usage: e2e/install-cocoapods.sh <dir>}"
DIR="$(cd "$1" && pwd)"
E2E_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

cp "$E2E_DIR/cocoapods/Gemfile" "$E2E_DIR/cocoapods/Gemfile.lock" "$DIR/"
mkdir -p "$DIR/bin"

# /usr/bin first: the gems are built for the system's Ruby, and `bundle exec`
# would otherwise start a newer one it finds on PATH.
cat >"$DIR/env.sh" <<ENV
export PATH="/usr/bin:\$PATH"
export BUNDLE_GEMFILE="$DIR/Gemfile"
export BUNDLE_PATH="$DIR/gems"
export BUNDLE_APP_CONFIG="$DIR/.bundle"
export BUNDLE_FROZEN=true
export BUNDLE_FORCE_RUBY_PLATFORM=true
export LANG=en_US.UTF-8
ENV
cat >"$DIR/bin/pod" <<POD
#!/bin/bash
. "$DIR/env.sh"
exec /usr/bin/bundle exec pod "\$@"
POD
chmod +x "$DIR/bin/pod"

(
  . "$DIR/env.sh"
  cd "$DIR"
  /usr/bin/bundle install --jobs 4 >&2
)
echo "$DIR/bin"
