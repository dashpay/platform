# Tenderdash bootstrap seeds

Dashmate's mainnet and testnet defaults use `configs/defaults/tenderdash-seeds.json`.
Generate it from the public quorum list servers; do not edit seed addresses by hand:

- `https://quorums.mainnet.networks.dash.org/masternodes`
- `https://quorums.testnet.networks.dash.org/masternodes`

## Releases

`yarn release` refreshes both networks after bumping the package version. To retry:

```sh
git fetch --no-tags origin 'refs/tags/v*:refs/tags/v*'
node packages/dashmate/scripts/generate-tenderdash-seeds.js
node packages/dashmate/scripts/generate-tenderdash-seeds.js --check
```

Both servers must deploy the bootstrap metadata API from
[dashpay/quorum-list-server#14](https://github.com/dashpay/quorum-list-server/pull/14).
It supplies `lastUpdated` in Unix seconds, `platformNodeID`, and registered P2P
endpoints. Generation rejects missing metadata, caches older than 30 minutes,
HTTP errors, redirects, and requests exceeding 15 seconds. Neither snapshot is
replaced unless both networks succeed. There is no Core RPC override.

### Quorum-server outage

If a server is down or its cache is older than 30 minutes when a release must go
out, an operator can explicitly carry the last validated snapshot forward:

```sh
REUSE_TENDERDASH_SEEDS=1 yarn release ...
# or, by hand:
node packages/dashmate/scripts/generate-tenderdash-seeds.js --reuse-snapshot
```

Reuse never contacts the servers and never rewrites peers, `source`,
`lastUpdated`, or `previousSeedSetHashes`; it only sets the snapshot's top-level
`version` to the new package version, which the publishing check compares. The
committed snapshot must still pass that same check, including the 30-day age
limit, so a snapshot too old to publish is also too old to reuse. The script
prints a warning with the date the reused data was generated and the last date
the release can still be published; after that, publishing fails and the
snapshot has to be regenerated from a working server. Reuse is a manual choice
and is never selected automatically.

The generator samples up to 20 enabled, version-checked evonodes using fresh
cryptographic randomness after reading the registry. Each identity gets one
chance regardless of duplicate entries or extra endpoints; selected hosts are
unique. It sorts only the selected output, so low node IDs receive no preference.
It uses registered `addresses.platform_p2p` IPv4 endpoints, or `address` plus
`platformP2PPort` when the server supplies the legacy address format. It never
guesses ports and requires at least five eligible peers per network.

Commit the generated snapshot with the release. The NPM publishing workflow validates
its source URL, package version, peers, and timestamp offline, rejecting data over
30 days old. Publishing never regenerates tagged data; ordinary builds and
tests need no live server.

## Existing installations

Generation adds the previous full stock set's fingerprint and carries existing
fingerprints forward. It also adds the stock set of every local `v*` release tag:
a release cut from another branch (a 5.1 patch while 5.2 is in development) is
otherwise unknown here, and Dashmate would take its nodes' stock seeds for custom
ones. `yarn release` fetches the tags first. Reusing a snapshot adds nothing.

On load, Dashmate restores the full current defaults if the stored list matches
a historical stock set. For stock lists with only the local node's own entry
omitted, the stored fingerprints cover the 5.1.0 release list only. They let
Dashmate recover that list after the node's entry was dropped by the seed refresh
bug or removed by hand to work around it
([#6307](https://github.com/dashpay/platform/issues/6307)), also once later
snapshots replace it. The 5.1.0 prereleases are deliberately not covered.

Dashmate also checks the current defaults for an omitted local entry. The
omitted entry must match the saved node ID or the ID derived from its key.
Custom lists and other partial lists remain unchanged. Keep this history so
upgrades can skip releases.

Dashmate stores all default peers so seed updates continue after a node ID or
key change. When rendering `bootstrap-peers`, Dashmate omits the local node from
both default and custom lists.

Updates render and save under the configuration lock; failed rendering leaves the
old configuration on disk for retry. Installed nodes receive refreshed seeds when
they upgrade Dashmate. Operators can still configure their own seeds.

The HTTPS quorum server is trusted for registry data and freshness. A successful
DAPI version check does not guarantee a working Tenderdash P2P connection.
