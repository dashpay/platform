# The Wallet's Stream Watch

The platform wallet (`rs-platform-wallet`) syncs DashPay contact requests, its contacts'
profiles and Platform address balances by polling on a timer. From protocol version 16 it also
keeps one event subscription, the **state transition watch**, on what those syncs read. A match
wakes the sync it concerns at once, and while the stream works the timers only run as a
backstop. The Swift, Kotlin and React Native wallets get this from Rust without any code of
their own.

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
| Platform addresses | Only once the app turns address streaming on: every address the wallets have derived | Address filters of up to 256 addresses each, either side |

The filters must fit one request: 16 filters and 112 KiB at most. Contact requests are added
first, then the profile filter, then addresses. A kind that does not fit whole is left out, and
its sync keeps polling at its normal pace.

Every 15 seconds the watch reads again what it covers. When the filters it would send have
changed (a wallet loaded, a new identity, a new address derived), it opens a new subscription
from the old one's resume height. Turning address streaming on or off does the same at once.

## How it paces the syncs

While a stream works (it has sent a checkpoint, a match or a resumed event), each sync it
covers is **streamed**: its timer slows to a backstop of two minutes, or the sync's own
interval when that is longer. On a match the watch evaluates the filters itself, against the
proved transition, and wakes the sync whose filter matched.

When the stream is interrupted, or the subscription ends with an error, both syncs go back to
their normal timers. After an error the watch waits 5 seconds before it subscribes again,
doubling up to 10 minutes while the errors continue, and starts live: the syncs' own reads
cover what happened in between.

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

- **Contact requests:** the identities of every loaded wallet, together.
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
