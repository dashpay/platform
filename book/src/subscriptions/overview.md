# How Event Subscriptions Work

An event subscription lets a client hear about state transitions as they are committed,
instead of asking again and again whether something changed. The client sends a list of
filters ("contact requests to my identity", "anything that spends from these addresses"), and
a DAPI node streams back, block by block, every committed transition that matches one of them.

Subscriptions arrive with protocol version 16, and the SDK, not the node, enforces that.
Before it opens a stream, every SDK checks that the network runs protocol version 16 and
refuses with `ProtocolVersionNotActive` until it does. When no verified answer has shown the
network's version yet, it asks with one proved query; an SDK pinned to an older protocol
version is refused without asking. A node of an older release does not know the
`subscribeToEvents` method at all. A node of the new release answers it even before protocol
version 16 activates, so a client that calls the method directly, without an SDK, gets no such
refusal.

A subscription tells a client *that* something happened. It does not replace proved reads: a
transition shows what executed, not the state now, so an app that acts on a match reads the
state it changed with a proved query first. The usual pattern is to let matches trigger those
reads, and to poll them on a timer only while the subscription cannot stream.

This chapter explains what a subscription delivers and how far each part of it can be trusted.
[Subscribing from Each SDK](sdks.md) shows the calls in Rust, JavaScript, Swift, Kotlin, React
Native and C, and [The Wallet's Stream Watch](wallet-watch.md) shows how the platform wallet
uses a subscription to wake its syncs.

## The pieces

```mermaid
sequenceDiagram
    participant App
    participant SDK as Rust SDK
    participant A as DAPI node A
    participant B as DAPI node B
    participant TD as Tenderdash block store
    App->>SDK: subscribe_to_events(filters, from)
    SDK->>SDK: check protocol version 16 (proved read, unless already known)
    par two sources
        SDK->>A: subscribeToEvents(filters, from)
        A->>TD: read blocks from `from`, in order
        A-->>SDK: checkpoint, matches, checkpoints...
    and
        SDK->>B: subscribeToEvents(filters, from)
        B->>TD: read blocks from `from`, in order
        B-->>SDK: checkpoint, matches, checkpoints...
    end
    SDK->>SDK: verify proofs, merge, drop repeats
    SDK-->>App: StateTransition / Checkpoint / Interrupted / Resumed
```

- **DAPI** (`rs-dapi`) serves the stream from the Tenderdash block store, not from Drive. It
  walks committed heights in order and sends each match with the quorum's signature of its
  block.
- **The filters** live in `dash-platform-queries` (`dash_platform_queries::subscriptions`).
  The SDK builds them, and DAPI checks and evaluates them with the same code.
- **The Rust SDK** (`Sdk::subscribe_to_events`) reads from two nodes at once by default,
  verifies every proof, merges the two streams and reconnects on its own. Every other SDK
  wraps it and decides nothing itself.

## Filters

A subscription carries 1 to 16 filters. A transition is delivered when it matches **any** of
them, and every constraint inside one filter must hold. A filter is one of three kinds.

**Documents** match document transitions, inside batch transitions, on one data contract:

| Field | Meaning |
|---|---|
| `dataContractId` | The contract. Required. |
| `documentTypeName` | One document type. Left out: every type of the contract, and the actions may then carry no clauses. |
| `batchOwnerId` | Only batches this identity signed. |
| `actions` | Up to 12 alternatives. Left out: every document transition on the contract. |

Each action names one of `create`, `replace`, `delete` (an indexOnly delete included),
`transfer`, `updatePrice` or `purchase`, and can narrow it further:

| Constraint | Applies to | Limit |
|---|---|---|
| `newDocumentWhere` | `create` and `replace`: clauses on the document data the transition carries, typed like `getDocuments` where clauses | 16 clauses |
| `originalDocumentWhere` | The document before the transition: only `$id` (`==` or `in`), except the delete of an indexOnly document, which carries its values | 16 clauses |
| `ownerIds` | `transfer`: the recipient; `purchase`: the buyer | 64 ids |
| `price` | `updatePrice`: a clause on the new price | 1 |

A filter without `actions` also delivers an **erase**, the purge of a deleted document's
retained revisions. No action names an erase, so a filter that lists actions never delivers
one.

**Addresses** match transitions that name one of up to 256 Platform addresses, on one side:
`any` (the default), `sender` (an address input the transition spends) or `recipient` (an
address it names as an output or change output). A recipient is credited what execution
leaves for it, which can be nothing: a shield from an asset lock names where its surplus goes
and may leave none.

**Identities** match transitions that one of up to 64 identities is part of, on one side, with
the same roles as addresses. Each side is a closed list:

| Role | Matches | Transitions |
|---|---|---|
| `sender` | The identity that signed the transition | `Batch` (every document and token action), `DataContractCreate`, `DataContractUpdate`, `ContractUserModeration`, `ContractFeeClaim`, `SmartContract`, `IdentityCreditWithdrawal`, `IdentityUpdate`, `IdentityKeyLimitsUpdate`, `IdentityCreditTransfer`, `IdentityCreditTransferToAddresses`, `ShieldFromIdentity`, `MasternodeVote` (the voter identity) |
| `recipient` | The identity the transition credits | `IdentityCreditTransfer` (its `recipient_id`), `IdentityTopUp`, `IdentityTopUpFromAddresses` and `IdentityTopUpFromShieldedPool` (their `identity_id`) |
| `any` (the default) | Either side | Both lists |

With `any`, a wallet hears that one of its identities did something on another device, or was
sent credits. It does not hear of everything that changes an identity:
[What matching can see](#what-matching-can-see) lists what stays unseen.

[`subscribeToEvents`](https://github.com/dashpay/platform/blob/v5.2-dev/packages/dapi/doc/endpoints/streams/subscribeToEvents.md)
says which credited amounts can be computed from the transition, and how: all but an
asset-lock top-up's, which carries neither its fee nor what is left of the lock. So far only the
Rust SDK builds this filter. The other SDKs refuse it, and adding it to them is tracked in
[#7429](https://github.com/dashpay/platform/issues/7429).

A node checks the filters once, against the contracts it holds when the subscription starts,
and refuses a malformed one, or one whose answer a transition cannot show, with
`INVALID_ARGUMENT`, and an unknown contract with `NOT_FOUND`. What can be told without the
contract (the counts, clauses without a document type, clauses the action does not take) the
SDK refuses by the same rules before it sends anything. A filter is bound to the
contract version it was checked against. From protocol version 14 on, a contract update cannot
change what that filter reads.

### What matching can see

Filters are evaluated against what a transition itself says, so some questions cannot be
asked:

- **The document before a change.** Of a document before a replace, delete, transfer, price
  update or purchase, only its `$id` is known. A query's result set cannot be kept up to date
  from transitions alone: track the ids of the documents that matched, and filter later
  actions by `$id`.
- **What code does.** The documents a [contract with code](../smart-contracts/overview.md)
  writes in a call or in a scheduled call, and the credits it pays, are in no transition, so no
  filter delivers them. The caller learns the outcome from the call's receipt; everybody else reads
  the documents or the balance.
- **Shielded parties.** The senders and recipients of shielded transfers are not public.
- **Failed transitions.** Only transitions that executed successfully are delivered, never
  one that failed, even one that was charged a fee. A failed transition can still change the
  balance of an address it names: the fee taken from an address input, or the address
  credited when an identity cannot be created from the shielded pool. A wallet learns of
  those from `getRecentAddressBalanceChanges` or a proved balance read, not from the stream.
  A failed transition can also cost the identity that signed it a fee, which only a proved
  read of its balance shows.
- **Identities a transition does not sign for or credit by name.** An identity filter does not
  report the creation of an identity or its starting balance, moderator-pot payouts, storage
  refunds, sale proceeds paid to a seller or contract owner, or what a gas sponsor (the
  contract owner who pays the gas of someone else's batch) pays. Nor does it report who paid
  for a top-up, or an identity that someone else's transition names without crediting it, such
  as the recipient of a document or of tokens. On a contract the client knows, a document
  filter with `ownerIds` covers the documents.

## The stream

A stream is a sequence of two kinds of message:

- **a state transition**: its block height, time and protocol version, its hash (SHA-256 of
  its bytes, the Tenderdash hash), the transition itself, which filters it matched, which
  positions of a batch matched, and its proofs;
- **a checkpoint** at a height `h`, which says: every match from the start of the stream
  through height `h` was sent.

The first message is always a checkpoint, at the height before the first block scanned. After
that a checkpoint follows every block with a match, and one comes every 10 seconds while
nothing matches, so a quiet stream is still visibly alive.

### Where a stream starts and resumes

`fromBlockHeight` is the first height to scan, inclusive. A node accepts a height up to
50,000 blocks behind its tip and up to 1,000 ahead of it. Left out, the stream starts live:
the Rust SDK reads the newest block with a proof and starts every source at the block after
it, so no single node decides where the subscription starts.

After a checkpoint at `h`, the place to resume from is `h + 1`. Any end of a stream means the
same thing, a clean end included (the gateway ends every stream after 600 seconds): resume
from the highest checkpoint. The SDK does this itself, possibly on another node. It also
exposes the height as `resume_height()` (`resumeHeight` in the other SDKs), so an app can save
it and continue from it after a restart.

The resume height **only rises**. A node whose chain is a few blocks behind starts at its own
tip, below the height asked for, and sends matches the client may already have. The SDK keeps
the higher height it holds rather than step back to that node's checkpoint, which could ask
other nodes for a height they no longer replay. The checkpoints an app is given rise too,
which makes the last one safe to save.

### Delivery is at least once

A transition can arrive twice: after a reconnect, and when two sources both send it. The SDK
drops a repeat it remembers (up to 10,000 delivered above the checkpoint), but an app that must
not act twice keys what it does by `(blockHeight, stateTransitionHash)`.

To catch up after being offline longer than the replay window, read the state with a proved
query and subscribe from that read's `metadata.height + 1`.

## How far to trust it

With proofs on (the default in every SDK), every block the stream names comes with the
quorum's signature of it, in the form `getBlocks` returns when asked to prove
(`TenderdashBlockProof`).

| What | Proved? |
|---|---|
| A delivered transition executed, successfully, in the block the quorum signed at its height | Yes: its hash leads along `transactionProof` to the header's `dataHash`, and its result along `resultPath` to `resultsHash` |
| Its block height, time and protocol version | Yes: they must be the signed header's |
| A checkpoint's height exists | Yes, except a checkpoint at 0 and the first checkpoint of a stream, which are only places to start from |
| Which filters it matched (`matchedFilters`) and which batch positions | **No**, the node's word. Code that relies on a particular filter evaluates the proved transition itself |
| Nothing was left out below a checkpoint | **No**: a node can skip a match, and no proof shows it |

The SDK bans a node that sends a proof that does not hold, none where one is due, or anything
else invalid (a wrong hash, an index out of range, a checkpoint that goes down), and resumes
elsewhere.

**Completeness comes from several sources.** Because a node can leave a match out, the Rust
SDK reads from two nodes at once by default (`SubscriptionConfig::sources`, 1 to 4). It
delivers a transition whichever node sends it first, and gives a checkpoint only once every
source has scanned through its height. As long as every height below a checkpoint was scanned
by at least one honest node, nothing below it was left out. A single source misses whatever
its node skips. The SDK tries to put each source on a node of its own, but it draws them from
its rotation of nodes, so with few live nodes, sources share one.

**Privacy.** Each stream sends its node the whole list of filters, so every node read from
learns what the client watches together: which contract and identity, or which addresses and
identities belong to one wallet.

A transition the quorum signed that the SDK cannot decode ends the subscription: no node can
send one this SDK reads, so the SDK must be upgraded.

## Interrupted and resumed

The subscription gives **Interrupted** once every source reaches the limit
(`interrupted_after_failures`, default 3) on either of two counts.

- Each failed or refused open and each broken stream counts as a failed attempt.
  Any valid message resets this count.
- A source separately counts messages it cannot verify because the SDK lacks a Platform
  quorum key. This count resets when the source advances its resume height or verifies a
  message at or above the highest block it refused. Replaying an earlier checkpoint
  leaves the count intact. A temporary outage of the local key source counts only as
  a failed attempt.

Keep reading the subscription so it can reconnect. The wait doubles from 1 second up to
30 seconds (`max_backoff`). Poll the watched state with proved queries until **Resumed**.
A lagging node can still send a match at or below the last checkpoint during an interruption.
Process the match and keep polling.

The SDK gives **Resumed** once any source is below the limit on both counts.
A match above the last checkpoint can also end an interruption. If the SDK has no
record of delivering that match, it clears the missing-key counts for all sources
and gives **Resumed** before the match.

## When a subscription ends

Reconnects never end a subscription; an error does, and every later read fails too. The
errors are:

- the request was refused: a network not yet at protocol version 16, a filter or a setting
  the SDK does not take, an unknown contract, or a start height behind the replay window;
- a transition the SDK cannot decode;
- the SDK is not configured to verify the proofs it requested;
- the key of the quorum that signed a block to read did not become available in time. A key
  source may serve only recent quorums, so a subscription resumed from an old height can be
  unable to verify its first blocks. A source gives up once it has been refused for missing keys
  for 5 minutes, a proved read of a later block verifies, and the block is refused once more
  after that read: until then the key source may only be behind. The subscription ends when
  every source has given up. While one can still stream, its transitions are delivered and the
  checkpoint waits;
- 8 nodes in a row passed over, because they lack the heights asked for or refuse what
  another source's node serves.

After an error, open a new subscription from the resume height. When that height has left the
replay window, or its quorum key is not available, catch up with a proved read instead and subscribe
from the height after that read's: the old height ends every subscription the same way. An app
that does not want to wait out the 5 minutes can do that as soon as it is interrupted.

## The server side

DAPI keeps a cursor per subscription and walks committed heights in order, up to the highest
height whose execution results are saved. History and new blocks are read the same way; a
new-block event only wakes the scan, so a missed event cannot lose a block. A height is never
skipped: a transaction the node cannot decode, an unknown protocol version or a pruned height
ends the stream there, and the client resumes on another node.

The proof of a block is read once, only for a block with a match or a checkpoint, and shared
by every subscription. Before a block's matches leave, the node checks that the signed header
carries the roots and the height, time and protocol version of the block it read, and ends
the stream with `UNAVAILABLE` rather than send a proof clients would refuse.

Limits per node:

| Limit | Value |
|---|---|
| Subscriptions | 256 |
| Subscriptions per client address (IPv6 per /48) | 16 |
| Tenderdash reads in flight, across all subscriptions | 8 |
| Wait for one Tenderdash read | 30 seconds |
| A client that reads nothing | dropped after 60 seconds with `RESOURCE_EXHAUSTED` |
| Stream length (gateway) | 600 seconds, then resume from the highest checkpoint |
| Replay window | 50,000 blocks behind the tip, 1,000 ahead |

The node's errors, and what the SDK does with each:

| Code | Meaning | SDK |
|---|---|---|
| `INVALID_ARGUMENT` | Malformed or undecidable filter | Ends the subscription |
| `NOT_FOUND` | Unknown data contract | Ends the subscription, unless a node already serves another of its sources: then this node is only behind, and is passed over |
| `OUT_OF_RANGE` | Start height behind the replay window | The same: ends it (catch up with a proved read), or passes the node over |
| `RESOURCE_EXHAUSTED` | A limit above | Moves to another node |
| `FAILED_PRECONDITION` | This node lacks a block, has not reached the start height, or cannot decode a block | Moves to another node |
| `UNAVAILABLE` | The node cannot read from Tenderdash | Moves to another node |

## Where the code lives

| Part | Location |
|---|---|
| gRPC call | `subscribeToEvents` in `packages/dapi-grpc/protos/platform/v0/platform.proto` |
| Server | `packages/rs-dapi/src/services/platform_service/subscribe_to_events` |
| Filters, limits, matching | `packages/dash-platform-queries/src/subscriptions` |
| Block proof checks | `drive_proof_verifier::block_proof` (`packages/rs-drive-proof-verifier`) |
| Rust SDK | `packages/rs-sdk/src/platform/subscriptions.rs` |
| Wallet watch | `packages/rs-platform-wallet/src/manager/state_transition_watch.rs` |
| Endpoint reference | `packages/dapi/doc/endpoints/streams/subscribeToEvents.md` |
