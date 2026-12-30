# Time-Range Index TTL

Architecture reference for the `ttl` key of `timeRange` indexes: what it
means, how expired windows are drained, and the invariants every walker
shares. The storage primitive underneath is grovedb's flat-subtree drop
([dashpay/grovedb#848](https://github.com/dashpay/grovedb/issues/848),
landed in grovedb PR #849); see
[the storage section](#grovedb-dependency-flat-subtree-drop).

A document type can also expire whole documents with its own `ttl` keyword; that is a
different mechanism, described in [Document Time To Live](../data-model/document-ttl.md).

## Motivation

A `timeRange` index stores every document once per containing window, and
a ranked one additionally rewrites a per-window secondary on every write.
All of those bytes are billed as **storage** — a price that prepays
~perpetual retention through the epoch-distribution model — even though
windowed data is intrinsically ephemeral: a "posts liked this hour"
bucket is worthless once the trending surface has moved past it. The
result is that the flagship use case (likes feeding a trending index)
pays perpetuity prices for state with a useful life measured in days,
multiplied by the grid's overlap factor.

Nobody cleans this up, either. Deletion costs the deleter processing,
refunds accrue to owners who have no reason to come back for entries this
small, and the state lingers forever.

## Semantics

A `timeRange` index may declare a **time to live**:

```json
"timeRange": { "on": "$createdAt", "range": 3600, "step": 3600, "ttl": 604800 }
```

Entries under this index are queryable until `ttl` seconds past their
bucket's start (the exact expiry boundary remains inclusive). Physical
removal comes later and has no wall-clock deadline. From protocol version
16 expired buckets are drained **after each block's state transitions**,
oldest first, deepest-first, under a per-block operation budget, and the
write that creates a tree under the index prepays its removal. Protocol
versions 14 and 15 drain them **lazily, on write** instead: every state
transition that writes into the index continues draining the oldest
expired bucket under a per-write operation budget, unbilled (see
[Cleanup](#cleanup)). A fully drained
window is provably absent, exactly like a window that never held
documents: a count over it proves zero, and a ranked or having-range
query pinned to it proves an empty page (see the ranked chapter's
pinned-prefix rules). An expired window is **not queryable at all** — `byStart`
rejects starts past the horizon, so the drainage lag is purely internal:
drainage only ever touches expired buckets, which makes every window a
query can address complete. Everything written under the index's
grid-qualified level
bills as **processing, not storage** — including the transitional bytes
— at an ephemeral-bytes rate.

### Why the fee reclassification is honest, not a subsidy

Storage fees prepay retention distributed across future epochs. TTL
indexes instead charge a flat per-byte processing surcharge for their
transitional storage and write amplification. Version 1 caps the queryable
lifetime at **one week** (`SystemLimits::max_time_range_ttl_seconds = 604 800`).
This is an amortized retention model, not a guarantee that physical bytes
disappear within a week: removal is bounded per block (per write through
protocol version 15), so a backlog larger than the bound takes several
blocks to go.

The load-bearing simplification: **TTL'd subtrees never create
refundable storage.** No `StorageFlags`, no owner/epoch refund entries.
That single property pays off three times:

1. the fee reroute needs no refund-ledger reconciliation;
2. cleanup owes nobody anything;
3. deletion needs no byte metering for consensus — which is what makes
   O(1) bucket drops possible at all (see the grovedb dependency).

## Grammar and validation

- `ttl` is an optional key of the `timeRange` map, in seconds, parsed
  into the transform. It is **not part of the grid identity**:
  [`TimeRangeTransform::storage_key`] excludes it, so declaring or
  changing a TTL never forks the storage level, and query-side grid
  matching ([`TimeRangeGridSpec`]) continues to compare
  `(range, step, phase)` only.
- **`ttl ≥ range`.** `$createdAt` is consensus-assigned from block time,
  so writes only ever target windows containing *now*; this invariant
  guarantees no bucket that can still receive entries (or serve as the
  `oldest` selector's window) is ever dropped.
- **`ttl ≤ SystemLimits::max_time_range_ttl_seconds`** (one week in v1).
  The cap is what makes the flat ephemeral-byte rate safe.
- **One TTL per grid per field.** Two indexes bucketing the same field
  with the same grid share one storage level; a differing `ttl` would
  give the shared subtree two conflicting lifecycles. Rejected at
  contract validation.
- Composes with everything the grid already composes with: `countable`,
  the range axes, ranked levels below the bucket, `unique`
  (`range == step`, `$createdAt`), indexOnly document types, and
  `skipIfAbsent` on a property below the bucket (a skipped document builds
  no window under a grid only skip indexes use, and no branch of its own in
  a window it shares).
  `preallocated` stays banned with `timeRange` for the pre-existing
  structural reason.

## Cleanup

### From protocol version 16: after each block

**Queue**: a write that creates a tree in a window (a bucket) under a
TTL'd grid, the window itself or one below it, adds an entry for the window
to the queue of windows, `Misc / W`, in the same batch, unless the queue
holds one already or an earlier write of the batch adds it. The check is
one read, paid by the write, and only a write that creates a tree makes it. The key is the time the window expires (its start plus the `ttl`,
a big endian `u64` of milliseconds), then the contract id, the document
type name, a zero byte and the grid's level key; the value is empty. Keys
sort by expiry time, so the oldest window is first whatever grid it belongs
to. A write into trees that already exist adds nothing. A delete that
prunes a window leaves its entry, so a write that makes the window again
before it expires pays for the trees and not for the entry again.

**Trigger**: after a block's state transitions and its expired documents
(`drain_expired_time_range_windows`, a block end event), Drive reads the
queue entries whose time is strictly below the block time, oldest first
(`Drive::drain_due_time_range_windows`). For each it resolves the grid from
the contract and drains **every** expired bucket of that grid, oldest
first, deepest-first, then removes the entry once nothing expired is left
under the grid. Each tree dropped and each entry removed counts 1 against
`SystemLimits::max_time_range_ttl_drops_per_block` (1,024). When the budget
is spent the block stops; the entry it stopped in stays and the next block
resumes there, because every completed step is a real removal.

No write drains anything (`min_time_range_ttl_drop_operations_per_write` is
`None`), and removal no longer depends on writes: an index that stops
receiving documents loses its expired windows like any other. An entry
whose contract, document type or grid cannot be found, or whose grid
declares no `ttl`, is removed without a drain.

**Prepaid**: nobody is there to pay when a window is removed, so the write
that creates a tree under a TTL'd grid, or a queue entry, pays its removal
as processing when it creates it
(`Drive::add_time_range_ttl_write_operations`):
`FeeTimeRangeTtlVersion::cleanup_processing_cost_per_tree` (1,800,000
credits), plus `cleanup_processing_cost_per_tree_path_level` (50,000) for
every tree on the path from the root of the state to where it is created,
plus `cleanup_processing_cost_per_ranking` (3,200,000) for every ranking its
removal rewrites. A ranked property orders its groups by one aggregate or by
several, each a ranking, and the removal of a group, or of any tree under it,
rewrites the group's row in every one. The numbers come from what the fee schedule prices a removal
at: taking the tree's element out of its parent, the hashes of every tree
above it, and under a ranked property the rewrite of its rankings. A write
into trees that already exist creates none and pays nothing more. A cost
estimate cannot read state, so it counts every tree the write could create;
the estimate stays an upper bound.

A removal also costs more the more groups its window holds by then, which
nobody knows when a group is created, and the longer the values of the
groups are. The numbers are one flat price sized for a large window, a
million groups of 32 byte values (the size of an identifier): a group of a
smaller window prepays more than its removal costs, about three times as
much at 40 groups, and one of a larger window, or with longer values in a
very large one, less. The limit per block, not the price, is what bounds the
work.

**Windows created before protocol version 16** have no queue entry. One
gets an entry when a write adds a tree to it, which the write pays for with
the tree. It is also removed when a later window of its grid expires, since
a drain takes every expired bucket of the grid; that removal prepaid
nothing, and the per-block limit bounds it. A grid in which no write creates
a tree after the upgrade keeps them: one never written again, and one that
only sees writes that create none, such as deletes. No more of them can
appear, since a new window is a new tree and gets an entry, and the first
such entry to come due takes the old windows with it.

**Order**: one queue serves every contract, oldest entry first. A large
backlog in one grid delays the physical removal of other grids' windows,
never what a query can read: an expired window is not queryable either way.

### From protocol version 18: smaller parts of more blocks

Blocks come several times a second and are ordered before they run, so the
end of each has to take a short and known time. The queue, the prepaid
removal and the order of the drain stay as above. What differs:

- **One batch**: a block collects all trees and entries that go and hands
  them to GroveDB in one batch, so each tree above them is written once
  (`drain_due_time_range_windows` 1).
- **No contract is loaded**: an entry of the queue holds the `ttl` of its grid
  in milliseconds, a big endian `u64`, instead of nothing
  (`add_time_range_ttl_write_operations` 1), and what goes with a window is
  read from its trees. For entries from before, which hold nothing, a block
  loads four contracts at most and leaves the rest to the next one.
- **256 in a block** (`max_time_range_ttl_drops_per_block`), and up to 512
  (`max_time_range_ttl_drops_per_late_block`) while the oldest window has
  been expired for more than ten minutes (`late_time_range_ttl_window_ms`).
- **Whoever creates counts the removal**: each tree under a TTL'd grid that a
  document can create, and each queue entry, counts 600 microseconds towards
  the room that its order has (`OrderCosts::expiring_tree`). Later blocks take
  that time, so it does not count towards the 8 seconds that a transition may
  take itself. The trees that the draw of a `sys.random` value creates in the
  next block count with the creation of its document.
- **A limit for one state transition**: all its items together may create
  5,316 trees and entries (`max_expiring_trees_per_transition`), as many as
  the largest document can. One that could create more is refused by the
  mempool (`StateTransitionMaxExpiringTreesExceededError`, 10605), and a
  block leaves it out.
- **Turns**: a transition that takes nearly all the time of an order or more
  runs only in blocks whose height is divisible by 8. One that may create more
  than 900 trees and entries (`max_expiring_trees_in_each_long_turn`) runs only
  where the height is divisible by 32.

So blocks remove at least as much as anybody can create: an order that is
full of documents creates fewer than 256, and all that 32 heights can bring,
with one transition that creates 5,316 and three that create 900, is less than
32 late blocks remove. A test derives this from the constants
(`should_remove_what_expires_as_fast_as_it_can_come`).

After the commit Drive flushes GroveDB before the storage of dropped trees is
freed, when that would take longer than the flush (`clean_up_dropped_trees`
1). Each node does so on its own, and no state root depends on it.

### Protocol versions 14 and 15: on write

**Trigger** — deterministic and write-amortized: **every write** into a
TTL'd index continues drainage of the oldest expired bucket (start
`< block_time − ttl`), deepest-first. Each grid's per-write drop budget is
`max(SystemLimits::min_time_range_ttl_drop_operations_per_write, 2 × overlap × trees)`.
The versioned floor is 32; `trees` bounds everything one document can
create under one bucket: value trees, terminal `[0]` trees, and all
property-name branches in the grid's merged index structure. Shared grids
and deep suffixes are counted. Thus cleanup has capacity above the maximum
tree creation rate, including at the supported overlap of 24.

When nothing is expired, the check is a single bounded range read. Large
expired buckets drain across writes. In a document batch, **all cleanup
runs before any document mutations are generated**, including nested
same-type document groups. Each document earns a budget; conversion then
uses the prepared state without further direct drops. Estimation performs
neither cleanup nor its bookkeeping reads. Drops share the caller's
transaction, so rollback restores both the removed paths and their redo
records.

**Residue** — an index that stops receiving writes retains its remaining
buckets, including any expired backlog, indefinitely.

### At every version

**User deletes and updates of expired documents** — handled at
**full-path granularity**, because a bucket drains piecewise: an entry
whose bucket (or whose group's trees inside a standing bucket) the drain
already took is skipped as cleanly removed; one whose trees still stand
is removed normally, so a not-yet-drained expired bucket never carries
dangling references. Every check is deterministic — it reads consensus
state plus the carried `$createdAt` and block time. Writes never target
expired windows, so an update of a fully expired document simply leaves
it without entries under the TTL'd index. The same holds for an insert
from protocol version 15: a created document's timestamp is the block's,
but the winner of a contest is inserted when the contest ends with the
`$createdAt` it was submitted with, and gets no entry in a window that
has expired by then (under protocol version 14 it is written into it).
An index-only window declaring `outlivesDelete` is not touched by a user
delete at all: its entries stay until this cleanup drops their bucket, and
the delete carries no `$createdAt` when only such windows involve it (see
[Index-Only Document Types](index-only-document-types.md#entries-that-outlive-a-delete-outlivesdelete)).

**Indexes that share windows** — several indexes over one grid share the
trees of the properties they have in common below it. When a document
changes, each TTL'd index sees the operations the others queued for the same
change, as indexes without a TTL do, from protocol version 16 on
(`update_document_for_contract_operations` 3). So a tree they share is
created, kept or removed once. At protocol versions 14 and 15 only an index
the document leaves (`skipIfAbsent`) sees them. A tree the others share can
then stay behind empty until its window is drained, and a replace that
changes a shared property and also brings the document into an index that
skipped it can fail with an internal error, because one index removes a tree
another writes into.

**Per-index semantics** — TTL removes entries from *this index only*.
An indexOnly like whose windowed entries expire keeps counting in the
all-time ranked `byPost` and in `byLiker`; permanence lives where the
contract declares it. Ranked per-window secondaries die with their
bucket — which also caps live leaderboard state at ~`ttl / step` windows
per index.

## grovedb dependency: flat-subtree drop

Dropping a bucket must never put user-scaled work on the consensus path.
The primitive that landed (grovedb PR #849) is the **flat-subtree drop**:
O(1) consensus removal of a subtree *declared to contain no child
subtrees* — an ordinary parent-Merk element delete whose cost is
independent of the subtree's contents — staging a durable redo record
(atomically, outside the root hash) that names every storage prefix the
drop orphaned: the subtree's own and, for indexed primaries, its three
per-axis secondary prefixes. Reclamation is DB-level range tombstones,
drained by `GroveDb::flush_pending_prefix_drops` — idempotent,
crash-safe, snapshot-correct, and never part of consensus cost.

A time-range bucket is *not* flat, so the platform drains it
**deepest-first, one flat unit at a time** (`drain_expired_time_range_buckets`):

1. each group's `[0]` reference tree — flat by construction, and where
   the mass lives — is flat-dropped;
2. the emptied group value tree leaves through the flat drop — or, under
   a ranked (indexed-primary) property-name tree, through grovedb's
   dedicated indexed-tree delete, which mirrors the group out of the
   ranking secondary;
3. the drained property-name tree is flat-dropped (dooming its secondary
   prefixes when ranked);
4. the emptied bucket is flat-dropped.

Every step is O(1) in what the dropped tree holds; it still removes one
element and rehashes every tree above it. The number of steps scales with
the window's distinct groups and is capped by the per-block budget above
(the structure-derived per-write budget through protocol version 15).
Between drains a bucket may stand partially drained. Removal walkers skip
only paths already removed from expired buckets and delete standing
entries normally. The indexOnly delete validation uses the same rule:
every surviving entry must match the full row commitment, including entries
in expired but standing trees. Missing live entries, missing terminal
members in standing trees, and mismatched commitments fail. An
indexOnly contract must retain a timestamp-independent proof index, which
still has to prove the row's membership after all its TTL entries drain.

The flat-drop path-reuse contract (never re-create a dropped path before
its record drains) holds because bucket paths embed their window start,
and writes never target expired windows. The host side:
Drive calls `flush_pending_prefix_drops` after each block's transaction is
committed (`Drive::clean_up_dropped_trees`) and once at startup, completing reclamation a crash
may have interrupted.

## Fee mechanics

Write operations targeting a TTL'd index's subtrees are classified
**ephemeral**: the walkers route them into a separate operation batch
(`LowLevelDriveOperation::EphemeralGroveOperation`), applied after the
standing batch, whose captured cost is consumed on its own terms — added
bytes bill to **processing** at
`FeeStorageVersion::ttl_ephemeral_disk_usage_credit_per_byte`
(270 credits/byte, 1% of the storage rate, ~27× a pro-rata week of
retention) and the storage fee contribution is **zero**. The elements
carry no storage flags, so deletion — the TTL drain or a user delete of
a not-yet-expired document — is basic removal with no refund entries:
there is nothing to refund, which is also where TTL writers collectively
pre-pay the drainage described below. Cost estimation routes through the
same split, so estimated and actual fees stay in the same class.

The walkers' TTL bookkeeping reads are **unbilled** at every version:
their costs go to scratch accounting, never to the triggering user. That
is load-bearing for the `estimated >= actual` fee invariant — the
estimation dry run cannot read state and therefore cannot price
state-dependent work, so billing it only on execution would let a
transition pass validation and then overdraw on apply.

Drainage is unbilled when it runs too, for the same reason, and what
differs between versions is who paid for it beforehand. From protocol
version 16 each tree prepaid its own drop when a write created it (see
[Cleanup](#cleanup)), a charge an estimate can state without reading
state. Through protocol version 15 nothing is prepaid and the drops run
inside whichever write comes next.

## Queries

Unchanged in shape, with one hard rule: on a TTL'd index, **expired
windows are not queryable**. `byStart` resolution rejects any start past
the expiry horizon (the same strictly-below predicate the drain uses),
on the server from committed block time and on the verifier from the
quorum-signed response `time_ms` — so a node cannot serve an expired
window's remnants past a verifying client. The point of the gate is that
a mid-drainage window would otherwise serve a truncated answer that
looks authoritative; rejecting the question is deterministic where
"whatever the drain has left" is not. Because drainage only ever touches
expired buckets, every window the resolver admits is **complete**, and a
window a past drain fully emptied inside its lifetime never existed —
absence proves normally. The relative selectors (`newest` / `oldest`)
can never address an expired window at all (`ttl >= range` guarantees
it).

## Versioning

Removal after each block, the queue of windows and the prepaid removal are
protocol version 16: the `time_range_ttl` document methods of
`DRIVE_VERSION_V11`, `drain_expired_time_range_windows` in
`DRIVE_ABCI_METHOD_VERSIONS_V12`, `max_time_range_ttl_drops_per_block` in
`SYSTEM_LIMITS_V6` and the `time_range_ttl` group of the fee schedule. So is
`update_document_for_contract_operations` 3. The
queue is created with the initial state from that version and on its first
block for a chain that upgrades.

Everything else rides the PV14 grammar, which was unreleased when this landed:
the `ttl` key joined the meta-schema v3 `timeRange` map, the two limits
joined `SYSTEM_LIMITS_V4` in place, and the ephemeral-bytes rate
joined the shared storage fee table directly — no fee-version fork,
because the rate is dead below PV14 (the grammar does not parse, so no
ephemeral-classified operation can exist to read it). No migration
story exists or is needed.
