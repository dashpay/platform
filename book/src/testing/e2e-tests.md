# End-to-end tests

`platform-test-suite` is a Rust executable that drives a running Dash Platform network
through the Rust SDK. Use it to check what a client can observe across Core,
Tenderdash, DAPI and Drive. The SDK verifies Platform state proofs using quorum
keys from Core RPC or a trusted provider. Node status and Core RPC answers are
observations from a node.

## Where a test belongs

| Change | Coverage |
| --- | --- |
| Consensus, fees or state changes | Write a Drive unit or strategy test in process. |
| Network-visible transition or query | Keep the in-process tests and add one successful end-to-end case. Add a refusal when the error crosses a component boundary, such as DAPI error mapping. |
| Behavior that depends on real blocks, quorum signatures, DAPI streams or timing | Add a case here. |
| WASM, FFI, Swift or Kotlin binding | Test the binding in its own package. This runner calls the Rust SDK directly. |

## Choosing and running cases

Run these commands from the repository root. Listing and testing the harness
work offline. Use `--list` with the same filters as the intended run to see
requirements, steps, funding slots and cost before spending test coins.

```sh
cargo test -p platform-test-suite
yarn test:suite --list
yarn test:suite --tier smoke --list
```

The **smoke** tier covers 15 basic reads and writes. CI selects it on relevant
pull requests and gives the runner ten minutes. **Full** is the default and
includes smoke, for 61 cases in total. CI gives the full tier 70 minutes on
nightly and manual runs, and on pull requests that set a new platform version or
carry the `full-ci` label. Both jobs use `--strict`. The deadlines include the
runner's preflight checks and funding. The network starts before the clock runs.

Run the Platform Test Suite separately from `yarn test`. The recursive JS tests include
dashmate tests that build images and start local and testnet nodes in Docker.

For a fresh local development network, `yarn setup` builds the packages and
configures the network, including a separate regtest faucet. Start it with
`yarn start`. To refresh an existing setup, `scripts/configure_e2e.sh` reads
the local miner and DAPI gateway in the dashmate configuration and preserves
the faucet in `packages/rs-test-suite/.env`. Use `--mint` only when
provisioning a local faucet with the network stopped. The default mint is
50 DASH, adjustable with `E2E_FAUCET_MINT_DASH`.

```sh
yarn test:suite --tier smoke --strict --deadline 600
yarn test:suite --strict --junit logs/platform-test-suite.xml
yarn test:suite core:: platform:: --skip unknown
yarn test:suite --exact contracts::should_update_a_data_contract_and_keep_its_history
```

Filters match any substring of a case name. Repeat `--skip` to exclude matches.
`--bail` stops scheduling after a failure. A missing capability skips the case
unless `--require-all` or `--strict` is set. Strict mode also fails on expected
failures. A selection matching nothing exits with code 3.

## Remote networks and configuration

Keep remote files outside the checkout with permissions `0600`. For read-only
testnet use a file containing only `DASH_E2E_NETWORK=testnet` and clear any
inherited faucet credentials. Process variables override the selected file.
For a funded run, `yarn configure:tests:network` reads the inventory and YAML
in a network configuration checkout using Bash and yq v4. It prints the file
path under `$XDG_CONFIG_HOME/platform-e2e` (default `~/.config/platform-e2e`).
It refuses to run in GitHub Actions.

```sh
yarn test:suite --env-file ~/.config/platform-e2e/testnet.env platform::
yarn configure:tests:network devnet-example ../dash-network-configs
yarn test:suite --env-file ~/.config/platform-e2e/devnet-example.env --tier smoke
```

The `dashpay/platform-test-suite` image accepts the same runner arguments. Supply
configuration at runtime. For `--env-file`, mount the file read-only and pass
the path visible inside the container.

All keys in the table have the prefix `DASH_E2E_`.

| Key suffix | Meaning |
| --- | --- |
| `NETWORK`, `DEVNET_NAME` | Choose `regtest`, `devnet` or `testnet`. Supply the short name for a named devnet. Mainnet is refused. |
| `DAPI_ADDRESSES`, `DAPI_CA_CERT` | Comma-separated URLs and an optional PEM path for private TLS. Testnet can use SDK seeds. |
| `CORE_BLOCK_SECONDS` | Expected block interval, used to budget waits. Defaults to 60 locally and 150 remotely. Withdrawal scenarios require at most 60. |
| `CORE_RPC_HOST`, `CORE_RPC_PORT`, `CORE_RPC_USER`, `CORE_RPC_PASSWORD` | Supply all four for a trusted Core node. Local funding needs its address index. |
| `QUORUM_SOURCE`, `QUORUMS_URL` | Use `core-rpc` or `trusted-http`. The HTTP default is `https://quorums.<name>.networks.dash.org`. |
| `UTXO_SOURCE`, `INSIGHT_URL` | Use `core-rpc` or `insight`. Set the Insight API base without the trailing `/sync` for remote funding. Both sources default to Core RPC when configured. |
| `FAUCET_PRIVATE_KEY`, `FAUCET_ADDRESS` | Compressed test-network WIF and optional matching address. The runner derives the address when omitted. |
| `JOBS` | Parallel cases, four locally and two remotely by default. Override with `--jobs`. |

## Adding a case

1. Define an async function taking `Arc<CaseContext>` and returning
   `anyhow::Result<()>` in `packages/rs-test-suite/src/cases`. Register it in
   the domain's `cases()`, for example
   `case!("core::should_return_blockchain_status", Smoke, status)`.
   Include new domains in `cases/all.rs` and the runner's registry test.
2. Choose a tier and declare requirements, fixtures, funding, timeouts and the
   number of Core blocks to allow. Keep dependent actions in one case. Declare
   their names in `steps` and call `ctx.step` in order. Each case owns its
   mutable state. A missing step fails the case.
3. Declare funding in duffs with `Funding::AssetLock`,
   `Funding::UnbroadcastAssetLock` or `Funding::Payment`. Include
   `Requirement::Faucet` for any funding or shared fixture. A run splits
   confirmed coins once and waits for confirmation. Each use gets a separate
   output. The budget includes a 100,000-duff split fee, 2,000 per lock and
   1,000 per payment. Only one runner may use a key at a time. Writes leave
   state behind and funds in test identities are not returned.
4. Use proved reads for Platform state and the checks below for every write.
   Update the registry counts and funding table in the crate README. Run the
   offline tests, inspect `--list`, then run the new case against the intended
   network. Record which protocol and capabilities were exercised.

## Checking writes and refusals

Call `permit_broadcast` before submission. For each successful write, obtain
its own typed wait result and call `ctx.accept` with the matching `WriteKind`.
At protocol 16 and above, the proof must establish execution through state or a
verified receipt. At earlier versions, an affected-state proof counts as a
weak write only for top-up, credit transfer, withdrawal, contract update,
index-only create or delete, and document erase. Check the lifecycle after an
erase because the prior delete already made the document absent by ID.

For a negative case, build the transition with DPP and use
`submit_expecting_refusal` so that the network evaluates it. Pin the stage
and consensus code. Check the cause as well when several rules share a code.
A timeout, transport failure or local validation error cannot satisfy the test.

| Stage | Required evidence |
| --- | --- |
| `Admission` | CheckTx rejects the broadcast with a consensus error. This is the node's answer. A successful broadcast fails this expectation even if a later wait reports the right code. |
| `PaidExecution` | Broadcast succeeds. From protocol 16 a strict wait must prove paid inclusion and the receipt code must match the nested cause. Message text, item index and detail fields remain node-reported. Older protocols count a receiptless refusal separately. |
| `UnpaidExecution` | Broadcast succeeds and the affected-state wait reports a refusal. Prove no charge by comparing the private payer's proved balance before submission and at a higher height after refusal. A wait alone cannot establish this. |

When a case fails, distinguish a harness error or an insufficient declaration
from a product defect. Fix the harness or budget where appropriate. For a
confirmed product defect keep the assertion, file an issue and record its
reference, failing step and exact fingerprint in `expected_failure`. A different
failure, a setup error, timeout, panic or unexpected pass fails the run.
Remove the expectation when the issue is fixed.

## What replaced the JavaScript suite

The former JavaScript package, `packages/platform-test-suite`, had 126 Mocha declarations. Of 109
active tests, 93 moved to Rust cases or steps, three client checks became
network checks, two already had equivalent coverage and 11 were dropped.
Six of 13 skipped tests gained coverage. Seven skipped and four pending
declarations were left out. The tables preserve the order within each file.
A name after a case identifies the step that carries the assertion.

Browser runs of protocol flows ended. Local Rust cases use plaintext HTTP/2.
The WASM SDK functional tests still use Chrome, TLS and gRPC-web, but the
browser streaming check is gone. The five wallet tests used wallet-lib
state. The Rust stream tests instead check live and historical transaction
delivery and masternode snapshots. The five verifier adapter tests concerned
the suite's copy of the JavaScript adapter. The benchmark suite still uses
its own copy. The incomplete withdrawal delete raced the
payout, which could complete before execution. Drive can fix each stored
status and exercise the delete and replace bindings deterministically. The
JavaScript suite itself dropped that test before it was retired; the counts and
tables here are from before that.

### `functional/platform/Identity.spec.js`

| # | JavaScript declaration | Outcome | Rust case and steps or reason |
| --- | --- | --- | --- |
| 1 | should create an identity | ported | `identities::should_create_an_identity_from_an_instant_asset_lock` |
| 2 | should fail to create an identity if asset lock amount is less than minimal | ported | `identities::should_refuse_an_identity_funded_below_the_minimum` |
| 3 | should fail to create an identity if instantLock is not valid | ported | `identities::should_refuse_an_identity_whose_instant_lock_signature_is_invalid` |
| 4 | should fail to create an identity with already used asset lock output | ported | `identities::should_refuse_an_identity_create_reusing_a_spent_asset_lock` |
| 5 | should not be able to create an identity without key proof | ported | `identities::should_refuse_an_identity_whose_key_has_no_proof_of_possession` |
| 6 | should be able to get newly created identity | ported | `identities::should_create_an_identity_from_an_instant_asset_lock` → fetch by id |
| 7 | should be able to get newly created identity by it's public key | ported | `identities::should_create_an_identity_from_an_instant_asset_lock` → fetch by public key hash |
| 8 | should create identity using chainLock | ported | `identities::should_create_an_identity_from_a_chain_asset_lock` |
| 9 | should be able to get newly created identity | ported | `identities::should_create_an_identity_from_a_chain_asset_lock` → fetch by id |
| 10 | should fail to create more documents if there are no more credits | ported | `identities::should_let_a_drained_identity_pay_again_after_a_top_up` → refuse while drained |
| 11 | should fail top-up if instant lock is not valid | ported | `identities::should_refuse_a_top_up_whose_instant_lock_signature_is_invalid` |
| 12 | should be able to top-up credit balance | ported | `identities::should_top_up_an_identity` |
| 13 | should be able to create more documents after the top-up | ported | `identities::should_let_a_drained_identity_pay_again_after_a_top_up` → accept after top-up |
| 14 | should fail to top up an identity with already used asset lock output | ported | `identities::should_refuse_a_top_up_reusing_a_spent_asset_lock` |
| 15 | should be able to transfer credits from one identity to another | ported | `identities::should_transfer_credits_between_identities` |
| 16 | should not be able to transfer more credits then have | ported | `identities::should_refuse_a_credit_transfer_above_the_balance` |
| 17 | should be able to add public key to the identity | ported | `identities::should_add_and_disable_identity_keys` → add |
| 18 | should be able to disable public key of the identity | ported | `identities::should_add_and_disable_identity_keys` → disable |
| 19 | should receive masternode identities | ported | `identities::should_find_the_identities_of_masternodes` |

### `functional/platform/DataContract.spec.js`

| # | JavaScript declaration | Outcome | Rust case and steps or reason |
| --- | --- | --- | --- |
| 1 | should fail to create new data contract with unknown owner | ported | `contracts::should_refuse_a_contract_whose_owner_is_unknown` |
| 2 | should expose validation error when document property positions are not contiguous | ported | `contracts::should_refuse_a_contract_with_non_contiguous_property_positions` |
| 3 | should create new data contract with previously created identity as an owner | ported | `contracts::should_publish_and_fetch_a_data_contract` → publish |
| 4 | should be able to get newly created data contract | ported | `contracts::should_publish_and_fetch_a_data_contract` → fetch and compare |
| 5 | should not be able to update an existing data contract if version is incorrect | ported | `contracts::should_update_a_data_contract_and_keep_its_history` → refuse a skipped version |
| 6 | should charge archive fees on a paid contract update refusal near 100 kB | ported | `contracts::should_charge_archive_fees_for_a_refused_contract_update` |
| 7 | should not be able to update an existing data contract if schema is not backward compatible | ported | `contracts::should_update_a_data_contract_and_keep_its_history` → refuse an incompatible schema |
| 8 | should be able to update an existing data contract | ported | `contracts::should_update_a_data_contract_and_keep_its_history` → update, use the new document type, read both versions from history |

### `functional/platform/Document.spec.js`

| # | JavaScript declaration | Outcome | Rust case and steps or reason |
| --- | --- | --- | --- |
| 1 | should fail to create new document with an unknown type | ported | `documents::should_refuse_a_document_of_an_unknown_type` |
| 2 | should fail to create a new document with an unknown owner | replaced | `documents::should_refuse_a_document_whose_owner_is_unknown` |
| 3 | should fail to create a document that violates unique index constraint | ported | `documents::should_refuse_a_document_that_violates_a_unique_index` |
| 4 | should be able to create new document | ported | `documents::should_create_and_fetch_a_document` → create |
| 5 | should fetch created document | ported | `documents::should_create_and_fetch_a_document` → fetch by id |
| 6 | should be able to fetch created document by created timestamp | ported | `documents::should_query_replace_and_delete_a_document` → query by $createdAt |
| 7 | should be able to update document | ported | `documents::should_query_replace_and_delete_a_document` → replace |
| 8 | should be able to prove that a document was updated | skipped → not carried | the replace step's result is already proof-verified |
| 9 | should be able to delete a document | ported | `documents::should_query_replace_and_delete_a_document` → delete |

### `functional/platform/AtomicBatch.spec.js`

| # | JavaScript declaration | Outcome | Rust case and steps or reason |
| --- | --- | --- | --- |
| 1 | should submit a single item and verify its Wait V1 receipt | ported | `documents::should_prove_a_single_item_batch_with_its_receipt` |
| 2 | should enforce the active cap or verify a merged success and atomic paid refusal | ported | `documents::should_enforce_the_batch_cap_or_apply_a_batch_atomically` |

### `functional/platform/IndexOnlyDocument.spec.js`

| # | JavaScript declaration | Outcome | Rust case and steps or reason |
| --- | --- | --- | --- |
| 1 | should register a data contract with an indexOnly document type | ported | `documents::index_only::should_keep_likes_as_index_entries_that_agree_with_their_post` → publish |
| 2 | should fail to create a like that refers to a nonexistent post | ported | `documents::index_only::should_keep_likes_as_index_entries_that_agree_with_their_post` → refuse a like of a missing post |
| 3 | should fail to create a like whose hashtag disagrees with its post | ported | `documents::index_only::should_keep_likes_as_index_entries_that_agree_with_their_post` → refuse a like whose hashtag disagrees |
| 4 | should create a like that agrees with its post | ported | `documents::index_only::should_keep_likes_as_index_entries_that_agree_with_their_post` → create a like |
| 5 | should fail to create an identical like by the same identity | ported | `documents::index_only::should_keep_likes_as_index_entries_that_agree_with_their_post` → refuse a duplicate like |
| 6 | should synthesize likes from index entries when queried through a covering index | ported | `documents::index_only::should_keep_likes_as_index_entries_that_agree_with_their_post` → read the like through the covering index |
| 7 | should fetch liked posts through a chained query with verified proofs | ported | `documents::index_only::should_keep_likes_as_index_entries_that_agree_with_their_post` → chained query |
| 8 | should fetch a feed page with its like counts and my likes through a composite query | ported | `documents::index_only::should_keep_likes_as_index_entries_that_agree_with_their_post` → composite query |
| 9 | should fail to query a subset-index projection without proofs | ported | `documents::index_only::should_keep_likes_as_index_entries_that_agree_with_their_post` → refuse an unproved subset projection |
| 10 | should fail to fetch an indexOnly document by id | ported | `documents::index_only::should_keep_likes_as_index_entries_that_agree_with_their_post` → refuse a fetch by id |
| 11 | should delete a like by its values | ported | `documents::index_only::should_keep_likes_as_index_entries_that_agree_with_their_post` → delete by values |
| 12 | should allow a second identity to like the same post but not to delete another identity's like | ported | `documents::index_only::should_keep_likes_as_index_entries_that_agree_with_their_post` → second identity |
| 13 | should create an untagged post and an untagged like under the absence agreement | ported | `documents::index_only::should_apply_the_absence_agreement_to_untagged_likes` → create untagged post and like |
| 14 | should refuse a hashtag-less like on a tagged post | ported | `documents::index_only::should_apply_the_absence_agreement_to_untagged_likes` → refuse an untagged like of a tagged post |
| 15 | should refuse a tagged like on an untagged post | ported | `documents::index_only::should_apply_the_absence_agreement_to_untagged_likes` → refuse a tagged like of an untagged post |
| 16 | should keep untagged likes out of the hashtag index | ported | `documents::index_only::should_apply_the_absence_agreement_to_untagged_likes` → untagged like is not in the hashtag index |
| 17 | should delete an untagged like by its values | ported | `documents::index_only::should_apply_the_absence_agreement_to_untagged_likes` → delete untagged like |

### `functional/platform/KeepHistoryDocument.spec.js`

| # | JavaScript declaration | Outcome | Rust case and steps or reason |
| --- | --- | --- | --- |
| 1 | should register a contract whose notes keep history and may be erased | ported | `documents::keep_history::should_keep_delete_and_erase_the_revisions_of_a_note` → publish |
| 2 | should keep every revision of a note that is edited | ported | `documents::keep_history::should_keep_delete_and_erase_the_revisions_of_a_note` → three revisions, lifecycle ACTIVE |
| 3 | should hide a deleted note while keeping its revisions readable | ported | `documents::keep_history::should_keep_delete_and_erase_the_revisions_of_a_note` → delete, lifecycle DELETED, 3 revisions |
| 4 | should refuse to delete the same note twice | ported | `documents::keep_history::should_keep_delete_and_erase_the_revisions_of_a_note` → refuse a second delete |
| 5 | should erase the retained revisions of a deleted note | ported | `documents::keep_history::should_keep_delete_and_erase_the_revisions_of_a_note` → erase, lifecycle ABSENT |
| 6 | should refuse to erase a note that has already been erased | ported | `documents::keep_history::should_keep_delete_and_erase_the_revisions_of_a_note` → refuse a second erase |

### `functional/platform/proofs.spec.js`

| # | JavaScript declaration | Outcome | Rust case and steps or reason |
| --- | --- | --- | --- |
| 1 | should be able to get and verify proof that data contract exists with getIdentity | covered | `dpns::should_fetch_the_dpns_contract` |
| 2 | should be able to verify proof that data contract does not exist | skipped → ported | `contracts::should_prove_an_unknown_data_contract_is_absent` |
| 3 | should be able to get and verify proof that identity exists with getIdentity | covered | `identities::should_create_an_identity_from_an_instant_asset_lock` → fetch by id |
| 4 | should be able to verify proof that identity does not exist | ported | `identities::should_prove_an_unknown_identity_is_absent` |
| 5 | should be able to verify that multiple identities exist with getIdentitiesByPublicKeyHashes | skipped → not carried | written for a proof layout that no longer exists |
| 6 | should be correct for all endpoints | skipped → not carried | This proof layout no longer exists. |

### `functional/platform/waitForStateTransitionResult.spec.js`

| # | JavaScript declaration | Outcome | Rust case and steps or reason |
| --- | --- | --- | --- |
| 1 | should return a correct proof with a value | skipped → not carried | every write case waits through the SDK's proof-verifying wait |

### `functional/platform/Epoch.spec.js`

| # | JavaScript declaration | Outcome | Rust case and steps or reason |
| --- | --- | --- | --- |
| 1 | should return epoch information | ported | `platform::should_return_the_genesis_epoch` |

### `functional/platform/ProtocolVersion.spec.js`

| # | JavaScript declaration | Outcome | Rust case and steps or reason |
| --- | --- | --- | --- |
| 1 | should return protocol version | ported | `platform::should_return_the_protocol_version_upgrade_state` |
| 2 | should return protocol version | ported | `platform::should_return_the_protocol_version_upgrade_vote_status` |

### `functional/platform/getStatus.spec.js`

| # | JavaScript declaration | Outcome | Rust case and steps or reason |
| --- | --- | --- | --- |
| 1 | should return status | ported | `platform::should_return_node_status` |

### `functional/core/broadcastTransaction.spec.js`

| # | JavaScript declaration | Outcome | Rust case and steps or reason |
| --- | --- | --- | --- |
| 1 | should sent transaction and return transaction ID | ported | `core::should_broadcast_a_transaction` |

### `functional/core/getBlock.spec.js`

| # | JavaScript declaration | Outcome | Rust case and steps or reason |
| --- | --- | --- | --- |
| 1 | should get block by hash | skipped → ported | `core::should_return_a_block_by_hash` |
| 2 | should get block by height | skipped → ported | `core::should_return_a_block_by_height` |
| 3 | should throw NotFound error when the block by height was not found | skipped → ported | `core::should_refuse_a_block_at_an_unknown_height` |
| 4 | should throw NotFound error when the block by hash was not found | skipped → ported | `core::should_report_no_block_for_an_unknown_hash` |

### `functional/core/getBlockHash.spec.js`

| # | JavaScript declaration | Outcome | Rust case and steps or reason |
| --- | --- | --- | --- |
| 1 | should get block hash by height | ported | `core::should_return_a_block_hash_by_height` |
| 2 | should return RPC error if hash not found | ported | `core::should_refuse_a_block_hash_for_a_height_out_of_range` |

### `functional/core/getBlockchainStatus.spec.js`

| # | JavaScript declaration | Outcome | Rust case and steps or reason |
| --- | --- | --- | --- |
| 1 | should return status | ported | `core::should_return_blockchain_status` |

### `functional/core/getMasternodeStatus.spec.js`

| # | JavaScript declaration | Outcome | Rust case and steps or reason |
| --- | --- | --- | --- |
| 1 | should return status | skipped → ported | `core::should_return_masternode_status` |

### `functional/core/getTransaction.spec.js`

| # | JavaScript declaration | Outcome | Rust case and steps or reason |
| --- | --- | --- | --- |
| 1 | should respond with a transaction by it's ID | ported | `core::should_return_a_broadcast_transaction_by_id` |
| 2 | should throw NotFound error if transaction was not found | ported | `core::should_report_no_transaction_for_an_unknown_id` |

### `functional/dapi/subscribeToBlockHeadersWithChainLocksHandlerFactory.spec.js`

| # | JavaScript declaration | Outcome | Rust case and steps or reason |
| --- | --- | --- | --- |
| 1 | should respond with only historical data | ported | `streams::should_stream_historical_block_headers_and_a_chain_lock` |
| 2 | should respond with both new and historical data | ported | `streams::should_stream_new_block_headers_after_the_historical_ones` |

### `e2e/wallet.spec.js`

| # | JavaScript declaration | Outcome | Rust case and steps or reason |
| --- | --- | --- | --- |
| 1 | should have no transaction at first | dropped | Wallet state belongs to wallet-lib. See the transaction stream case. |
| 2 | should receive a transaction when as it has been sent | dropped | Wallet state belongs to wallet-lib. See the transaction stream case. |
| 3 | should have all transaction from before at first | dropped | Wallet state belongs to wallet-lib. See the transaction stream case. |
| 4 | should receive a transaction when as it has been sent | dropped | Wallet state belongs to wallet-lib. See the transaction stream case. |
| 5 | should receive a transaction when as it has been sent to restored wallet | dropped | Wallet state belongs to wallet-lib. See the transaction stream case. |

### `e2e/withdrawals.spec.js`

| # | JavaScript declaration | Outcome | Rust case and steps or reason |
| --- | --- | --- | --- |
| 1 | should be able to withdraw credits | ported | `withdrawals::should_pay_a_withdrawal_out_on_core` → withdraw, document complete, payout on Core, identity balance fell, delete the completed document |
| 2 | should be able to query recent withdrawal updates | ported | `withdrawals::should_list_a_new_withdrawal_and_guard_its_document` → older withdrawal complete, second withdrawal, listed alone by $updatedAt, broadcast soon after |
| 3 | should not be able to withdraw more than balance available | replaced | `withdrawals::should_refuse_a_withdrawal_above_the_balance` |
| 4 | should not allow to create withdrawal with authentication key purpose | replaced | `withdrawals::should_refuse_a_withdrawal_signed_with_an_authentication_key` |
| 5 | should not be able to create withdrawal document | skipped → not carried | The expected error was unresolved. |
| 6 | should not be able to delete incomplete withdrawal document | dropped | The withdrawal can complete before the delete executes. Drive tests the in-flight state and trigger bindings. |
| 7 | should not be able to update withdrawal document | ported | `withdrawals::should_list_a_new_withdrawal_and_guard_its_document` → refuse replace |

### `e2e/dpns.spec.js`

| # | JavaScript declaration | Outcome | Rust case and steps or reason |
| --- | --- | --- | --- |
| 1 | should exists | ported | `dpns::should_fetch_the_dpns_contract` |
| 2 | should not be able to register TLD | ported | `dpns::should_refuse_a_top_level_domain` |
| 3 | should be able to register a second level domain | ported | `dpns::should_register_and_resolve_a_name` → register |
| 4 | should not be able register similar domain name | ported | `dpns::should_refuse_a_name_that_normalizes_to_a_registered_one` |
| 5 | should not be able to register a subdomain for parent domain which is not exist | ported | `dpns::should_refuse_a_name_under_an_unregistered_parent` |
| 6 | should be able to search a domain | ported | `dpns::should_search_and_resolve_a_registered_name` → search by prefix |
| 7 | should be able to resolve domain by it's name | ported | `dpns::should_register_and_resolve_a_name` → resolve<br>`dpns::should_search_and_resolve_a_registered_name` → resolve |
| 8 | should be able to resolve domain by it's record | ported | `dpns::should_search_and_resolve_a_registered_name` → resolve by identity record |
| 9 | should not be able to update domain | skipped → not carried | skipped in JS; expected errors there are stale |
| 10 | should not be able to delete domain | skipped → not carried | skipped in JS; expected errors there are stale |
| 11 | should not be able to register two domains with same `identity` record | pending → not carried | never written |
| 12 | should be able to register many domains with same `identity` record | pending → not carried | never written |
| 13 | should not be able to update preorder | pending → not carried | never written |
| 14 | should not be able to domain preorder | pending → not carried | never written |

### `e2e/contacts.spec.js`

| # | JavaScript declaration | Outcome | Rust case and steps or reason |
| --- | --- | --- | --- |
| 1 | should create user wallet and identity | ported | `dashpay::should_exchange_contact_requests_between_two_identities` → Bob's identity |
| 2 | should publish "Contacts" data contract | ported | `dashpay::should_exchange_contact_requests_between_two_identities` → publish the contacts contract |
| 3 | should create profile in "Contacts" app | ported | `dashpay::should_exchange_contact_requests_between_two_identities` → Bob's profile |
| 4 | should add encryption and decryption keys to the identity | ported | `dashpay::should_exchange_contact_requests_between_two_identities` → Bob adds contract-bound keys; `getIdentitiesContractKeys` returns one of each purpose |
| 5 | should create user wallet and identity | ported | `dashpay::should_exchange_contact_requests_between_two_identities` → Alice's identity |
| 6 | should create profile in "Contacts" app | ported | `dashpay::should_exchange_contact_requests_between_two_identities` → Alice's profile |
| 7 | should be able to update her profile | ported | `dashpay::should_exchange_contact_requests_between_two_identities` → Alice replaces her profile, revision 2 |
| 8 | should be able to send contact request | ported | `dashpay::should_exchange_contact_requests_between_two_identities` → Bob's contact request |
| 9 | should be able to approve contact request | ported | `dashpay::should_exchange_contact_requests_between_two_identities` → Alice's approval |
| 10 | should be able to remove contact approval | ported | `dashpay::should_exchange_contact_requests_between_two_identities` → Alice deletes her approval |

### `unit/createPlatformProofVerifier.spec.js`

| # | JavaScript declaration | Outcome | Rust case and steps or reason |
| --- | --- | --- | --- |
| 1 | should require an execution proof before accepting a state transition | dropped | The suite’s copy of the verifier adapter was retired. |
| 2 | should accept an affected-state snapshot only when execution cannot be proved | dropped | The suite’s copy of the verifier adapter was retired. |
| 3 | should propagate a failed execution proof without falling back to a snapshot | dropped | The suite’s copy of the verifier adapter was retired. |
| 4 | should report a WASM error as a plain Error so its message survives | dropped | The suite’s copy of the verifier adapter was retired. |
| 5 | should propagate affected-state proof rejection | dropped | The suite’s copy of the verifier adapter was retired. |

### Active declarations by file

| File | Active | Ported | Replaced | Covered | Dropped |
| --- | ---: | ---: | ---: | ---: | ---: |
| Identity | 19 | 19 | 0 | 0 | 0 |
| DataContract | 8 | 8 | 0 | 0 | 0 |
| Document | 8 | 7 | 1 | 0 | 0 |
| AtomicBatch | 2 | 2 | 0 | 0 | 0 |
| IndexOnlyDocument | 17 | 17 | 0 | 0 | 0 |
| KeepHistoryDocument | 6 | 6 | 0 | 0 | 0 |
| proofs | 3 | 1 | 0 | 2 | 0 |
| Epoch | 1 | 1 | 0 | 0 | 0 |
| ProtocolVersion | 2 | 2 | 0 | 0 | 0 |
| getStatus | 1 | 1 | 0 | 0 | 0 |
| broadcastTransaction | 1 | 1 | 0 | 0 | 0 |
| getBlockHash | 2 | 2 | 0 | 0 | 0 |
| getBlockchainStatus | 1 | 1 | 0 | 0 | 0 |
| getTransaction | 2 | 2 | 0 | 0 | 0 |
| subscribeToBlockHeadersWithChainLocksHandlerFactory | 2 | 2 | 0 | 0 | 0 |
| wallet | 5 | 0 | 0 | 0 | 5 |
| withdrawals | 6 | 3 | 2 | 0 | 1 |
| dpns | 8 | 8 | 0 | 0 | 0 |
| contacts | 10 | 10 | 0 | 0 | 0 |
| createPlatformProofVerifier | 5 | 0 | 0 | 0 | 5 |
| Total | 109 | 93 | 3 | 2 | 11 |

### Refusal expectations

The stage and the code are independent assertions. The following table groups
cases with the same rule. Paid means `PaidExecution`. A receipt proves the
code, while the node reports the details.

| Operation | Expected stage | Code and other checks |
| --- | --- | --- |
| Identity creation below the minimum | Admission | 10530 |
| Create or top up with an invalid InstantSend lock | Admission | 10513 for a well-formed signature that does not verify |
| Create or top up with a spent asset lock | Admission | 10504 |
| Identity key without proof of possession | Admission | 20019 for ML-DSA-65 or 20009 for secp256k1 |
| Transfer above balance | Admission | 40210 with the sender ID and the balance used to build the transfer |
| Document write while drained | Admission | 40210, then prove the owner can write again after a top-up |
| Unknown contract or document owner | Admission | 20000 |
| Non-contiguous contract property positions | Paid | 10411 with `position field is not present for document type "niceDocument"` |
| Skipped contract version or refused archive fee probes | Paid | 10212, plus the balance deltas for the fee probes |
| Incompatible contract update | Paid | 10246 |
| Unknown document type | Admission | 10406 |
| Duplicate document | Paid | 40105 with `$ownerId` and `firstName` |
| Pair above the active batch limit | Admission | 10412. If admitted, verify atomic success and a separate duplicate pair. |
| Duplicate in an admitted pair | Paid | 40105, positive gas, item index 1 and proved absence at or above the receipt height |
| Like referencing a missing post | Paid | 40120 |
| Hashtags disagree, including the two missing-field combinations | Paid | 40127 |
| Duplicate like | Paid | 40105 |
| Delete another owner's like, delete twice or erase twice | Paid | 40101. Settle the nonce after the second delete before erasing. |
| Create a top-level domain | Paid | 40500 with `Can't create top level domain for this identity` |
| Unregistered parent domain | Paid | 40500 with `Parent domain is not present` |
| Normalized name collision | Paid | 40105 with `normalizedParentDomainName` and `normalizedLabel` |
| Withdraw above balance | Admission | 40210 with the sender ID |
| Withdraw with an authentication key | Admission | 20011 for the wrong key purpose |
| Replace a completed withdrawal | Paid | 40500 with `Action is not allowed`, using the latest proved revision |
