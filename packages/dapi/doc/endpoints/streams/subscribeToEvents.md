# subscribeToEvents

## Client API

Streams committed, successfully executed state transitions that match any of the request's
filters, block by block, from a chosen height onward. State transitions are the only events
it streams so far.

**Request Parameters**:
- `filters`: 1 to 16 filters; a transition is delivered when it matches **any** of them, and
  every constraint within one filter must hold. One of:
  - `documents`: document transitions (in batch transitions) on one data contract
    - `dataContractId` (required)
    - `documentTypeName`: unset for every document type (actions may then carry no clauses)
    - `actions`: unset for every document transition, including an erase (the purge of a
      deleted document's retained revisions), which no action names; otherwise up to 12
      alternatives, none of which delivers an erase, each with:
      - `action`: `CREATE`, `REPLACE`, `DELETE` (also indexOnly deletes), `TRANSFER`,
        `UPDATE_PRICE`, `PURCHASE`
      - `newDocumentWhere`: `CREATE`/`REPLACE` clauses on the document data, typed like
        `getDocuments` V1 where clauses (up to 16)
      - `originalDocumentWhere`: clauses on the document before the transition; only `$id`
        (`EQUAL`/`IN`), except `DELETE` of an indexOnly document type, which carries its values
        (up to 16)
      - `ownerIds`: `TRANSFER` recipient or `PURCHASE` buyer must be one of these (up to 64)
      - `price`: `UPDATE_PRICE` constraint on the new price
    - `batchOwnerId`: the identity that signs the batch
  - `addresses`: up to 256 platform addresses (21 bytes: type byte then 20-byte hash) and a
    `role`: `ANY` (default), `SENDER` (an address input the transition spends) or `RECIPIENT`
    (an address it names as an output or change output; it is credited what execution leaves
    for it, which can be nothing: a shield from an asset lock names where its surplus goes and
    may leave none)
  - `identities`: up to 64 identity ids (32 bytes each) and a `role`, which matches exactly
    these transitions:
    - `SENDER`, the identity that signed the transition: `Batch`, `DataContractCreate`,
      `DataContractUpdate`, `ContractUserModeration`, `ContractFeeClaim`, `SmartContract`,
      `IdentityCreditWithdrawal`, `IdentityUpdate`, `IdentityKeyLimitsUpdate`,
      `IdentityCreditTransfer`, `IdentityCreditTransferToAddresses`, `ShieldFromIdentity` and
      `MasternodeVote` (the voter identity)
    - `RECIPIENT`, the identity the transition credits: `IdentityCreditTransfer` (its
      `recipient_id`), `IdentityTopUp`, `IdentityTopUpFromAddresses` and
      `IdentityTopUpFromShieldedPool` (their `identity_id`)
    - `ANY` (default), either side

    [What matching can and cannot see](#what-matching-can-and-cannot-see) says what happens to
    an identity without a match.
- `fromBlockHeight`: first height to scan (inclusive); unset to start after the current tip.
  At most 50,000 blocks behind or 1,000 ahead of the node's tip. A node asked for a height
  above the block after its tip scans from that block: a checkpoint says every height up to it
  was scanned, and the node does not say that of a height it has not reached. So a client
  that resumes on a node a few blocks behind misses nothing; it can see matches again.

**Response Parameters**: a stream of one of
- `stateTransition`: `blockHeight`, `blockTimeMs`, `protocolVersion`,
  `stateTransitionHash` (SHA-256 of the bytes, the Tenderdash hash), `stateTransition` (bytes),
  `matchedFilters` (indexes into the request), `matchedBatchPositions` (for batches),
  `resultData` and `gasUsed` (its execution result), `blockProof` (the block, signed by the
  quorum that committed it) and `transactionProof` (the Merkle paths of the transaction and of
  its result to the block's header)
- `checkpoint`: `blockHeight`, `blockProof` (the block at that height, signed by the quorum
  that committed it; unset at height 0, and on the first checkpoint of a stream when the node
  holds no block at its height)

The first message is a checkpoint at the height before the first scanned block: at
`fromBlockHeight - 1`, or lower when the node starts at its tip. A checkpoint
follows every block with a match and repeats every 10 seconds otherwise. A checkpoint at `h`
means every match from the first scanned block through `h` was sent: resume with
`fromBlockHeight = h + 1`. Any end of the stream, including one with status `OK` (for example
at the gateway's 600-second limit), means the same: resume from the highest checkpoint.

The height to resume from only moves up: it is the greater of the one the client holds
(the height it first asked to start at included) and a received checkpoint plus one. A stream
resumed on a node that starts at its tip opens with a checkpoint below the one the client
holds, and repeats matches the client may have. Resuming from that lower checkpoint could ask
for a height nodes no longer replay. The Rust SDK does this: the checkpoints it gives an app
never go down.

**Example Usage** (Rust SDK):
```rust
use dash_sdk::dash_platform_queries::subscriptions::{
    DocumentAction, DocumentActionMatch, DocumentFilter, StateTransitionFilter,
};
use dash_sdk::platform::subscriptions::SubscriptionEvent;

let filter = StateTransitionFilter::Documents(
    DocumentFilter::new(contract_id)
        .with_document_type("contactRequest")
        .with_action(DocumentActionMatch::new(DocumentAction::Create).with_new_document_where(
            WhereClause { field: "toUserId".into(), operator: WhereOperator::Equal, value: my_id.into() },
        )),
);
let mut subscription = sdk.subscribe_to_events(vec![filter], None, None).await?;
loop {
    match subscription.next().await? {
        SubscriptionEvent::StateTransition(event) => handle(event),
        SubscriptionEvent::Checkpoint { block_height } => save_cursor(block_height + 1),
        // No source could stream for a few attempts in a row: poll proved queries meanwhile.
        SubscriptionEvent::Interrupted => start_polling(),
        // A source streams again; what was committed in between follows.
        SubscriptionEvent::Resumed => stop_polling(),
    }
}
```

## What matching can and cannot see

Filters are evaluated against what a transition itself names, so:
- of a document before a replace, delete, transfer, price update or purchase only the `$id` is
  known, so a query's result set cannot be maintained from transitions alone: track the ids of
  matching documents and subscribe to them by `$id`;
- shielded senders and recipients are not public;
- an identity filter matches exactly the transitions listed above. These go unreported:
  - the creation of an identity, and its starting balance;
  - who paid for a top-up: the key of an asset lock, the keys of addresses or a spend of the
    shielded pool authorizes it, not an identity;
  - a change of an identity's balance that the transition does not name as a credit:
    moderator-pot payouts, storage refunds, sale proceeds paid to a seller or contract owner,
    and what a gas sponsor (the contract owner who pays the gas of someone else's batch) pays;
  - an identity that a transition signed by another names without crediting it, such as the
    recipient of a document or of tokens;
  - a transition of the identity that failed, though it can cost it a fee (below).

  A client that must know the balance reads it with a proved query;
- of what a match on the recipient side credits, a credit transfer carries the exact amount. An
  address-funded top-up credits the sum of its input amounts minus its optional output amount.
  A shielded-pool top-up credits `top_up_amount` minus the fee set by its action count and the
  block's protocol version (`dpp::shielded::compute_shielded_identity_top_up_fee`, with the
  `PlatformVersion` of the delivered `protocolVersion`), and from protocol version 16 also
  minus the archive fee Drive charges for the delivered `stateTransition` bytes as they are
  (their length, not the length of the transition re-serialized:
  `dpp::fee::archive_fee::archive_fee` over `ArchiveBytes::legacy(length)`). An asset-lock
  top-up does not establish the exact credited amount from the transition: it carries neither
  its fee nor what is left of the lock;
- a transition that failed is never delivered, even one that was charged for. Such a transition
  can still change the balance of an address it names: the fee taken from an address input, or
  the address credited when an identity cannot be created from the shielded pool. It can also
  take a fee from the identity that signed it, and raise that identity's nonce. A wallet
  learns of those from `getRecentAddressBalanceChanges` (addresses) or a proved read of the
  balance, not from this stream;
- a filter is bound to the contract version current at subscribe time, which later updates
  cannot invalidate from protocol 14 on (on earlier protocol versions an update that widens an
  integer field may need a resubscribe).

## Trust

Every block the stream names comes with the quorum's signature of it, in the form `getBlocks`
returns when asked to prove (`TenderdashBlockProof`). To check one, recompute the block hash
and the state id from its header, compare them with its block id, and verify the signature
over the precommit vote for that block id with the key of the quorum it names.

- A match proves that its transition executed in that block: the SHA-256 of
  `stateTransition` leads along `transactionProof.transactionPath` to the header's
  `dataHash`, and its result (code 0, `resultData`, `gasUsed`) along `resultPath` to its
  `resultsHash`. Its `blockHeight`, `blockTimeMs` and `protocolVersion` must be the header's
  height, time and `appVersion`.
- A checkpoint proves that the chain reached its height, so a client never moves the height it
  resumes from past blocks that do not exist. A checkpoint at height 0, before every block,
  comes without a proof, and so can the first checkpoint of a stream when the node holds no
  block at its height (below its store's base). Take an unproved one only at height 0, or as
  the start of a stream opened at a height, where it can never move the height to resume from
  up.

An unproved checkpoint is a place to start from, not evidence that a block exists at its
height.

The proofs cover the transition, its result and its block. Which filters it matched
(`matchedFilters`) and which positions of a batch (`matchedBatchPositions`) are the node's
word: code that relies on a particular filter evaluates the proved transition itself.

What no proof shows is that nothing was left out: a node can still skip a match below a
checkpoint. A client that must not miss one streams from more than one node, or reads what it
acts on with a proved query. Streaming from several nodes, it delivers a transition whichever
node sends it, and takes a checkpoint as the lowest the streams have reached: as long as every
height below it was scanned by at least one honest node, nothing below it was left out. A
stream that moves to another node resumes from its own checkpoint, so the heights below it
count as scanned by the node it left. Each stream sends its node the whole list of filters, so
every node read from sees what the client watches together.

Delivery is at least once: a client that must not act on a transition twice keys what it does
by block height and `stateTransitionHash`. A transition shows what executed, not the state
now: act on it after reading the state it changed with a proved query, and catch up after
being offline from a proved read's `metadata.height + 1`.

The Rust SDK verifies every proof when it verifies proofs (the default), fetching the key of a
quorum its context provider has not cached as every other proved read does, and bans a node
that sends a proof that does not hold, or none where one is due. A transition the quorum signed
that the SDK cannot decode ends the subscription: no node can send one it reads, and the SDK
must be upgraded. It reads two streams at once by default (`SubscriptionConfig::sources`, 1 to
4), each resumed on its own, and merges them as above. It does not deliver again a transition
another stream sent while it remembers that transition: it remembers up to 10,000 delivered
above the checkpoint, and forgets the one delivered first when it is full. Every stream starts at the same height: the one asked for, or when none is, the
block after the newest one a proved read shows, so no node's opening checkpoint decides where
the streams start. Nothing below that height is delivered. A stream that opens on a node
another stream reads from opens again, up to 4 times in a row, and then shares that node, so
streams share one when the SDK's active set of nodes is smaller than the number of streams, or
the opens keep landing on taken ones. Once a node refused the height a stream resumes from, an
open on a taken node is held, unread, while the stream probes for a node of its own: once for
each distinct node that refused that height, until the height moves, and not after 4 refusals
of it, repeats included, half the refusals that end the subscription. A probe that reaches a
node of its own reads from it, and the held stream is dropped once that node moves the height.
A probe that gives no node of its own (refused, failing or ending without moving the height,
or landing on a taken node) has the stream read the held one at once, rather than open it
again, once no other stream reads from the held node, without spending a probe. Otherwise the
stream probes again while a probe is left, a node refusing the height for the first time giving
one more, and reads the held one when none is, as a node near the edge of its replay window may
not admit the height a second time. The nodes come from one rotation
that every request of the SDK moves on, so streams reading from distinct nodes is best effort.
Nodes differ in how far their state has come: once a node
has opened another stream of the subscription, a node that refuses a stream with `NOT_FOUND` or
`OUT_OF_RANGE` is passed over like one that lacks the heights, up to 8 nodes in a row. The read
for a live start asks for a proof even when the SDK does not verify proofs, as the protocol
gate's probe does.

## Internal Implementation

DAPI (`rs-dapi`, `services/platform_service/subscribe_to_events`) serves the stream
from the Tenderdash block store, not Drive. Every subscription walks committed heights in order
with its own cursor, up to the highest height whose execution results are saved; history and new
blocks are read the same way, and new-block events only wake the scan, so a missed event cannot
lose a block. A height is never skipped: a transaction the node cannot decode, a protocol version
it does not know or a pruned height ends the stream there (resume on an upgraded or archival
node). Filters are resolved once, against the data contracts Drive holds when the subscription
starts, by `dash_platform_queries::subscriptions`.

The proof of a block is read with Tenderdash's `commit` call, only for a block with a match or
a checkpoint, and is shared by every subscription. The paths of each executed transaction are
computed once, when its block is read, together with the roots they lead to. Before a block's
matches leave, the node checks once that the signed header carries those roots and the
height, time and protocol version of the block it read. When Tenderdash's answers disagree the
stream ends with `UNAVAILABLE` rather than send a proof clients would refuse.

Reads and matching are bounded work. A Tenderdash call keeps its place among the 8 in flight
until Tenderdash has answered it, whether or not a stream still waits for it; a stream waits
30 seconds for a read, from when it asks, and then ends. Blocks are decoded and matched on the
blocking pool, and a subscription holds a decoded block only while it has one of two places
to match it. While the node cannot read its chain tip for 30 seconds,
streams that have caught up end and new ones are refused: a checkpoint then would say the
chain is quiet, which the node does not know.

**Limits** (per node): 256 subscriptions, 16 per client address (IPv6 per /48), 8 Tenderdash
RPCs in flight across all subscriptions; a client that does not read for 60 seconds is
dropped with `RESOURCE_EXHAUSTED`. The gateway ends every stream after 600 seconds; resume from the
highest checkpoint.

**Errors**: `INVALID_ARGUMENT` (malformed or undecidable filter), `NOT_FOUND` (unknown data
contract), `OUT_OF_RANGE` (start height behind the replay window: catch up with a proved read
instead), `RESOURCE_EXHAUSTED` (limits), `FAILED_PRECONDITION` (this node no longer keeps a block, has
not reached the start height yet, or cannot decode a block; another node may serve it), and
`UNAVAILABLE` (the node cannot read from Tenderdash: a read failed or took too long, or the chain
tip could not be read). A client moves to another node on both; only `UNAVAILABLE` says the node
itself is failing.
