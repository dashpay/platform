# Atomic Multi-Item Batches (PV16)

A batch puts a list of document, token and fee share operations in one signed state
transition. Platform executes the items in wire order. Each item reads the
state left by the earlier items, so a later item sees their balance and
document changes. A batch may carry at most one shielded bundle.

## Mempool admission

CheckTx evaluates each item in isolation against committed state. It cannot
see earlier items' tentative writes, so it can miss conflicts or refuse a
batch that depends on those writes. Unique indexes are checked in the block.
Two creates that claim the same unique value can pass CheckTx. In the block,
the second create causes a paid refusal of the whole batch. A delete followed
by a create that reuses the freed value can pass CheckTx and succeed.

Until Tenderdash supports multiple sender keys per transaction, the mempool
uses only the first item's owner, contract and nonce to detect duplicates.
Two concurrent batches from the same identity with different first keys
can both enter the mempool even if they share a later contract nonce. Once
one batch consumes that nonce during block execution, the proposer drops
the other without charging a fee.

## Atomic execution

Drive runs the items in GroveDB undo scopes. Once every item succeeds, Drive
keeps all the writes. If an item is refused after earlier items have run,
Drive rolls back the GroveDB undo scope and discards the earlier items'
writes. The signer pays for metered processing through the refused item,
the archive fee and storage for the first item's nonce. Only that nonce
is consumed, even when the batch spans several contracts. An unpaid
rejection before the first write leaves state unchanged.

Fee share items ([`share`](../data-model/fee-shares.md)) depend on this order more
than the other kinds. A transfer or a purchase writes the holdings as it read and
settled them, so each item has to see what the items before it left. A holder can
transfer and then offer what is left, a buyer can resell what it just bought, and two
purchases can take from one offer, all in one batch. A V0 batch holds document items
only.

PV16 raises `SystemLimits::max_transitions_in_documents_batch` from one
item in PV1–15 to ten items for V1 batches. V0 batches still take one item.
Platform refuses batches above the cap at admission. Paid refusals count
toward the normal block gas limit. The next batch can run even if it
comes from the same signer.

## Fees and gas sponsorship

PV16's `FEE_VERSION5` uses `FEE_ARCHIVE_VERSION2`. The archive fee is 6,750
credits per transaction byte plus 844 credits per declared witness byte.
The witness archive rate covers those bytes in the split form, and no
separate witness processing rate applies.

On success, a single gas sponsor that pays for every item also pays the
shared processing charge (`O`) and the archive fee if its remaining balance
covers both. Otherwise the signer pays both. The signer always pays the fee
bid. Before execution, the signer must have enough to cover the archive fee
and the refusal floor, even when a sponsor is expected to pay on success.
Before applying each item, Drive checks that the signer can still fund a
refusal covering the work so far.

For a split-form batch, the bundle is verified once, after the first item
is prepared and before any item writes, when witnesses are present.
A paid refusal charges the bundle compute fee (`c_m`)
once. If the bundle item reached its charge point, its fee is already in
the refusal calculation. If execution stopped before that point, the
calculation adds the declared bundle's compute charge. This gives the same
charge when replaying a block whose witnesses were omitted.

## Waiting for execution

DAPI's Wait V1 can return a `TransactionReceipt` that proves inclusion and
authenticates the result code and gas used at the execution block. A
successful multi-item response can also carry a merged GroveDB proof of
affected state. Its height can differ from the receipt's block height.
A strict wait requires a verified success receipt for multi-item execution.
A verified receipt with a nonzero code proves a paid refusal. The refusal
detail can carry a zero-based `item_index` in wire order. The receipt
authenticates the result code, and the index is detail supplied by the node.

## SDKs and recovery

The Rust SDK checks the batch size against its stored protocol version before
reading contracts or reserving nonces. By default an unpinned SDK starts at PV14.
If a batch is the first operation, call `sdk.refresh_protocol_version().await?`
and check the returned version before building it. A verified response can
advance the SDK to PV16. A pinned SDK keeps its configured version.

| Surface | Batch workflow |
| --- | --- |
| Rust SDK (`rs-sdk`) | Build an ordered batch with `BatchBuilder`. Keep its signed `BatchIntent` to submit, wait again, or resolve by transaction hash. |
| WASM SDK (`wasm-sdk`) | Use `buildBatch` for a signed intent with submit, wait, and receipt lookup. |
| Evo SDK (`js-evo-sdk`) | Use `sdk.batch.builder(options).add(item).build()` to collect the items and use the WASM intent. |
| Rust Platform wallet and C FFI | Submit through the wallet to record signed attempts and reserved nonces in a durable store. The Rust wallet restores and resolves those records. The C FFI returns the tracked intent with the result or error. |
| Kotlin SDK | Submit document and token items through the identity wallet. The result or error carries the tracked batch intent. |
| Swift SDK | Submit document and token items through the identity wallet. The result or error carries the tracked batch intent. |

A wallet with a durable pending-batch store records the signed attempt and
its nonce reservations before sending. In the Platform wallet that store is the
shielded store of the wallet's manager: `configure_shielded` (`configureShielded`
in the Swift, Kotlin and React Native SDKs) opens it and gives it to every wallet
of the manager, the ones created or loaded later included. A wallet needs no
shielded binding (`bindShielded`) and no seed for it. Only this automatic store
needs the `shielded` feature: the batch calls themselves are in every build, and
a Rust host can attach a durable store of its own with
`PlatformWallet::set_pending_batch_store` (the Swift, Kotlin and React Native
SDKs have no call for that, so there `configureShielded` is the way). While a
wallet has no store available, the batch calls fail with
`PendingBatchStoreUnavailable` (wallet code 110) without signing anything. A
wallet handle does not keep the manager's store or its file open by itself: the
manager owns it, as does a caller that keeps the store handle a wallet returned,
and the wallet has no store once the last owner has released it. After a restart, open the
same wallet and store, restore the nonce reservations and look up each saved
attempt by transaction hash. The Rust wallet can also resolve a record by proving
that its first nonce was consumed. Keep the record and its reservations
while neither proof is available. Rebuilding a batch can reserve a different
nonce range and produce a different transaction.

See [Waiting for results](../evo-sdk/state-transitions.md#waiting-for-results)
for the distinction between a receipt and an affected-state snapshot.
