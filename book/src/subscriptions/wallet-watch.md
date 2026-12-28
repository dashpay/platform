# The Wallet's Stream Watch

The platform wallet (`rs-platform-wallet`) syncs DashPay contact requests, its contacts'
profiles and Platform address balances by polling on a timer. From protocol version 16 it also
keeps one event subscription, the **state transition watch**, on what those syncs read and on
the wallets' own identities. A match wakes the sync it concerns at once, and while the stream
works the timers only run as a backstop. The Swift, Kotlin and React Native wallets get this
from Rust without any code of their own.

The watch is a trigger, not a source of data. A match only starts a sync, and the sync reads
proved state as it always does. That is why the watch can start live, does not save a resume
height, and never has to trust which filter a node says matched.

## What it watches

The watch starts when the DashPay sync or the Platform address sync starts its loop. It reads
what the running syncs cover, across every loaded wallet:

| Sync | Watched while it runs | Filters |
|---|---|---|
| DashPay | New contact requests addressed to any of the wallets' identities | `contactRequest` creates on the DashPay contract where `toUserId` is one of the identities: up to 100 ids per clause, 12 clauses per filter |
| DashPay | Only while an identity has a contact or a pending incoming request: every DashPay profile that anyone creates, replaces or deletes | One filter on the `profile` type of the DashPay contract with the three actions, and no owner |
| DashPay | Everything an identity the wallets own signs, and every credit transfer and top-up to it | Identity filters of up to 64 identities each, either side |
| Platform addresses | Only once the app turns address streaming on: every address the wallets have derived | Address filters of up to 256 addresses each, either side |

The filters must fit one request: 16 filters and 112 KiB at most. Contact requests are added
first, then the profile filter, then the wallets' own identities, then addresses. A kind that
does not fit whole is left out, and its sync keeps polling at its normal pace.

Every 15 seconds the watch reads again what it covers. When the filters it would send have
changed (a wallet loaded, a new identity, a new address derived), it opens a new subscription
from the old one's resume height. Turning address streaming on or off does the same at once.

## How it paces the syncs

While a stream works (it has sent a checkpoint, a match or a resumed event), each sync it
covers is **streamed**: its timer slows to a backstop of two minutes, or the sync's own
interval when that is longer. On a match the watch evaluates the filters itself, against the
proved transition, and wakes the sync whose filter matched.

A woken sync runs at once, and once more five seconds later, because the node it reads from
may not have the block of the match yet. A sync that was woken less than five seconds ago runs
again only when those five seconds have passed. So matches that come close together share a
pass, and something that changes in every block is read every five seconds, not in every block.

When the stream is interrupted, or the subscription ends with an error, both syncs go back to
their normal timers. After an error the watch waits 5 seconds before it subscribes again,
doubling up to 10 minutes while the errors continue, and starts live. It does not go on from
the old resume height, because what ends a subscription (a height no node keeps, or one this
client can no longer verify) would end one resumed there too.

The syncs' own reads cover what happened in between, except for the keys of the wallets' own
identities: the timed read takes them only when the identity's revision moved, and a change of
a key's limits does not move it. So once the new subscription is open, the watch asks for each
of those identities to be read whole. It does the same for its first subscription, as it does
not know what happened before it started.

Below protocol version 16 the subscribe is refused, so the syncs simply keep polling as they
did before.

## Contact profiles

The DashPay sync keeps the profile (name, avatar, addresses) of every established contact and
of every sender of a pending request. Without a stream it reads each of them again once a
minute, with one query per identity and 100 contacts. That query names the contacts.

The profile filter names nobody. It delivers every profile change on the network, and the
wallet looks at who signed each one:

- **Someone else's profile** is dropped after that check. Nothing is read or stored.
- **A contact's or a pending sender's profile** marks that one profile as changed in the block
  the match came from, and wakes only the contact-profile sweep, not the whole DashPay pass.
  The sweep reads the marked profiles with a proof. A read proved below the block of the
  change has not seen it, so the profile stays marked and is read again, five seconds later
  and then at every pass, until a read is proved at that block or above. Matches less than
  five seconds apart share a read.

While the stream delivers a contact's changes, its profile is otherwise read only once an hour,
which finds a change a node left out of the stream. The stream delivers a contact's changes
when the cached profile was proved at the block before the stream's first block, or later.
A profile proved earlier, or restored from storage, is read once at the one-minute pace first:
this is what happens after a launch, and after a stream that had to start again live. While the
stream is interrupted, and below protocol version 16, every profile is read once a minute.

A match is small but not free, and its cost follows the network, not the wallet's contacts.
Built with the SDK's proof fixtures, a profile change with a name, a message and an avatar is a
416-byte transition and takes 1.2 to 1.8 kB on the wire with its proofs, by how full its block
is (3.9 kB at most, with the longest avatar URL the contract allows). The checkpoint that
follows its block takes 0.75 kB. The wallet reads from two nodes, so each profile change
anywhere on the network costs a wallet about 4.5 kB while the app runs: 1,000 changes a day
are 4.5 MB a day. A wallet without a contact or a pending request does not subscribe to
profiles at all.

## The wallets' own identities

Another device with the same seed, or another app that holds a key of the identity, can act
for an identity of this wallet. Before the stream, the wallet learned of that at its next
timed pass, and an identity's balance and keys were read only after the wallet's own
operations, or when the app asked.

The watch subscribes to what the identities the wallets own sign, and to what credits them. A
match says what may have changed, and only that is read:

| The transition | What is read |
|---|---|
| Anything the identity signed | Its credit balance (it paid the fee) |
| A credit transfer or a top-up to the identity | Its credit balance |
| A batch with a document of the DashPay contract | And a DashPay pass: its profile, the contact requests it sent, its contact info |
| A batch with a document of the DPNS contract | And a pass of the DPNS sync |
| A batch with a token transition, or a document paid for in a token | And the balances of the tokens the identity watches |
| An identity update, or a key limits update | And its keys |
| A credit transfer to Platform addresses | And a pass of the Platform address sync |
| A shield from the identity, or a batch that uses a token's shielded pool | And a pass of the shielded sync |

A subscription has a limited size, so very many identities do not fit. It has room for 896 own
identities when the wallets observe no others, and for fewer when they observe hundreds more.
When the own identities do not all fit, the wallet is not told what any of them do, and reads
their balances and keys when the app asks, as without a stream.

A read proved below the block of the match has not seen what the match reported, so it stays
owed until a read is proved at that block or above. Several matches of one identity before a
pass make one read.

While the stream reports these, the DashPay sync also reads the credit balance and the
revision of every identity the wallets own, with one proof per identity, every two minutes, and
the identity's keys when the revision moved. That is the backstop for what no match reports
(see below). Without a stream nothing reads an identity on a timer, as before: the wallet's own
operations update it, and the app reads it when it wants to.

A key learned this way is stored without the information that says how to derive it from the
seed: another device may have added a key this wallet cannot derive, and nothing in this read
checks it. A key the wallet already held keeps what it had. No pass completes such a key on its
own. Loading the identity by its index again (`load_identity_by_index`), or a discovery scan
that starts at or below its index, derives the candidate keys, checks each against the key on
Platform, and stores the ones that are the wallet's with that information.

### What this wallet did itself

The wallet's own operations already apply what they changed, so their matches must not start
the same reads again. The SDK keeps the ids of the transitions it sent, in memory, and the
watch asks it about each match:

- **The SDK was given a result that proves the transition executed.** The operation that sent
  it stored the documents, names and keys it changed, so those are not read. Two seconds after
  the watch sees that the result is there, it asks for the rest:
  - the balances of the identities involved. A balance the wallet already holds, proved at the
    block of the match or above, is not read, so nothing is read for the sender. The recipient
    of a transfer between two identities of the wallet is read, because the sending operation
    stores only the sender's balance;
  - token balances, credits to the wallets' own Platform addresses, and shielded notes. No
    sending operation stores those, only their syncs do;
  - keys whose limits were raised. If the app stopped the operation before it stored them, no
    later read would show the change, because raised limits do not move the identity's revision.
- **The SDK is still sending it, or still waiting for its result.** The match waits for that
  to end, for at most 60 seconds.
- **Anything else** is read like another client's transition: a transition the SDK does not
  know, and one it never learned the execution of, because the wait failed, timed out or
  proved only the state the transition affects, or because the app was closed and started
  again. The match is then the only news of it.

A wrong answer can only delay a read, to the two seconds, the 60 seconds, or the next timed
pass. Nothing about it is stored on disk, and the SDK remembers the last 512 transitions.

### What stays unseen until the timed read

A subscription delivers only transitions that executed, and reports a change of an identity's
balance only where the transition itself names it. These show at the two-minute read:

- a transition of the identity that failed and still cost a fee;
- storage refunds, sale proceeds, rewards, and what a gas sponsor paid;
- an identity update that no match reported: the revision shows it. A key limits update does
  not move the revision, so one the stream left out shows only when the identity is read
  whole.

And these the stream does not report either:

- a document or tokens that someone else transfers to the identity: the DPNS and token syncs
  read those at their own pace;
- an identity made from the same seed on another device: discovery finds it.

An incoming credit changes the balance the wallet shows. It does not yet add a "Received" row
to the identity's history: that is tracked in
[#6976](https://github.com/dashpay/platform/issues/6976).

## Turning on address streaming

Address streaming is off by default, on every launch. An app that wants to keep the choice
sets it again on each new manager. It is off by default because of what it reveals:

- **Which addresses belong together.** The subscription names every address the wallets have
  derived, used or not, in one request to each node it streams from, for as long as it runs.
  Platform address sync on its own reads balances in chunks of the address tree that hide each
  address among others (see [BLAST Sync](../sdk/blast-sync.md)), and names an address only
  when it spends from it.
- **Not every balance change.** A failed transition is never delivered, though it can change a
  balance: one spending from the address still pays its fee from it, which only a transition
  signed with the address's key can do, and a failed identity creation from the shielded pool
  credits the fallback address it names. The backstop pass shows both.

Turn it on only where faster balance updates are worth that.

## What the nodes learn

Each node the watch streams from sees all of its filters in one request:

- **Contact requests and own identities:** the identities of every loaded wallet, together.
  The filter on what they sign and receive names only the identities the wallets own, and the
  contact request filter in the same request names the ones they merely observe as well. So a
  node can tell the two apart. Nothing else is new to it, except when the wallets observe so
  many identities that the contact request filter does not fit and is left out: the node is
  then told of the own identities by this filter alone.
- **Profiles:** only that the wallet has at least one contact. The filter is the same for
  every wallet and names no contact. The read that follows a match names the one contact whose
  profile changed, to the node that serves the read; the hourly read names every contact of an
  identity, as the one-minute read does without a stream.
- **Addresses**, when turned on: every address the wallets have derived, as above.

## The calls

| | Rust | Swift | Kotlin | React Native |
|---|---|---|---|---|
| The watch's thread runs | `manager.state_transition_watch().is_running()` | `try manager.isStateTransitionWatchRunning()` | `manager.isStateTransitionWatchRunning()` | `isStateTransitionWatchRunning(managerId)` |
| A working stream covers a running sync | `.is_streaming()` | `try manager.isStateTransitionWatchStreaming()` | `manager.isStateTransitionWatchStreaming()` | `isStateTransitionWatchStreaming(managerId)` |
| Stream addresses too | `.set_stream_platform_addresses(true)` | `try manager.setStreamPlatformAddresses(true)` | `manager.setStreamPlatformAddresses(true)` | `setStreamPlatformAddresses(managerId, true)` |
| Whether addresses are streamed | `.streams_platform_addresses()` | `try manager.streamsPlatformAddresses()` | `manager.streamsPlatformAddresses()` | `streamsPlatformAddresses(managerId)` |

The Kotlin calls are `suspend` functions, and the React Native ones return promises. The
C functions under them are `platform_wallet_manager_state_transition_watch_*` in
`rs-platform-wallet-ffi`.

The sync screens of SwiftExampleApp, KotlinExampleApp and the React Native example show
whether the watch runs and streams, and let you turn address streaming on and off.
