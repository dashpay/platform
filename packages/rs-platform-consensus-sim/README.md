# Scoring the consensus engine

`platform-consensus` implements Tenderdash's consensus protocol in Rust. It is exploratory: no node uses it. This crate
measures how closely it matches Tenderdash v3.0.0-dev.1. None of these scores may drop without a reason.

**History:** the fraction of a network's heights where the engine reaches Tenderdash's verdict and the same digests: the
header, part set and state ID, the data, evidence, results and last commit hashes, the current and next validator set
and consensus parameter hashes, the hashes the quorum signed, and the proposer of the round.

**Rejection:** the fraction of damaged blocks, commits and application answers Tenderdash refuses that the engine also
refuses, with no false rejections.

**Decoding:** the fraction of oddly encoded messages, such as with fields twice, in parts or with needless bytes, that the
engine reads as Tenderdash's own code does, or refuses as it does. One block that the two read differently would part them.

**Steps:** the fraction of made-up runs in which the engine's state machine and Tenderdash's do the same after every
input: the requests to the application, the signer and the stores, the messages and timeouts, the events for
subscribers, and the state with all its votes. The runs mix what an honest network sends with forged and damaged
messages, votes for several blocks, refused proposals, new validators and parameters, and silent proposers. With
`--edges` they are about what chains seldom have: timeouts and clock parameters from a nanosecond to years, and unset
ones; block times within a nanosecond of the earliest and the latest a proposal may have; rounds hundreds ahead; and
parameter updates that take the consensus version up or back, change the threshold, leave a group out, or are invalid.

**Logs:** the fraction of heights that a released Tenderdash node followed, on a real network, and that the engine's state
machine decides alike when it gets the messages and timeouts of that node's write-ahead log one by one: the same block in
the same round, by the same steps.

**Networks:** the fraction of simulated networks that keep their promises: no two nodes decide different blocks, no
honest validator signs two things at one position, a node that comes back from a crash is where its log leads, and the
network goes on once the faults end. A run crashes nodes at any call or write, forgets what they had not synced, loses
their logs, splits the network, silences proposers and has validators vote twice. This needs no Tenderdash.

**Mixed networks:** a network of Tenderdash v3.0.0-dev.1 and engine validators that talk over real connections finalizes the
same blocks while each of them is killed and comes back. Tenderdash is the released program; both kinds of nodes run the
same simulated application, Tenderdash over its socket protocol. Tenderdash takes as few transactions a second from a
peer as dashmate lets it, and `--flood` counts how many of those given to an engine at once get into blocks.

**Moves:** networks whose nodes go from Tenderdash to the engine and back, all at once or one by one, stopped or killed,
end with the same blocks on every node and no validator that signed two things at one position, by Tenderdash's logs and
what the engine asked its signer for. Tenderdash is the released program, with the application of its end-to-end tests.

**End-to-end networks:** the tests of Tenderdash's own end-to-end networks that pass when the engine runs in some or all
of their nodes, next to those that pass with Tenderdash alone. The networks run in Docker with Tenderdash's test
application, restart, kill, pause and disconnect nodes, change validators, and start nodes from snapshots.

**RPC:** the share of calls to a Tenderdash node that the engine answers with the same JSON.

## Running it

The oracle is a Go program, because it calls Tenderdash's own packages. Build it in a Tenderdash v3.0.0-dev.1 checkout
whose BLS library is built (`make build-bls`):

```bash
packages/rs-platform-consensus-sim/oracle/build.sh ~/tenderdash /tmp/rce-oracle
```

Dump the history of a full node that synced from genesis with state sync off. Use a copy of its home: LevelDB writes
when it opens a database.

```bash
/tmp/rce-oracle -home ~/tenderdash-home-copy -out /tmp/corpus/testnet
```

Then score:

```bash
cargo run --release -p platform-consensus-sim --bin score -- /tmp/corpus/testnet --tip "$TIP_HEIGHT"
cargo run --release -p platform-consensus-sim --bin reject -- /tmp/corpus/testnet --oracle /tmp/rce-oracle
cargo run --release -p platform-consensus-sim --bin steps -- --oracle /tmp/rce-oracle --runs 1000
cargo run --release -p platform-consensus-sim --bin steps -- --oracle /tmp/rce-oracle --runs 1000 --edges
cargo run --release -p platform-consensus-sim --bin decode -- /tmp/corpus/testnet | /tmp/rce-oracle decode
cargo run --release -p platform-consensus-sim --bin simulate -- --runs 1000
cargo run --release -p platform-consensus-sim --bin mixed -- --tenderdash "$(which tenderdash)" --directory /tmp/mixed
cargo run --release -p platform-consensus-sim --bin mixed -- --tenderdash "$(which tenderdash)" --directory /tmp/flood \
  --tenderdash-validators 5 --others 1 --restarts 0 --flood 400
```

`moves` runs the engine's program and Tenderdash's test application, which is built with
`go build -o /tmp/e2e-app ./test/e2e/node` in Tenderdash's checkout:

```bash
cargo build --release -p platform-consensus-cli
cargo run --release -p platform-consensus-sim --bin moves -- --tenderdash "$(which tenderdash)" --app /tmp/e2e-app \
  --engine target/release/platform-consensus --directory /tmp/moves --validators 4 --kill
```

`wal` takes the log of a node that follows a chain, from a copy of its home, and a dump that begins a little before the
log does:

```bash
/tmp/rce-oracle -home ~/tenderdash-home-copy -out /tmp/corpus/newest -from "$HEIGHT"
cargo run --release -p platform-consensus-sim --bin wal -- /tmp/corpus/newest ~/tenderdash-home-copy/data/cs.wal
```

`oracle/build.sh` patches the checkout for `steps`: the clock, the timers and three goroutines of the consensus package
give way to the driver in `oracle/consensus`. A run is named by its seed, so a difference can be looked at again. The
runs of `simulate` are too.

`reject` signs its cases with keys of its own, so that a damaged field reaches the check meant for it instead of failing
at the quorum's signature. `--verbose` prints both implementations' reasons side by side.

The tests need neither the oracle nor a network: `tests/fixtures` holds testnet's first blocks, the digests Tenderdash
computed for them, its verdicts on damaged copies, and digests of what its state machine did in a few runs of `steps`.

`e2e/run.sh` builds an image in which Tenderdash gives way to the engine, and starts Tenderdash's runner. Build
Tenderdash's image, runner and tests first, with `make docker runner tests` in its `test/e2e`:

```bash
packages/rs-platform-consensus-sim/e2e/run.sh ~/tenderdash dashcore
packages/rs-platform-consensus-sim/e2e/run.sh ~/tenderdash dashcore 'validator0[24]|seed01'
```

`rpc serve` answers calls from a dumped history, and `rpc compare` asks two servers the same questions:

```bash
cargo run --release -p platform-consensus-sim --bin rpc -- serve /tmp/corpus/testnet --listen 127.0.0.1:24999
cargo run --release -p platform-consensus-sim --bin rpc -- compare --help
```

## Moving to a newer Tenderdash

Tenderdash goes on changing, and these scores say where the engine has to follow:

1. Read the changes since the version named above, `git log --oneline v3.0.0-dev.1..NEW`. What touches `internal/consensus`,
   `internal/state`, `types`, `internal/blocksync`, `internal/statesync`, `internal/p2p`, `internal/evidence` or
   `internal/mempool` can matter.
2. Take the new messages: `packages/rs-platform-consensus/proto/update.py NEW-CHECKOUT`. New fields show up as compile
   errors, or in `steps` as messages that only one side can read.
3. Build the oracle in a checkout of the new version. When `step.patch` does not apply, the code it stands in for changed.
4. Run `steps`, also with `--decode`, over thousands of seeds, and `reject`. Teach the generator in `src/steps` what is
   new, or the runs never get there. Each difference names its seed and the first input after which the two part.
5. Run the mixed and the end-to-end networks, which cover what the state machine does not: gossip, sync and recovery.
6. Record the fixtures of the tests again, as their headers say, and change the version here, in `VERSION` of
   `platform-consensus-cli` and in `oracle/build.sh`.
