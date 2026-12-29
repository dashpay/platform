# Document Time To Live

A document type may declare a **time to live**. Every document of such a type is deleted by
the platform once its time to live has passed, whoever owns it and whatever the type says
about who else may delete it. Its owner pays, when the document is written, for the time
the document will occupy the state rather than for perpetual storage, and prepays its
deletion. Available from protocol version 14.

```json
"note": {
  "type": "object",
  "ttl": 1209600,
  "properties": { "text": { "type": "string", "maxLength": 280, "position": 0 } },
  "required": ["$createdAt", "text"],
  "additionalProperties": false
}
```

Documents of `note` above are deleted two weeks (1,209,600 seconds) after their creation.

This is a different feature from the `ttl` key of a `timeRange` index (see
[Time-Range Index TTL](../drive/time-range-ttl.md)), which expires index entries and leaves
the document in place.

## Semantics

- A document expires at its `$createdAt` plus `ttl` seconds. `$createdAt` is set from block
  time when the document is created, so nothing the writer sends moves the expiry, and every
  document of a type created in one block expires at the same time.
- A replace, a transfer, a purchase or a price update never moves the expiry: `$createdAt`
  never changes. A buyer of an expiring document buys what is left of its life.
- After each block's state transitions the platform deletes the expired documents, oldest
  first, at most `max_document_expirations_per_block` per block (128 at protocol version
  14), and no more than `max_document_expiration_weight_per_block` (1,024) in weight, where
  a document weighs 1 plus the index levels of its type. From protocol version 18 on it weighs
  1 plus the levels that it can have with its own values, and a block deletes a weight of 320. The rest wait for the next block. A
  state transition in the block a document expires in still sees it; a document can therefore outlive its expiry by the part of a block
  before the cleanup, and by more when a backlog builds.
- From protocol version 18 on the documents of one batch that expire may weigh at most that
  much together, or the batch is refused with `StateTransitionMaxExpiringWeightExceededError`
  (10606). One document alone may weigh more. A property of an index is one level, once for
  each overlapping window and for each value of an indexed list. So a batch of ten documents
  fits if each weighs 32: ten indexes of three properties are 30 levels. With two indexes of ten
  properties in 7 overlapping windows, a document weighs 141, and a batch holds two of them.
- From protocol version 18 on one document of such a type may weigh at most 512
  (`max_document_expiration_weight_per_document`), as a block deletes it whole. A contract that
  is registered with a type over that is refused, and so is an update that adds one. A type that
  the contract had before stays as it is, and its owner can still update the contract. Whoever
  writes a document counts 600 microseconds for each unit of its weight towards the room of its
  order (`OrderCosts::expiring_weight`), so over some blocks no more documents come than these can delete.
  A replacement counts all that the document weighs afterwards. Each level of an index that has a
  `sys.random` value counts 850 (`OrderCosts::expiring_drawn_level`), as the creation does not count
  writing these. So a document that draws counts as long from 96 to 107 levels on, depending on how
  many of them that is, and it never uses the place that is kept free.
- That counts too for a sender who holds little more than the fee, or whose sponsor pays only when
  nothing goes wrong. A document of one index level still fits into the place that each order keeps
  free for these. One with 2 to 95 levels waits until an order has room beside those that pay for
  sure. One with 96 or more counts as long, and the mempool refuses it with
  `IdentityInsufficientBalanceError` (40210), which names who has too little and what it takes. The
  same transition can be sent again once that one holds enough.
- The expiry belongs to the document: it is its own `$createdAt` plus the type's `ttl`, both
  fixed, and the platform reads it from there. The expirations tree is only the index the
  cleanup finds documents through.
- From its expiry on, a document can no longer be replaced, transferred, bought or repriced,
  and a moderator can no longer restore it: each is refused, paid, with
  `DocumentExpiredError` (40140), whether or not the cleanup has reached the document. Its
  owner may still delete it where `canBeDeleted` allows, which only removes it sooner. Until the cleanup deletes it, it
  can still be queried and referenced, and it keeps its values in the type's unique indexes:
  a create of the same unique value is refused as a duplicate until the cleanup has run. The
  cleanup deletes a fixed number per block. Up to protocol version 17 a sustained flood of
  creations with a short time to live builds a backlog it drains at that rate, and that lag
  grows with it. From protocol version 18 on only documents that expire at the same time do.
- The document may be deleted earlier as usual: by its owner when `canBeDeleted` allows it,
  by the contract's moderators when `moderatorAbilities.delete` does. `canBeDeleted: false`
  only stops the owner; the platform still deletes the document when it expires.
- The deletion is an ordinary deletion: the document and every index entry go, count and sum
  trees are decremented, and nothing is left behind.

## Where a time to live is refused

The keyword is refused, on every parse of the contract (registration, update and a stored
contract read back), when:

| The document type | Why |
|---|---|
| does not list `$createdAt` in `required` | The expiry is computed from it. |
| sets `documentsKeepHistory: true` | Drive refuses to delete a document whose type keeps history. |
| sets `indexOnly: true` | There is no stored row to delete by id. |
| has a contested index | A contested document waits in its vote poll until the poll awards it, keeping the `$createdAt` of its create, so it could expire before it is stored. |
| declares `ttl: 0` | A time to live lasts at least a second. |

When a contract is registered or updated, a `ttl` below `min_document_ttl_seconds` (one hour at
protocol version 14) or above `max_document_ttl_seconds` (one year) is refused too. The floor
keeps a document in state well past the moment its writer fetches the proof of its create, which
proves the document present; a document the cleanup had already deleted would fail that proof
although the create succeeded. A summed property that admits values below 0 is refused there
too, unless its `minimum` and `maximum` lie within ±2^27
(`max_expiring_signed_summed_value_magnitude`): the cleanup takes a document's value out of the
type's sums with no transition to refuse, and removing a negative value raises them, so the
values must keep every sum in the signed 64-bit range. Removing values that are never negative
only lowers the sums, and values within ±2^27 keep them in range short of 2^36 documents. A
contract update may not add, remove or change the `ttl` of an existing document type: every
stored document carries the expiry it was written and paid with. A document type added by an
update declares it freely.

The same holds for any write close to a document's expiry: a replace, transfer, purchase or price
update accepted in the last block before the expiry proves the document present, and a proof
fetched after the next block's cleanup finds it gone.

References treat a type with a `ttl` as deletable, like one with `canBeDeleted` or
`moderatorAbilities.delete`. A `permanentDocument` reference, a lookup one included, and a list
element reference may not target it; a `deletableDocument` reference may, a lookup one included.
The check is `DocumentTypeV2Getters::documents_can_disappear`.

Everything else composes: mutable types, `transferable`, `tradeMode`,
`moderatorAbilities.delete` (a moderator's restore puts the document back with its original
`$createdAt`, and is refused once that document has expired),
`creationRestrictionMode`, countable, summable and ranked indexes, `timeRange` indexes with
or without their own `ttl`, `refersTo` declared on the type, action fees and token costs.

## Storage

Nothing a document of such a type writes carries storage flags: its primary item, its index
entries and the index trees it creates are flagless, and its deletion refunds nothing.
Drive drops the writer's flags when the document is inserted or changed
(`DocumentAndContractInfo::without_storage_flags_if_expiring`), before any element is sized,
and the re-tagging described below strips any left.

Each document also gets an entry in the **documents expirations tree** under `Misc`:

```text
Misc (104) / E / <expires at, u64 big endian ms> / <document id> -> contract id (32 bytes) ++ document type name
```

The entry is written with the document and removed with it, whoever deletes it (the hook is
in `force_delete_document_for_contract_operations`, which the owner's, the moderators' and the
cleanup's deletions share). The last entry of an expiry time takes the tree of that time with
it, so every tree of an expiry time holds at least one entry, and a document deleted early
leaves nothing the cleanup would have to read.

The storage fees of such documents wait in the **lifetime storage fee pools** under `Pools`,
a sum tree so the pools' total counts them, one sum item per epoch they were collected in and
number of epochs their storage lives:

```text
Pools (48) / l / <collected in epoch, u16 big endian><lifetime in epochs, u16 big endian> -> credits
```

Both trees are created with the initial state structure of protocol version 14 and on the
first block of protocol version 14, through one helper (`Drive::insert_document_ttl_trees`).

## Fees

The fee schedule's `document_ttl` group (`FeeDocumentTtlVersion`, `FEE_VERSION3`) prices a
document of such a type:

- **Bytes.** Every byte the document writes, its expirations tree entry included, costs the
  price of the lifetime it has left. Up to seven days a tier applies; past that a price per
  `pricing_period_seconds` spanned, rounded up. The period is part of the schedule (788,400
  seconds, mainnet's epoch length), not the node's epoch length, so a network configured with
  short epochs, like testnet's hour, prices a lifetime as mainnet does.

  | Lifetime | Credits per byte (protocol version 14) |
  |---|---|
  | up to 1 hour | 1 |
  | up to 1 day | 4 |
  | up to 2 days | 8 |
  | up to 4 days | 15 |
  | up to 7 days | 26 |
  | longer | 34 per 9.125 days spanned |

  The values are the first year's share of the perpetual storage price (27,000 credits per
  byte, 5% of it paid out in the first year) pro rata, rounded up. A one-year `ttl` pays
  40 × 34 = 1,360 credits per byte, about what a permanent document deleted after a year
  keeps paying net of its refund.
- **Payout.** That amount is a storage fee, paid out to the epochs the document lives in
  rather than over the 50 eras of the perpetual storage distribution. Drive counts the
  epochs its remaining lifetime spans, rounded up and at most one era (40 epochs), with the
  network's epoch length (the node's `epoch_time_length_s`, handed to Drive through
  `DriveConfig`) and reports the amount under that count
  (`FeeResult::lifetime_storage_fees`). At the end of the block the amounts go to the
  lifetime storage fee pools of the current epoch
  (`add_distribute_block_fees_into_pools_operations` v1), and the next epoch change spreads
  each pool of an earlier epoch evenly over its number of epochs from the new epoch on, the
  remainder of the division to the new epoch, and removes it
  (`add_distribute_storage_fee_to_epochs_operations` v1). A block never adds to a pool its
  epoch change removes, so the first block of an epoch does both in one batch. A network with
  hour-long epochs therefore pays a year-long document out within 40 hours.
- **Deletion.** Creating the document prepays, as processing, what its deletion will cost:
  `cleanup_base_processing_cost` (1,200,000), plus `cleanup_processing_cost_per_index_level`
  (400,000) per index level of the type, where an index counts its properties, times the
  overlapping windows of a `timeRange` or `integerRange` index, and an index naming a
  [typed array](../contract-keywords/typed-arrays.md) counts the levels above the array once
  and the array's level and those below it once per element its `maxItems` allows, plus
  `cleanup_processing_cost_per_document_byte` (420, what removing and reading a byte costs)
  per byte of the stored document. The cleanup itself bills nobody.
- **Changes.** A replace, transfer, purchase or price update prices the bytes it adds by the
  lifetime left at that block, and prepays the deletion of the document bytes it adds at
  `cleanup_processing_cost_per_document_byte`. A deletion by the owner or a moderator pays its
  own processing like any deletion; the prepaid deletion is the platform's, and is not
  refunded.

The price never decreases with the lifetime, so an estimate made at an earlier block time
(check_tx) stays an upper bound of the execution; where the amount is paid out does not change
what the writer pays, and a fee increase the writer offers, which multiplies processing only,
never multiplies it. A dry
run estimates a change as an insert of the changed document
(`estimate_document_change_as_insert_operations_v1`): without the entry and the deletion the
creation prepaid, which a change never pays, and with the deletion of all the document's
bytes, at least what the change adds. In Drive the document's grove operations are
re-tagged `EphemeralGroveOperation(_, EphemeralPricing::DocumentTtl { .. })` and applied as
their own GroveDB batch, so their added bytes can be priced apart from the rest of the
transition (see `apply_batch_low_level_drive_operations`); operations already tagged for a
`timeRange` index's `ttl` keep that rule.

## Expired documents

`validate_document_not_expired` (drive-abci, `state_transition/common`) is the one rule: a
document of a type with a `ttl` has expired when block time is at or past its `$createdAt`
plus the `ttl` (Drive's `document_expires_at`, the time its entry is keyed by), the same
boundary the cleanup deletes at. The batch's advanced structure validation (v1, protocol
version 14 only), which check_tx runs too, calls it for every document action through
`validate_document_action_not_expired`, an exhaustive match that refuses, paid, a replace,
transfer, purchase or price update of an expired document. The moderator restore calls it too, judging the
`$createdAt` of the document the removal record's hash pins. A document deletion by its owner
does not.

## Cleanup

`Platform::expire_documents` runs after the block's state transitions, right after the address
balance cleanup in `run_block_proposal`, and calls `Drive::remove_expired_documents` with
`max_document_expirations_per_block` and `max_document_expiration_weight_per_block`:

1. `fetch_expired_documents` reads, in one query, the entries of the expiry times at or before
   the block time, oldest first, at most the limit of them. Every tree of an expiry time holds
   an entry, so the query visits at most the limit of trees.
2. Each expired document is read and checked against state (its contract, document type,
   `ttl` and stored document, and that the document expires when its entry says), then
   deleted from what was read: the deletion an owner runs, without the `canBeDeleted` guard
   (`delete_read_document_for_contract_operations_v0`). Its entry, and the tree of its expiry
   time when it was the last, go with it.
3. An entry without a document to delete is logged and only removed. None is expected, and
   failing the block over one would halt the chain.
4. The cleanup stops before a removal that would pass the weight budget (an entry's removal
   weighs 1), except the block's first, so the backlog always drains.

Every removal goes into one GroveDB batch, applied without a fee, each built against the
removals queued before it, so every emptiness check sees them.

## Versioning

Everything rides protocol version 14, unreleased when this landed: the keyword joined document
meta-schema v3 and the generation 3 parser, the limits joined `SYSTEM_LIMITS_V4`, the fee group
joined `FEE_VERSION3`, the update rule joined `validate_update` v1, and `expire_documents` is
`Some(0)` in `DRIVE_ABCI_METHOD_VERSIONS_V10` only. The shipped generations edited in place are
inert before 14:

- the deletion hook in `delete_document_for_contract_operations` v0, the reference checks
  (`documents_can_disappear`) and the restore check of `contract_user_moderation` state v0:
  `documents_ttl_seconds` is only ever `Some` on a document type parsed from the keyword,
  which no earlier protocol version reads. The deletion's post-read part moved into
  `delete_read_document_for_contract_operations_v0` with its operations unchanged;
- the `expire_documents` call in `run_block_proposal` v0: the method is `None` before 14;
- the tree's creation in `transition_to_version_14` (`perform_events_on_first_block_of_protocol_change`
  v0), which only an upgrade to 14 runs;
- one batch per pricing rule in `apply_batch_low_level_drive_operations` v0 and the
  `DocumentTtl` arm of `consume_to_fees_v0`: nothing is tagged ephemeral before 14;
- `add_distribute_block_fees_into_pools_operations` v0, split into a helper that v1 shares,
  with its operations unchanged, and `fetch_pending_epoch_refunds` v0, whose query and reading
  moved unchanged into a helper the lifetime storage fee pools share;
- the pattern-only edits in `batch_insert_empty_tree_if_not_exists` v0 and
  `convert_drive_operations_to_grove_operations` v0, whose output is unchanged.
