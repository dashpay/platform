#!/usr/bin/env bash
# Run inside a disposable Debian or Ubuntu container with this checkout mounted read-only at /source.
set -euo pipefail
export DEBIAN_FRONTEND=noninteractive LC_ALL=C
apt-get update -qq
apt-get install --no-install-recommends -qy gnupg gpgv dpkg-dev apt-utils ca-certificates python3
work="$(mktemp -d)"
export GNUPGHOME="$work/gpg"
install -d -m 0700 "$GNUPGHOME" "$work/transaction" "$work/verifier"
repo=/var/tmp/dashmate-archive
mkdir "$repo"
arch="$(dpkg --print-architecture)"
make_deb() {
  local version=$1 payload=$2 output=$3
  mkdir -p "$work/pkg/DEBIAN" "$work/pkg/usr/share/dashmate-fixture"
  printf '%s\n' "$payload" > "$work/pkg/usr/share/dashmate-fixture/payload"
  printf 'Package: dashmate\nVersion: %s\nArchitecture: %s\nMaintainer: Test <test@example.invalid>\nDepends: gpgv\nDescription: updater integration fixture\n' "$version" "$arch" > "$work/pkg/DEBIAN/control"
  if [[ "$payload" == verified ]]; then
    sed -i '/^Depends:/s/$/, dashmate-fixture-dependency/' "$work/pkg/DEBIAN/control"
  fi
  dpkg-deb --build "$work/pkg" "$output"
}

gpg --batch --passphrase '' --quick-gen-key 'Fixture <release@example.invalid>' ed25519 cert never
primary="$(gpg --with-colons --list-keys | awk -F: '$1=="fpr" {print $10; exit}')"
gpg --batch --passphrase '' --quick-add-key "$primary" ed25519 sign never
gpg --export "$primary" > /usr/share/keyrings/dashmate-fixture.gpg
make_deb 1.0.0-1 previous "$work/previous.deb"
make_deb 1.0.1-1 verified "$work/transaction/dashmate_1.0.1-1_${arch}.deb"
make_deb 1.0.1-1 archive "$repo/dashmate_1.0.1-1_${arch}.deb"
mkdir -p "$work/dep/DEBIAN"
printf 'Package: dashmate-fixture-dependency\nVersion: 1\nArchitecture: all\nMaintainer: Test <test@example.invalid>\nDescription: dependency of the verified file\n' > "$work/dep/DEBIAN/control"
dpkg-deb --build "$work/dep" "$repo/dependency.deb"
(
  cd "$repo"
  dpkg-scanpackages . > Packages
  apt-ftparchive release . > Release
  gpg --batch --yes --clearsign -o InRelease Release
)
python3 -m http.server 8765 --bind 127.0.0.1 --directory "$repo" > "$work/http.log" 2>&1 &
server=$!
trap 'kill "$server"' EXIT
python3 - <<'PROBE'
import time
import urllib.request
for attempt in range(50):
    try:
        with urllib.request.urlopen('http://127.0.0.1:8765/InRelease', timeout=1) as response:
            assert response.status == 200
            break
    except OSError:
        if attempt == 49:
            raise
        time.sleep(.1)
PROBE
printf 'Acquire::http::Proxy::127.0.0.1 "DIRECT";\n' > /etc/apt/apt.conf.d/99fixture-local
printf 'deb [signed-by=/usr/share/keyrings/dashmate-fixture.gpg] http://127.0.0.1:8765 ./\n' > /etc/apt/sources.list.d/dashmate-fixture.list
apt-get update -qq
apt-cache policy dashmate | grep -F 'Candidate: 1.0.1-1'
dpkg -i "$work/previous.deb"
cd "$work/transaction"
deb="$PWD/dashmate_1.0.1-1_${arch}.deb"
sha256sum "dashmate_1.0.1-1_${arch}.deb" > SHA256SUMS
gpg --batch --local-user "$primary" --digest-algo SHA512 --detach-sign SHA256SUMS
/usr/bin/env -i PATH=/usr/sbin:/usr/bin:/sbin:/bin LC_ALL=C /usr/bin/gpgv --homedir "$work/verifier" \
  --keyring /usr/share/keyrings/dashmate-fixture.gpg --status-fd 1 -- SHA256SUMS.sig SHA256SUMS > "$work/status"
node --input-type=module - "$work/status" "$primary" <<'JS'
import fs from 'node:fs';
import {validStatus} from '/source/packages/dashmate/src/update/release/openpgp.js';
if (!validStatus(fs.readFileSync(process.argv[2], 'utf8'), {openpgp:[process.argv[3]]})) process.exit(1);
JS
sha256sum --strict -c SHA256SUMS
if cmp -s "$deb" "$repo/${deb##*/}"; then exit 1; fi
node --input-type=module - "$deb" <<'JS'
import {execFileSync} from 'node:child_process';
import {prepareLocalInstall} from '/source/packages/dashmate/src/update/release/localDeb.js';
const args = await prepareLocalInstall(process.argv[2], (bin, argv) => execFileSync(bin, argv, {encoding:'utf8'}));
execFileSync('/usr/bin/apt-get', args, {stdio:'inherit'});
JS
test "$(cat /usr/share/dashmate-fixture/payload)" = verified
test "$(dpkg-query -W -f='${Status} ${Version} ${Architecture}' dashmate)" = "install ok installed 1.0.1-1 $arch"
dpkg --unpack "$deb"
test "$(dpkg-query -W -f='${Status}' dashmate)" = 'install ok unpacked'
