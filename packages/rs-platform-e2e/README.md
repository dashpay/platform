# Platform E2E

Run end-to-end checks against a running Dash Platform network. The runner uses a shared Rust SDK and verifies Platform data proofs with quorum keys from Core RPC or a trusted HTTP provider. Node status and Core RPC responses describe what the node reports. They do not carry Platform state proofs.

## Run

From the workspace root, list cases or run the offline harness tests without a network.

```sh
cargo run -p platform-e2e -- --list
cargo test -p platform-e2e
```

For a local network configured with dashmate, run `scripts/configure_e2e.sh`. It reads the local group's miner and gateway from `$DASHMATE_HOME_DIR/config.json` (default `~/.dashmate/config.json`). It writes a private `packages/rs-platform-e2e/.env` atomically, retaining existing faucet settings. Set `E2E_ENV_FILE` to write elsewhere. A file without the generated header is left alone.

```sh
cargo run -p platform-e2e -- --tier smoke --strict --deadline 600
cargo run -p platform-e2e -- core:: platform:: --skip unknown
cargo run -p platform-e2e -- --env-file /path/to/run.env --junit result.xml
```

Process variables override the file. See [.env.example](.env.example). Supply all four Core RPC settings together when using a trusted Core endpoint. Mainnet is refused. Keep remote credentials outside the checkout.

| Option | Effect |
| --- | --- |
| `FILTER ...` | Match any substring of the fully qualified name |
| `--exact`, `--skip PATTERN` | Match whole names, or exclude matching names. Repeat skips as needed |
| `--tier smoke\|full` | Select smoke or all cases (default full) |
| `--list` | Print the selection, requirements, steps and funding offline |
| `--jobs N` | Limit concurrency, overriding `DASH_E2E_JOBS` |
| `--timeout-scale F` | Multiply each timeout including its Core block allowance by a positive factor (default 1) |
| `--deadline SECS` | Cancel the entire run including setup after this many seconds |
| `--bail` | Stop scheduling after the first failure |
| `--require-all` | Count missing capabilities as failures |
| `--strict` | Require all cases and count expected failures as failures |
| `--env-file PATH` | Load an explicit file instead of the optional package `.env` |
| `--junit PATH` | Write XML with one test case per selected case and a separate error if setup fails |

Exit codes are 0 for success, 1 for a failed case, 2 for setup or reporting errors, 3 for an empty selection and 4 for cancellation or deadline expiry. In-flight cases become `TIMEOUT` on cancellation. Queued cases become `NOT RUN`. The runner never retries a failed case.

JUnit treats skips and expected failures according to the same `--require-all` and `--strict` settings as the exit code. Failure logs keep the last 200 events per case, up to 2 KiB each. The runner captures trace logs from its own code, debug logs from the SDK and DAPI client, and warnings and errors from other dependencies.

## Remote networks

Keep remote env files outside the checkout, in `$XDG_CONFIG_HOME/platform-e2e` or `~/.config/platform-e2e`, with mode `600`. For a read-only testnet run, create `testnet.env` there containing only `DASH_E2E_NETWORK=testnet`. Unset inherited faucet credentials first. Testnet uses the SDK's TLS seeds when `DASH_E2E_DAPI_ADDRESSES` is empty.

```sh
cargo run --locked -p platform-e2e -- --env-file ~/.config/platform-e2e/testnet.env platform::
yarn configure:e2e:network devnet-example ../dash-network-configs
cargo run --locked -p platform-e2e -- --env-file ~/.config/platform-e2e/devnet-example.env --tier smoke
```

The configurator needs Bash and Mike Farah's yq v4. It reads the inventory and YAML from `dash-network-configs`, including the faucet key, and prints the path to the generated file. It refuses to run in GitHub Actions or replace a file without its generated header. Keep a separate name for your hand-written read-only file if you also generate a funded file for the same network.

Generated DAPI URLs use HTTPS on port 1443 unless the YAML explicitly sets `dashmate_platform_gateway_ssl_provider: self-signed`, which enables plaintext HTTP. For a private TLS gateway use HTTPS and set `DASH_E2E_DAPI_CA_CERT` to the PEM certificate bundle path.

For a devnet without an inventory, set `DASH_E2E_NETWORK=devnet`, the short `DASH_E2E_DEVNET_NAME` and comma-separated gateway URLs in `DASH_E2E_DAPI_ADDRESSES` by hand.

Without Core RPC the runner trusts quorum keys from `https://quorums.<name>.networks.dash.org` (use `testnet` for testnet). Override the base with `DASH_E2E_QUORUMS_URL`. Funding uses confirmed outputs from `DASH_E2E_INSIGHT_URL`, for example `https://insight.testnet.networks.dash.org/insight-api`, without `/sync`. Leave this unset for reads. With Core RPC both sources default to `core-rpc`. Select them independently with `DASH_E2E_QUORUM_SOURCE=trusted-http` and `DASH_E2E_UTXO_SOURCE=insight`.

**Use one runner per key.** Writes spend real test coins and leave state behind. The runner does not return funds from test identities. Budget the declared cost below for the selected tier. Remote defaults are two concurrent cases and 150 seconds per Core block. Cases requiring fast blocks, a newer protocol or missing credentials skip. Use `--list` with the same filters to inspect declared costs offline before the run.

The `dashpay/platform-e2e` image runs the same CLI. Supply settings at runtime with Docker's `--env-file` or `-e`, or mount a private file read-only and pass its container path to the runner's `--env-file`.

## Funding

| Tier | Cases | Faucet outputs | Cost (duffs) |
| --- | ---: | ---: | ---: |
| Smoke | 15 | 11 | 68819000 |
| Full | 61 | 53 | 361744000 |

Each run splits confirmed faucet coins once and waits for the transaction to be mined. Each asset lock uses a separate output. The basic document cases and the drained-identity case share one contract. Each batch, index-only and keep-history case publishes its own contract. The cost includes a 100,000-duff funding fee, 2,000 duffs per lock and 1,000 duffs per payment. The full tier reserves two locks it never broadcasts and both funding amounts for the drained identity. Only the amount for the network's protocol version is spent. Change below 10,000 duffs goes to the fee. After confirmation the summary counts the actual fee and outputs spent, including when some slots remain unused. If setup stops before confirmation, use the printed funding transaction ID and fee to check the spend in Core.

Local setup runs `scripts/configure_e2e.sh --mint` with the network stopped to create a separate regtest faucet (50 DASH by default, configurable with `E2E_FAUCET_MINT_DASH`). Run only one process per faucet key. Without `DASH_E2E_FAUCET_PRIVATE_KEY` funded cases skip. Supply a compressed test-network WIF and optionally its matching `DASH_E2E_FAUCET_ADDRESS`. Local funding needs Core's address index.

Core cases check the transaction ID returned by DAPI and fetch a payment by ID. The stream cases check ten historical headers and a ChainLock, then use a separate subscription to observe a new block above the tip measured after replay. That subscription must also deliver a live ChainLock for a streamed header. The initial ChainLock on each connection is a snapshot and cannot satisfy this check. A filter for a fresh address must deliver its payment live with an InstantSend lock or a matching Merkle block, then again with a matching Merkle block after mining. With Core RPC the suite also compares all ten historical hashes and every valid masternode and operator key at the streamed snapshot.

The write cases cover identity creation with InstantSend and ChainLocks, top-up, credit transfer, key updates, contracts, documents and DPNS. They check invalid and reused proofs, insufficient funding and a paid unique-index refusal. The masternode identity case checks up to 20 valid entries spread across the full snapshot in ProTx hash order.

DPNS cases check each preorder and domain separately, search by prefix, resolve by name and identity record, and distinguish duplicate names from invalid parents. The DashPay contacts scenario publishes a test contract, checks contract-bound keys, updates a profile and exchanges contact requests before deleting the approval.

Contract cases check schema compatibility, history and archive fees. Document cases query by timestamp and verify replacement and deletion. On protocol 16 the batch cases check a single receipt and probe the active item limit. A node that admits pairs must prove both the merged success and a paid refusal with no partial write.

The index-only cases verify likes through covering, chained and composite queries. Only the two requests testing server refusals explicitly disable proofs. The note history case checks that deletion hides the note but retains all three revisions until erasure. These cases require protocol 15 or later.

The withdrawal scenarios require protocol 14 or later and Core blocks at most 60 seconds apart. The payout case withdraws 500,000,000 credits and checks the exact Core fee. The identity balance must fall by more than the withdrawal amount and less than twice that amount, so the processing fee must stay below the payout. The listing case makes two withdrawals of 2,000,000 credits each and queries recent updates. Both cases test document changes only after completion. The runner prints the distance to the first observed broadcast or completion. Below protocol 16 it measures from the wait snapshot and counts the withdrawal as a weak write. The two admission cases check insufficient balance and signing with an authentication key.

## Add a case

Define an async function taking `Arc<CaseContext>` and returning `anyhow::Result<()>`. Register it with `case!` in the domain's `cases()` function. New domains also go in `cases/all.rs`. Names follow `domain::should_do_something` with optional nested snake-case segments. Set the tier in the registration and declare every requirement, fixture and funding slot. Keep dependent steps in one case and call `ctx.step` in declaration order. Each case owns its mutable data.

Use proved SDK queries for Platform state. Call `permit_broadcast` before sending, inspect typed waits with `accept` and check negative cases with `submit_expecting_refusal`. A paid refusal from protocol 16 requires a verified receipt and matching outer and nested codes. The node reports the detail fields. Count older receiptless execution refusals separately. Use `HarnessError` for setup failures so a matching expected failure cannot mask them.

For a port, add the corresponding keys from [legacy-manifest.toml](legacy-manifest.toml) to `legacy`. The offline tests compare titles and skip states to the JavaScript files and check case and step names through `CURRENT_STAGE`. Live cases run only through the binary.
