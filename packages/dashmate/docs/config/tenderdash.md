# Tenderdash Configuration

Tenderdash is the consensus engine for Dash Platform. Its configuration is divided into several functional areas.

## Mode

Tenderdash can operate in different modes depending on the node's role in the network:

| Option | Description | Default | Example |
|--------|-------------|---------|---------|
| `platform.drive.tenderdash.mode` | Node operation mode | `validator` | `full`, `seed` |

- `validator`: A node that participates in consensus by proposing and voting on blocks
- `full`: A node that verifies all blocks and transactions but doesn't participate in consensus
- `seed`: A node that helps other nodes discover peers but doesn't store the full state

## Consensus Engine (Exploratory)

| Option | Description | Default | Example |
|--------|-------------|---------|---------|
| `platform.drive.tenderdash.engine` | Consensus engine (`tenderdash` or `embedded`) | `tenderdash` | `embedded` |

- `tenderdash` (default): Runs the separate Go Tenderdash container (`drive_tenderdash`) alongside `drive_abci`.
- `embedded`: **Exploratory.** Opt-in mode that runs the Rust consensus engine (`platform-consensus-drive`) inside the `drive_abci` container instead of starting `drive_tenderdash`. `drive_abci` takes the `drive_tenderdash` network alias and publishes the configured P2P, RPC, and metrics ports, so `rs_dapi`, `gateway`, `dashmate status`, and `dashmate doctor` reach it transparently.

Because the embedded engine is exploratory, dashmate refuses to start a masternode or validator with `engine = "embedded"` on `mainnet` or `testnet`. Full nodes on `mainnet` and `testnet`, and validators on `local` and `devnet` networks, are allowed.

The `platform-consensus-drive` image is not published by CI by default. Build it locally from the repository root (`docker build --target platform-consensus-drive -t platform-consensus-drive:local .`), enable source builds (`dashmate config set platform.drive.abci.docker.build.enabled true`), or point `platform.drive.abci.docker.image` at a custom image.

All consensus data stays in the existing `drive_tenderdash` volume (the embedded engine keeps its files in `data/engine` inside that volume). After a switch to `embedded` the engine takes over what Tenderdash stored when it starts, which takes minutes on a long chain. After a switch back to `tenderdash`, `dashmate start` runs `platform-consensus-drive export --home /tenderdash` before it starts Tenderdash. Always switch with `dashmate`: a Tenderdash that starts from its old data without that export can sign twice. The export refuses while Tenderdash could not know what the engine signed last. Switch to `embedded` again then, let the node run for a block, and switch back.

## Docker

| Option | Description | Default | Example |
|--------|-------------|---------|---------|
| `platform.drive.tenderdash.docker.image` | Docker image for Tenderdash | `dashpay/tenderdash:3.0.0-dev.1` | `dashpay/tenderdash:latest` |

Upgrade Drive and Tenderdash together. Drive uses ABCI 2.0.0 and rejects Tenderdash 2.x.
The migration to config format `5.2.0-dev.8` replaces configured Tenderdash images,
including custom ones, and clears `allowUnverified: true` while preserving an explicit `false`. If you
reapply a compatible custom image, set `allowUnverified` again if it requires an exception.

## Witness storage

Tenderdash 3 uses these settings when segregated witnesses are active.

| Option | Description | Default | Example |
|--------|-------------|---------|---------|
| `platform.drive.tenderdash.storage.sidecarPruning` | Allow Tenderdash to delete witness sidecars older than its retention window | `false` | `true` |
| `platform.drive.tenderdash.storage.sidecarRetention` | Number of latest blocks to keep witness sidecars for when pruning is enabled. Tenderdash keeps the larger of this range and the consensus retention window set by `witness_retention`. | `0` | `1200` |

### Witness trust anchor

`platform.drive.tenderdash.witnessTrustAnchor` defaults to `null`. An operator can
configure a trusted block so Tenderdash can sync that block and its proven
ancestors without downloading their witnesses.

Pass one complete JSON object to `dashmate config set platform.drive.tenderdash.witnessTrustAnchor`.
Setting a leaf such as `witnessTrustAnchor.height` on the default `null` anchor fails
validation because the remaining fields are required. The object contains positive
integers `height` and `partsTotal`, and 64-character hexadecimal strings `hash`,
`partsHash` and `stateId`. Set the whole option to `null` to disable it.

## P2P

These settings control the peer-to-peer network for Tenderdash nodes:

| Option | Description | Default | Example |
|--------|-------------|---------|---------|
| `platform.drive.tenderdash.p2p.port` | P2P port for tenderdash | `26656` | `26657` |
| `platform.drive.tenderdash.p2p.host` | Host binding for P2P | `0.0.0.0` | `127.0.0.1` |
| `platform.drive.tenderdash.p2p.persistentPeers` | Array of peers to maintain persistent connections with | `[]` | See example below |
| `platform.drive.tenderdash.p2p.seeds` | Array of seed nodes for peer discovery | `[]` | See example below |
| `platform.drive.tenderdash.p2p.witnessArchivePeers` | Array of Tenderdash 3 peers that serve historical witness sidecars, using the same `id`, `host` and `port` format as `persistentPeers` | `[]` | See peer format below |
| `platform.drive.tenderdash.p2p.allowlistOnly` | Only allow peers from `persistentPeers`, `seeds` and, on Tenderdash 3, `witnessArchivePeers` | `false` | `true` |
| `platform.drive.tenderdash.p2p.flushThrottleTimeout` | Throttle timeout for P2P data | `100ms` | `200ms` |
| `platform.drive.tenderdash.p2p.maxPacketMsgPayloadSize` | Maximum P2P message size | `10240` | `20480` |
| `platform.drive.tenderdash.p2p.sendRate` | P2P send rate limit | `5120000` | `10240000` |
| `platform.drive.tenderdash.p2p.recvRate` | P2P receive rate limit | `5120000` | `10240000` |
| `platform.drive.tenderdash.p2p.maxConnections` | Maximum P2P connections | `64` | `128` |
| `platform.drive.tenderdash.p2p.maxOutgoingConnections` | Maximum outgoing P2P connections | `30` | `60` |

Example of P2P peers configuration:
```json
{
  "persistentPeers": [
    {
      "id": "8c379d4d3b9995c712665dc9a9414dbde5b30483",
      "host": "172.16.0.10",
      "port": 26656
    }
  ],
  "seeds": [
    {
      "id": "7b1c1c5409ac7b8fd88d53f0f3c7cac3c7fdb8e5",
      "host": "seed.dash.org",
      "port": 26656
    }
  ]
}
```

These settings affect how Tenderdash nodes communicate with each other:
- Host and port settings determine the network endpoint for P2P communication
- Rate limits control bandwidth usage
- Connection limits determine network resilience and resource usage
- Seeds and persistent peers help with network discovery and stability

## RPC

These settings control the RPC interface for Tenderdash:

| Option | Description | Default | Example |
|--------|-------------|---------|---------|
| `platform.drive.tenderdash.rpc.port` | RPC port for tenderdash | `26657` | `26658` |
| `platform.drive.tenderdash.rpc.host` | Host binding for RPC | `127.0.0.1` | `0.0.0.0` |
| `platform.drive.tenderdash.rpc.maxOpenConnections` | Maximum RPC connections | `900` | `1800` |
| `platform.drive.tenderdash.rpc.timeoutBroadcastTx` | Timeout for broadcasting transactions | `0` | `30s` |

The RPC interface is used for:
- Querying blockchain state
- Submitting transactions
- Fetching network status

## Metrics and Profiling

These settings control monitoring and profiling tools:

| Option | Description | Default | Example |
|--------|-------------|---------|---------|
| `platform.drive.tenderdash.metrics.enabled` | Enable metrics | `false` | `true` |
| `platform.drive.tenderdash.metrics.host` | Host binding for metrics | `127.0.0.1` | `0.0.0.0` |
| `platform.drive.tenderdash.metrics.port` | Metrics port | `26660` | `26661` |
| `platform.drive.tenderdash.pprof.enabled` | Enable profiling server | `false` | `true` |
| `platform.drive.tenderdash.pprof.port` | Profiling server port | `6060` | `6061` |

- Metrics: Provides performance and health data in Prometheus format
- pprof: Go profiling tool for identifying performance bottlenecks

## Mempool

The mempool handles pending transactions before they are added to blocks:

| Option | Description | Default | Example |
|--------|-------------|---------|---------|
| `platform.drive.tenderdash.mempool.size` | Maximum number of transactions in mempool | `5000` | `10000` |
| `platform.drive.tenderdash.mempool.cacheSize` | Size of mempool cache | `10000` | `20000` |
| `platform.drive.tenderdash.mempool.maxTxsBytes` | Maximum total size of all transactions in mempool, in bytes | `104857600` | `209715200` |
| `platform.drive.tenderdash.mempool.timeoutCheckTx` | Timeout for checking transactions | `1s` | `2s` |
| `platform.drive.tenderdash.mempool.txEnqueueTimeout` | Timeout for enqueueing transactions | `1s` | `2s` |
| `platform.drive.tenderdash.mempool.txSendRateLimit` | Rate limit for sending transactions | `0` | `1000` |
| `platform.drive.tenderdash.mempool.txRecvRateLimit` | Rate limit for receiving transactions | `0` | `1000` |
| `platform.drive.tenderdash.mempool.maxConcurrentCheckTx` | Maximum number of concurrent tx checks | `0` | `10` |
| `platform.drive.tenderdash.mempool.ttlDuration` | Time-to-live duration for transactions | `0s` | `60s` |
| `platform.drive.tenderdash.mempool.ttlNumBlocks` | Time-to-live in number of blocks | `0` | `10` |

Dashmate renders `max-tx-bytes = 113024` in Tenderdash's `config.toml`. This leaves
1,024 bytes of headroom for peer messages above the largest transaction. Drive enforces
20,480 bytes through protocol version 15. From version 16, contract creates and updates
may take 112,000 bytes and all other transitions may take 65,535.

Verify the rendered file after restarting and before protocol version 16 activates.
A node with a smaller limit may refuse large transactions and disconnect peers relaying
them.

Dashmate renders `keep-invalid-txs-in-cache = false`, so a node checks a transaction it refused
again when the same bytes are sent again. Platform has refusals that end: a transition type that
is paused, a shielded pool that holds too few notes, an asset lock proof ahead of the node's view
of Core, a transaction that only a later protocol version allows. Before dashmate 5.2 the value
was `true`, and a node kept answering those bytes with its first refusal until it restarted or
`cacheSize` newer transactions had pushed the entry out. Transactions already in a block, failed
ones included, are still refused without a new check: Tenderdash remembers the last 10,000 apart
from this cache.

`size` and `maxTxsBytes` together are the node's budget for pending transactions: the memory
they take, the work of checking each of them again after every block, and the bytes relayed to
peers. Tenderdash admits a transaction only while both have room. The default `maxTxsBytes` is
100 MiB, the bytes of 50 full blocks. That fits 5,000 transactions of about 21 KB each,
1,600 at 65,535 bytes each or about 936 contract transitions at 112,000 bytes each.
Concurrent admissions can push the mempool slightly past either threshold because they
check against the same remaining room.

When the mempool is full, a new transaction can take the place of pending transactions that pay
a lower fee increase, and only when those take at least as many bytes as it does; room that is
still free is not counted towards it. Otherwise it is not kept. A higher fee increase therefore
makes replacement possible and does not guarantee it.

These limits are not consensus: nodes with different values agree on every block. A node with a
smaller mempool holds fewer of the pending transactions, so a transaction waits for a proposer
that holds it.

Mempool configuration example:
```json
{
  "mempool": {
    "size": 5000,
    "cacheSize": 10000,
    "maxTxsBytes": 104857600,
    "timeoutCheckTx": "1s",
    "txEnqueueTimeout": "1s",
    "txSendRateLimit": 0,
    "txRecvRateLimit": 0,
    "maxConcurrentCheckTx": 0,
    "ttlDuration": "0s",
    "ttlNumBlocks": 0
  }
}
```

## Consensus

These settings control the consensus mechanism:

| Option | Description | Default | Example |
|--------|-------------|---------|---------|
| `platform.drive.tenderdash.consensus.createEmptyBlocks` | Create blocks even without transactions | `true` | `false` |
| `platform.drive.tenderdash.consensus.createEmptyBlocksInterval` | Empty block creation interval | `0s` | `10s` |
| `platform.drive.tenderdash.consensus.peer.gossipSleepDuration` | Sleep time between gossip broadcast messages | `1s` | `2s` |
| `platform.drive.tenderdash.consensus.peer.queryMaj23SleepDuration` | Sleep time between each query for vote messages | `2s` | `4s` |
| `platform.drive.tenderdash.consensus.unsafeOverride.propose.timeout` | Timeout for block proposal phase | `3s` | `5s` |
| `platform.drive.tenderdash.consensus.unsafeOverride.propose.delta` | Delta for propose phase | `500ms` | `1s` |
| `platform.drive.tenderdash.consensus.unsafeOverride.vote.timeout` | Timeout for vote phase | `1s` | `2s` |
| `platform.drive.tenderdash.consensus.unsafeOverride.vote.delta` | Delta for vote phase | `500ms` | `1s` |

Consensus configuration example:
```json
{
  "consensus": {
    "createEmptyBlocks": true,
    "createEmptyBlocksInterval": "0s",
    "peer": {
      "gossipSleepDuration": "100ms",
      "queryMaj23SleepDuration": "2s"
    },
    "unsafeOverride": {
      "propose": {
        "timeout": "3s",
        "delta": "500ms"
      },
      "vote": {
        "timeout": "1s",
        "delta": "500ms"
      }
    }
  }
}
```

The `unsafeOverride` timeouts can be set to `null` to use default values.

## Logging

Configure how Tenderdash logs are captured and formatted:

| Option | Description | Default | Example |
|--------|-------------|---------|---------|
| `platform.drive.tenderdash.log.level` | Log verbosity level | `info` | `debug`, `trace`, `warn`, `error` |
| `platform.drive.tenderdash.log.format` | Log output format | `plain` | `json` |
| `platform.drive.tenderdash.log.path` | Path to log file (null for stdout only) | `null` | `/var/log/tenderdash.log` |

Example log configuration:
```json
{
  "log": {
    "level": "info",
    "format": "plain",
    "path": null
  }
}
```

## Node Configuration

These settings control node identity:

| Option | Description | Default | Example |
|--------|-------------|---------|---------|
| `platform.drive.tenderdash.node.id` | Node ID (derived from node key) | `null` | `"8c379d4d3b9995c712665dc9a9414dbde5b30483"` |
| `platform.drive.tenderdash.node.key` | Private key for node identity | `null` | Base64-encoded string |
| `platform.drive.tenderdash.moniker` | Human-readable node name | `null` | `"my-validator-node"` |

Node configuration is typically auto-generated during setup.

## Tenderdash Genesis Configuration

The genesis configuration defines the initial state of the blockchain:

| Option | Description | Default | Example |
|--------|-------------|---------|---------|
| `platform.drive.tenderdash.genesis.genesis_time` | Block chain start time | ISO date string | `"2023-01-01T00:00:00Z"` |
| `platform.drive.tenderdash.genesis.chain_id` | Unique chain identifier | String | `"dash-platform-testnet"` |
| `platform.drive.tenderdash.genesis.validators` | Initial validator set | Array | See advanced docs |
| `platform.drive.tenderdash.genesis.app_state` | Base64-encoded application state from the network's genesis | Generated for local and devnet if absent | See below |
| `platform.drive.tenderdash.initialProtocolVersion` | Protocol version at genesis for local and devnet | `16` on the local preset | `12` |

On local networks and devnets, dashmate preserves a supplied `genesis.app_state` exactly, even
when `initialProtocolVersion` differs. If the field is absent, dashmate encodes JSON such as
`{"version":1,"initial_protocol_version":12}` using the first available value below.

1. The configured `initialProtocolVersion`.
2. A positive safe integer from the legacy `genesis.consensus_params.version.app_version`.
3. The default for new chains, currently `16`.

Mainnet and testnet always start at protocol version 1.

When dashmate upgrades a configuration from 5.1 or earlier that does not state a version, it
pins `15` on local network nodes and devnets, and `16` on the `local` preset that new local
networks are created from. A positive legacy `app_version` is used instead where the genesis has one.
See [local networks and devnets upgraded from 5.1](../update.md#local-networks-and-devnets-upgraded-from-51).
