#!/usr/bin/env bash
# Run inside a disposable Debian or Ubuntu container with this checkout mounted read-only at /source.
set -euo pipefail
export DEBIAN_FRONTEND=noninteractive LC_ALL=C
apt-get update -qq
apt-get install --no-install-recommends -qy gnupg gpgv dpkg-dev apt-utils ca-certificates python3 openssl
work="$(mktemp -d)"
export GNUPGHOME="$work/gpg"
install -d -m 0700 "$GNUPGHOME" "$work/transaction" "$work/verifier"
www=/var/tmp/dashmate-fixture-web
repo="$www/dashmate"
release="$repo/dists/stable"
assets="$www/dashpay/platform/releases/download/v1.0.1"
rings=/usr/lib/dashmate/release-keys
mkdir -p "$repo" "$assets" "$rings"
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
index="$release/main/binary-$arch"
mkdir -p "$index"
cp "$work/previous.deb" "$repo/"
(
  cd "$repo"
  # The stale Dash index offers only the installed dashmate version.
  # Include all versions so dpkg-scanpackages does not omit the installed one.
  dpkg-scanpackages --multiversion . | awk 'BEGIN { RS=""; ORS="\n\n" } /Package: dashmate\n/ && !/Version: 1[.]0[.]1-1/' > "$index/Packages"
  cd "$release"
  apt-ftparchive -o APT::FTPArchive::Release::Suite=stable -o APT::FTPArchive::Release::Codename=stable \
    -o APT::FTPArchive::Release::Architectures="$arch" -o APT::FTPArchive::Release::Components=main release . > Release
  gpg --batch --yes --clearsign -o InRelease Release
)
printf '127.0.0.1 apt.services.dash.org github.com\n' >> /etc/hosts
cert="$work/fixture.crt"
openssl req -x509 -newkey rsa:2048 -nodes -days 1 -subj '/CN=dashmate fixture' \
  -addext 'subjectAltName=DNS:apt.services.dash.org,DNS:github.com' -keyout "$work/tls.key" -out "$cert" 2>/dev/null
cp "$cert" /usr/local/share/ca-certificates/dashmate-fixture.crt
update-ca-certificates >/dev/null
python3 - "$www" "$cert" "$work/tls.key" <<'SERVER' >"$work/http.log" 2>&1 &
import http.server, os, ssl, sys
os.chdir(sys.argv[1])
class Handler(http.server.SimpleHTTPRequestHandler):
    protocol_version = 'HTTP/1.1'

class Server(http.server.ThreadingHTTPServer):
    def shutdown_request(self, request):
        try:
            request.settimeout(2)
            request.unwrap().close()
        except OSError:
            request.close()

server = Server(('127.0.0.1', 443), Handler)
tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
tls.load_cert_chain(*sys.argv[2:])
server.socket = tls.wrap_socket(server.socket, server_side=True)
server.serve_forever()
SERVER
server=$!
trap 'result=$?; if [ "$result" -ne 0 ]; then cat "$work/http.log" >&2; fi; kill "$server" || true' EXIT
python3 - <<'READY'
import http.client, time
for attempt in range(50):
    try:
        connection = http.client.HTTPSConnection('apt.services.dash.org', timeout=2)
        connection.request('GET', '/dashmate/dists/stable/InRelease')
        assert connection.getresponse().status == 200
        break
    except OSError:
        if attempt == 49:
            raise
        time.sleep(0.1)
READY
printf 'Acquire::https::Proxy::apt.services.dash.org "DIRECT";\nAcquire::https::Proxy::github.com "DIRECT";\n' > /etc/apt/apt.conf.d/99fixture-local
printf 'Types: deb\nURIs: https://apt.services.dash.org/dashmate\nSuites: stable\nComponents: main\nSigned-By: /usr/share/keyrings/dashmate-fixture.gpg\n' > /etc/apt/sources.list.d/renamed.sources
cp /source/packages/dashmate/deb/dashmate.pref /etc/apt/preferences.d/
apt-get -o Dir::Etc::sourcelist=/etc/apt/sources.list.d/renamed.sources -o Dir::Etc::sourceparts=- -o APT::Get::List-Cleanup=0 update
apt-cache policy dashmate | grep -F 'Candidate: 1.0.0-1'
# The host's normal archive supplies dependencies and a competing copy of dashmate.
# dashmate.pref excludes dependencies from Dash's own repository.
vendor="$www/vendor"
mkdir "$vendor"
cp "$repo/dependency.deb" "$repo/dashmate_1.0.1-1_${arch}.deb" "$vendor/"
(
  cd "$vendor"
  dpkg-scanpackages . > Packages
  apt-ftparchive release . > Release
  gpg --batch --yes --clearsign -o InRelease Release
)
printf 'deb [signed-by=/usr/share/keyrings/dashmate-fixture.gpg] https://github.com/vendor ./\n' > /etc/apt/sources.list.d/vendor.list
apt-get -o Dir::Etc::sourcelist=/etc/apt/sources.list.d/vendor.list -o Dir::Etc::sourceparts=- -o APT::Get::List-Cleanup=0 update
apt-cache policy dashmate | grep -F 'Candidate: 1.0.1-1'
apt-cache policy dashmate-fixture-dependency | grep -F 'Candidate: 1'
dpkg -i "$work/previous.deb"
deb="$assets/dashmate_1.0.1-1_${arch}.deb"
cp "$work/transaction/${deb##*/}" "$deb"
(cd "$assets" && sha256sum "${deb##*/}" > SHA256SUMS)
printf '<link href="https://github.com/dashpay/platform/releases/tag/v1.0.1"/>\n' > "$www/dashpay/platform/releases.atom"
gpg --batch --passphrase '' --quick-gen-key 'Second <second@example.invalid>' ed25519 sign never
second="$(gpg --with-colons --list-keys second@example.invalid | awk -F: '$1=="fpr" {print $10; exit}')"
primaries=("$primary" "$second")
for i in 0 1; do
  gpg --export "${primaries[$i]}" > "$rings/signer-$i.gpg"
  gpg --batch --local-user "${primaries[$i]}" --digest-algo SHA512 --armor --detach-sign \
    -o "$assets/SHA256SUMS.signer-$i.asc" "$assets/SHA256SUMS"
done
project="$work/project"
mkdir -p "$project/packages/dashmate/node_modules" "$project/scripts/release"
cp -R /source/packages/dashmate/src "$project/packages/dashmate/"
printf '{"type":"module","version":"1.0.0"}\n' > "$project/packages/dashmate/package.json"
(
  cd "$work"
  apt-get download node-semver node-lru-cache node-yallist
  for archive in node-*.deb; do dpkg-deb -x "$archive" "$work/js"; done
  cp -R "$work/js/usr/share/nodejs/." "$project/packages/dashmate/node_modules/"
)
cp /source/scripts/release/test_dashmate_transaction.mjs "$project/scripts/release/"
NODE_EXTRA_CA_CERTS="$cert" node "$project/scripts/release/test_dashmate_transaction.mjs" \
  "$work" "$assets" "$release" "$work/previous.deb" "$primary" "$second"
