#!/bin/bash

set -e

cmd_usage="Usage: pack_dashmate.sh COMMAND [--allow-unpopulated-signers]

  COMMANDS:
    deb       pack into debian package
    macos     pack into macOS .pkg
    tarballs  packages into tarballs
    win       create windows installer

  --allow-unpopulated-signers  (deb only) build a test package before release signers are
                               enrolled; it does not register the apt hook
"
COMMAND="$1"
ALLOW_UNPOPULATED_SIGNERS=false

if [ -z "$COMMAND" ]
then
  echo "$cmd_usage"
  exit 1
fi

if [ $# -gt 1 ]
then
  if [ $# -eq 2 ] && [ "$COMMAND" = deb ] && [ "$2" = --allow-unpopulated-signers ]
  then
    ALLOW_UNPOPULATED_SIGNERS=true
  else
    echo "$cmd_usage"
    exit 1
  fi
fi

FLAGS=""

# Node 24+ does not publish 32-bit binaries (linux-armv7l, win-x86), so we
# must drop those targets from oclif's defaults; otherwise `oclif pack` 404s
# while downloading the embedded Node runtime.
#   - `tarballs` and `win` accept `--targets`, so we override on the command line.
#   - `oclif pack deb` has no `--targets` flag; its linux targets come from
#     `oclif.update.node.targets` in packages/dashmate/package.json.
case "$COMMAND" in
  tarballs)
    FLAGS="--no-xz --targets=linux-arm64,linux-x64"
    ;;
  win)
    FLAGS="--targets=win32-x64"
    ;;
esac

FULL_PATH=$(realpath "$0")
DIR_PATH=$(dirname "$FULL_PATH")
ROOT_PATH=$(dirname "$DIR_PATH")

if [ "$COMMAND" = deb ]; then
  if [ "$ALLOW_UNPOPULATED_SIGNERS" = true ]; then
    node "$ROOT_PATH/scripts/release/lint_release_keys.mjs" --allow-unpopulated-signers
  else
    node "$ROOT_PATH/scripts/release/lint_release_keys.mjs"
  fi
fi

node --input-type=module - "$ROOT_PATH" <<'JS'
import {readFileSync} from 'node:fs';
import {pathToFileURL} from 'node:url';
const root = process.argv[2];
const {assertNode} = await import(pathToFileURL(root + '/scripts/release/sign_dashmate_slhdsa.mjs'));
const pkg = JSON.parse(readFileSync(root + '/packages/dashmate/package.json'));
assertNode();
assertNode(pkg.oclif.update.node.version);
JS

# oclif hardcodes the deb version as `<major.minor.patch>.<git sha>-1`. That drops the
# semver prerelease tag and makes the git sha an ordering component: dpkg orders digits
# as equal and letters by character code, so a sha starting with a digit sorts below one
# starting with a letter. Apt then reads about half of the releases as downgrades, and a
# rebuild of an already published version is never offered at all.
#
# Rebuild the packages with the Debian idiom instead (4.1.0-1, 4.1.0~rc.3-1, rebuilds
# bumping the Debian revision through DASHMATE_DEB_REVISION; see deb-version.mjs) and carry
# the git sha in the package description, where it has no ordering weight. The packages go
# back through dpkg-deb rather than being patched in place so they keep whatever archive
# format and compression the system dpkg produces. Nothing else in the control file has to
# be kept in step with the payload, because oclif's template declares neither md5sums nor
# Installed-Size.
#
# The file name is not the version: it carries no epoch, and no `~`, so that the name
# survives being uploaded as a release asset.
#
# The repack also adds the source file and keyring of Dash's apt repository, so installing
# the package once configures the repository it upgrades from, and an apt preferences file
# that limits that repository to the dashmate package. The source file names the `stable`
# suite for every version, prereleases included: moving to `testing` is the operator's
# choice. All three are conffiles under /etc/apt, so they share one lifecycle:
#   - an upgrade silently replaces a file the operator has not changed, which is how a
#     renewed keyring reaches every host, and keeps one the operator changed while the
#     package's copy stays the same (dpkg asks only when both have changed);
#   - removing the package without purging it, or rolling back to a version that ships none
#     of them, keeps them all, so the source never outlives the key it names;
#   - purging the package removes them all.
#
# The repack also registers the apt hook that checks every dashmate package apt is about to
# unpack against the signed release manifest: /etc/apt/apt.conf.d/90dashmate-verify names
# /usr/lib/dashmate/apt-hook. The registration is deliberately not a conffile, so it shares the
# lifecycle of the program it names: an upgrade replaces it without a question, even if it was
# edited, and removing the package removes both, so apt never runs a hook that is gone.
# A package without enrolled release signers would refuse every dashmate package through that
# hook, so such a package, which only --allow-unpopulated-signers builds, ships the hook
# program without registering it.
rewrite_deb_versions() {
  DIST_PATH="$1"
  STAGING_PATH="tmp/rewritten"
  APT_SOURCES_PATH="$ROOT_PATH/packages/dashmate/deb/dashmate.sources"
  APT_KEYRING_PATH="$ROOT_PATH/packages/dashmate/deb/dashmate-archive-keyring.gpg"
  APT_PREFERENCES_PATH="$ROOT_PATH/packages/dashmate/deb/dashmate.pref"
  APT_SOURCES_TARGET="etc/apt/sources.list.d/dashmate.sources"
  APT_KEYRING_TARGET="etc/apt/keyrings/dashmate-archive-keyring.gpg"
  APT_PREFERENCES_TARGET="etc/apt/preferences.d/dashmate.pref"
  SYSTEMD_TARGET="usr/lib/systemd/system"
  DEB_FILES="$ROOT_PATH/packages/dashmate/deb"
  APT_HOOK_TARGET="usr/lib/dashmate/apt-hook"
  APT_HOOK_CONFIG_TARGET="etc/apt/apt.conf.d/90dashmate-verify"
  LINTIAN_OVERRIDES_TARGET="usr/share/lintian/overrides/dashmate"
  RELEASE_POLICY_PATH="$ROOT_PATH/packages/dashmate/src/update/release/policy.js"

  # The decision rests on the signers the package enrolls, not on the flag alone.
  ENROLLED_SIGNERS=$(node --input-type=module -e '
    import { pathToFileURL } from "node:url";
    const { RELEASE_POLICY, RELEASE_SIGNERS } = await import(pathToFileURL(process.argv[1]));
    console.log(RELEASE_SIGNERS.length >= RELEASE_POLICY.threshold ? "populated" : "unpopulated");
  ' "$RELEASE_POLICY_PATH")

  if [ "${ALLOW_UNPOPULATED_SIGNERS:-false}" = true ]
  then
    REGISTER_APT_HOOK=false
    echo "Building without the apt hook registration: --allow-unpopulated-signers packages are for tests only"
  elif [ "$ENROLLED_SIGNERS" = populated ]
  then
    REGISTER_APT_HOOK=true
  else
    echo "The package enrolls fewer release signers than its threshold; its apt hook would refuse every dashmate package"
    exit 1
  fi

  if ! ls "$DIST_PATH"/*.deb > /dev/null 2>&1
  then
    echo "No deb packages to rewrite in $DIST_PATH"
    exit 1
  fi

  if [ ! -f "$APT_SOURCES_PATH" ]
  then
    echo "No apt source file at $APT_SOURCES_PATH"
    exit 1
  fi

  if [ ! -f "$APT_PREFERENCES_PATH" ]
  then
    echo "No apt preferences file at $APT_PREFERENCES_PATH"
    exit 1
  fi

  # A package whose source file names a key it does not carry breaks `apt-get update` on
  # every host that installs it, so a missing keyring stops the build.
  if [ ! -f "$APT_KEYRING_PATH" ]
  then
    echo "No apt repository keyring at $APT_KEYRING_PATH; the deb must ship the key its source file names"
    exit 1
  fi

  if ! command -v gpg > /dev/null
  then
    echo "gpg is needed to check the apt repository keyring at $APT_KEYRING_PATH"
    exit 1
  fi

  # apt reads a keyring with the .gpg extension as binary OpenPGP packets, and only when it
  # starts with a public key packet header it recognises (tag 6: 0x98, 0x99 or 0xc6), which
  # also refuses ASCII armor. gpg then has to parse every packet in the file, find exactly
  # one primary public key (tag 6) and no secret key or subkey (tags 5 and 7) among them,
  # and read exactly one public key: the repository's own, with its subkeys. Packets are
  # classified by their numeric tag, which unlike gpg's labels does not depend on the key
  # version. --show-keys only runs on a file without secret packets, because on those it
  # starts a gpg-agent.
  KEYRING_FIRST_BYTE=$(head -c 1 "$APT_KEYRING_PATH" | od -An -tx1 | tr -d ' \n')
  KEYRING_KEYS=""

  case "$KEYRING_FIRST_BYTE" in
    98|99|c6)
      KEYRING_GNUPG_HOME=$(mktemp -d)
      if KEYRING_PACKETS=$(gpg --batch --no-options --homedir "$KEYRING_GNUPG_HOME" --list-only \
        --list-packets "$APT_KEYRING_PATH" 2> /dev/null)
      then
        KEYRING_TAGS=$(echo "$KEYRING_PACKETS" | sed -n 's/^# off=[0-9]* ctb=[0-9a-f]* tag=\([0-9]*\) .*/\1/p')
        if [ "$(echo "$KEYRING_TAGS" | grep -cx 6)" = 1 ] && ! echo "$KEYRING_TAGS" | grep -Eqx '5|7'
        then
          KEYRING_KEYS=$(gpg --batch --no-options --homedir "$KEYRING_GNUPG_HOME" --with-colons \
            --show-keys "$APT_KEYRING_PATH" 2> /dev/null) || KEYRING_KEYS=""
        fi
      fi
      gpgconf --homedir "$KEYRING_GNUPG_HOME" --kill all > /dev/null 2>&1 || true
      rm -rf "$KEYRING_GNUPG_HOME"
      ;;
  esac

  if [ "$(echo "$KEYRING_KEYS" | grep -c '^pub:')" != 1 ] || echo "$KEYRING_KEYS" | grep -Eq '^(sec|ssb):'
  then
    echo "$APT_KEYRING_PATH is not a binary OpenPGP public keyring holding exactly one key"
    exit 1
  fi

  SEMVER_VERSION=$(node -p "require('./package.json').version")
  DEB_VERSION=$(node "$ROOT_PATH/packages/dashmate/scripts/deb-version.mjs" "$SEMVER_VERSION")
  DEB_FILE_VERSION=$(node "$ROOT_PATH/packages/dashmate/scripts/deb-version.mjs" --file-name "$SEMVER_VERSION")

  rm -rf "$STAGING_PATH"
  mkdir -p "$STAGING_PATH"

  # Every package is rebuilt into a staging directory and only swapped in once they have
  # all succeeded, so a failure part way through cannot leave a mix of old and new
  # packages behind.
  for DEB_PATH in "$DIST_PATH"/*.deb
  do
    PACKAGE=$(dpkg-deb --field "$DEB_PATH" Package)
    ARCH=$(dpkg-deb --field "$DEB_PATH" Architecture)
    OCLIF_VERSION=$(dpkg-deb --field "$DEB_PATH" Version)

    GIT_SHA=${OCLIF_VERSION##*.}
    GIT_SHA=${GIT_SHA%%-*}

    if ! echo "$GIT_SHA" | grep -Eq '^[0-9a-f]{7,40}$'
    then
      echo "Expected a git sha in the version $OCLIF_VERSION built by oclif"
      exit 1
    fi

    # oclif writes the package's author as the maintainer, and `undefined` when there is
    # none. Debian requires a name and an address there, and apt shows them as the contact.
    # Only a plain address is accepted: one @ and no quotes, so no quoted local part.
    MAINTAINER=$(dpkg-deb --field "$DEB_PATH" Maintainer)

    if ! echo "$MAINTAINER" | LC_ALL=C grep -Eq '^[^<>]*[^<>[:space:]] <[^<>[:space:]@"]+@[^<>[:space:]@"]+>$'
    then
      echo "Expected a Maintainer of the form 'Name <address>' in $DEB_PATH, got '$MAINTAINER'; set author in packages/dashmate/package.json"
      exit 1
    fi

    WORKSPACE_PATH="tmp/repack/$ARCH"
    rm -rf "$WORKSPACE_PATH"
    # dpkg-deb creates the last path component only.
    mkdir -p "$(dirname "$WORKSPACE_PATH")"
    dpkg-deb --raw-extract "$DEB_PATH" "$WORKSPACE_PATH"

    # The sha is appended to the end of the description, after any lines continuing it.
    # It is the only record of which commit the package was built from, since the version
    # does not carry it, so a control file without a description to attach it to is an
    # error rather than something to skip quietly. The description is closed before any
    # other field is matched, so the sha cannot end up under a field that follows it.
    if ! awk -v version="$DEB_VERSION" -v sha="$GIT_SHA" '
      in_description && /^[ \t]/ { print; next }
      in_description { print " Built from git commit " sha "."; in_description = 0 }
      /^Version: / { print "Version: " version; next }
      /^Description: / { found = 1; in_description = 1; print; next }
      { print }
      END {
        if (in_description) print " Built from git commit " sha "."
        if (!found) exit 1
      }
    ' "$WORKSPACE_PATH/DEBIAN/control" > "$WORKSPACE_PATH/DEBIAN/control.rewritten"
    then
      echo "No Description field in the control file of $DEB_PATH to record the git sha in"
      exit 1
    fi

    if grep -q '^Depends:' "$WORKSPACE_PATH/DEBIAN/control.rewritten"; then
      sed -i '/^Depends:/s/^Depends: /Depends: gpgv, /' "$WORKSPACE_PATH/DEBIAN/control.rewritten"
    else
      printf 'Depends: gpgv\n' >> "$WORKSPACE_PATH/DEBIAN/control.rewritten"
    fi
    mv "$WORKSPACE_PATH/DEBIAN/control.rewritten" "$WORKSPACE_PATH/DEBIAN/control"

    # oclif writes no conffiles, and nothing at these paths. Writing over them would silently
    # drop what oclif put there.
    for OCLIF_PATH in DEBIAN/conffiles DEBIAN/postinst DEBIAN/prerm DEBIAN/postrm \
      "$APT_SOURCES_TARGET" "$APT_KEYRING_TARGET" "$APT_PREFERENCES_TARGET" \
      "$SYSTEMD_TARGET/dashmate-auto-update.timer" "$SYSTEMD_TARGET/dashmate-auto-update.service" \
      "$SYSTEMD_TARGET/dashmate-auto-update@.timer" "$SYSTEMD_TARGET/dashmate-auto-update@.service" \
      "$APT_HOOK_TARGET" "$APT_HOOK_CONFIG_TARGET" "$LINTIAN_OVERRIDES_TARGET"
    do
      if [ -e "$WORKSPACE_PATH/$OCLIF_PATH" ] || [ -L "$WORKSPACE_PATH/$OCLIF_PATH" ]
      then
        echo "$DEB_PATH already has $OCLIF_PATH; the package integration files would replace it"
        exit 1
      fi
    done

    # A directory oclif built as a symlink would send the files outside the package, and the
    # package would be built without them. Missing directories get an explicit mode so that
    # the build user's umask cannot reach system directories; existing ones keep oclif's.
    PACKAGE_DIRECTORIES="etc etc/apt etc/apt/keyrings etc/apt/preferences.d etc/apt/sources.list.d
      usr usr/lib usr/lib/dashmate usr/lib/dashmate/release-keys usr/lib/systemd $SYSTEMD_TARGET"
    if [ "$REGISTER_APT_HOOK" = true ]
    then
      PACKAGE_DIRECTORIES="$PACKAGE_DIRECTORIES etc/apt/apt.conf.d usr/share usr/share/lintian usr/share/lintian/overrides"
    fi

    for PACKAGE_DIRECTORY in $PACKAGE_DIRECTORIES
    do
      if [ -L "$WORKSPACE_PATH/$PACKAGE_DIRECTORY" ]
      then
        echo "$DEB_PATH has $PACKAGE_DIRECTORY as a symlink; the package integration files would not be packaged"
        exit 1
      fi

      if [ ! -d "$WORKSPACE_PATH/$PACKAGE_DIRECTORY" ]
      then
        install -d -m 0755 "$WORKSPACE_PATH/$PACKAGE_DIRECTORY"
      fi
    done

    for keyring in "$ROOT_PATH"/packages/dashmate/release-keys/*.gpg; do
      [ -f "$keyring" ] || continue
      install -m 0644 "$keyring" "$WORKSPACE_PATH/usr/lib/dashmate/release-keys/"
    done
    install -m 0644 "$APT_SOURCES_PATH" "$WORKSPACE_PATH/$APT_SOURCES_TARGET"
    install -m 0644 "$APT_KEYRING_PATH" "$WORKSPACE_PATH/$APT_KEYRING_TARGET"
    install -m 0644 "$APT_PREFERENCES_PATH" "$WORKSPACE_PATH/$APT_PREFERENCES_TARGET"
    printf '/%s\n' "$APT_SOURCES_TARGET" "$APT_KEYRING_TARGET" "$APT_PREFERENCES_TARGET" \
      > "$WORKSPACE_PATH/DEBIAN/conffiles"
    chmod 0644 "$WORKSPACE_PATH/DEBIAN/conffiles"

    install -m 0644 "$DEB_FILES/dashmate-auto-update.timer" "$DEB_FILES/dashmate-auto-update.service" \
                    "$DEB_FILES/dashmate-auto-update@.timer" "$DEB_FILES/dashmate-auto-update@.service" \
      "$WORKSPACE_PATH/$SYSTEMD_TARGET/"
    install -m 0755 "$DEB_FILES/apt-hook" "$WORKSPACE_PATH/$APT_HOOK_TARGET"
    if [ "$REGISTER_APT_HOOK" = true ]
    then
      install -m 0644 "$DEB_FILES/90dashmate-verify" "$WORKSPACE_PATH/$APT_HOOK_CONFIG_TARGET"
      install -m 0644 "$DEB_FILES/lintian-overrides" "$WORKSPACE_PATH/$LINTIAN_OVERRIDES_TARGET"
    fi
    install -m 0755 "$DEB_FILES/postinst" "$DEB_FILES/prerm" "$DEB_FILES/postrm" "$WORKSPACE_PATH/DEBIAN/"

    # oclif builds the payload as root, so restore that after extracting and rebuilding
    # it as the current user.
    REWRITTEN_PATH="$STAGING_PATH/${PACKAGE}_${DEB_FILE_VERSION}_${ARCH}.deb"
    dpkg-deb --root-owner-group --build "$WORKSPACE_PATH" "$REWRITTEN_PATH"

    # A control file whose Version line the rewrite does not recognise would otherwise ship
    # oclif's version under the new file name.
    if [ "$(dpkg-deb --field "$REWRITTEN_PATH" Version)" != "$DEB_VERSION" ]
    then
      echo "Could not rewrite the Version field of $DEB_PATH to $DEB_VERSION"
      exit 1
    fi

    rm -rf "$WORKSPACE_PATH"
  done

  rm -f "$DIST_PATH"/*.deb
  mv "$STAGING_PATH"/*.deb "$DIST_PATH"
  rm -rf "$STAGING_PATH"

  echo "Rewrote deb packages as $DEB_VERSION, published as ${DEB_FILE_VERSION}"
}

cd $ROOT_PATH/packages/dashmate || exit 1
yarn pack --install-if-needed
tar zxvf package.tgz -C .
cd $ROOT_PATH/packages/dashmate/package || exit 1
if [ "$COMMAND" = deb ]; then
  cp "${DASHMATE_IMAGE_LOCK_DIR:?A verified release image lock is required for Debian packages}/image-lock.json" .
  cp -R "$DASHMATE_IMAGE_LOCK_DIR/image-signatures" .
  node --input-type=module -e 'import {loadImageLock} from "./src/update/images/lock.js"; if (loadImageLock().lock.flavor !== "deb") throw Error("Debian image lock required");'
fi
cp $ROOT_PATH/yarn.lock ./yarn.lock
mkdir .yarn
echo "nodeLinker: node-modules"  > .yarnrc.yml
# CI signs the finished installer in a separate job with access to the Apple
# keychain. Keep the normal local signing behavior unless explicitly disabled.
if [ "$COMMAND" = macos ] && [ "${DASHMATE_UNSIGNED:-false}" = true ]; then
  node -e 'const fs = require("fs"); const p = JSON.parse(fs.readFileSync("package.json", "utf8")); delete p.oclif.macos.sign; fs.writeFileSync("package.json", JSON.stringify(p, null, 2) + "\n");'
fi
# The release workflow passes the npm tarballs it publishes. Install the
# workspace packages from them rather than from the registry, which can take
# many minutes to serve a version it has just accepted. The paths must be
# absolute: `oclif pack` installs again from a copy of this lockfile in its
# own tmp directory.
if [ -n "${DASHMATE_NPM_TARBALLS_DIR:-}" ]; then
  DASHMATE_NPM_TARBALLS_DIR="$(realpath "$DASHMATE_NPM_TARBALLS_DIR")" node -e '
    const fs = require("fs");
    const path = require("path");
    const { execFileSync } = require("child_process");
    const dir = process.env.DASHMATE_NPM_TARBALLS_DIR;
    const p = JSON.parse(fs.readFileSync("package.json", "utf8"));
    const tarballs = fs.readdirSync(dir).filter((file) => file.endsWith(".tgz"));
    if (tarballs.length === 0) throw new Error(`No npm tarballs in ${dir}`);
    // Keep the entries the package ships with: one of them leaves out
    // cpu-features, whose native build Apple does not notarize.
    p.resolutions = p.resolutions || {};
    for (const file of tarballs) {
      const tarball = path.join(dir, file);
      const { name } = JSON.parse(execFileSync("tar", ["-xOzf", tarball, "package/package.json"], { encoding: "utf8" }));
      if (name !== p.name) p.resolutions[name] = `file:${tarball}`;
    }
    fs.writeFileSync("package.json", JSON.stringify(p, null, 2) + "\n");
  '
fi
yarn install --no-immutable
yarn oclif manifest
yarn oclif pack $COMMAND $FLAGS

if [ "$COMMAND" = "deb" ]
then
  rewrite_deb_versions "dist/deb"
fi

cd ..  || exit 1
rm package.tgz
# oclif writes an apt index (Packages*, Release) next to the debs. Releases publish the
# packages only, and the index would also still list the file names and versions that
# rewrite_deb_versions replaced.
rm -f package/dist/deb/Packages* package/dist/deb/Release package/dist/deb/InRelease package/dist/deb/Release.gpg
cp -R package/dist "$ROOT_PATH/packages/dashmate"

# fix for deb package build
sudo chown -R $USER "$ROOT_PATH/packages/dashmate/package" || true
sudo chgrp -R $USER "$ROOT_PATH/packages/dashmate/package" || true

# remove build folder
rm -rf package

echo "Done"
