# The Wallet's Stream Watch

The platform wallet (`rs-platform-wallet`) syncs DashPay contact requests and Platform address
balances by polling on a timer. From protocol version 16 it also keeps one event subscription,
the **state transition watch**, on what those syncs read. A match wakes the sync it concerns at
once, and while the stream works the timers only run as a backstop. The Swift, Kotlin and
React Native wallets get this from Rust without any code of their own.

The watch is a trigger, not a source of data. A match only starts a sync, and the sync reads
proved state as it always does. That is why the watch can start live, does not save a resume
height, and never has to trust which filter a node says matched.

## What it watches

The watch starts when the DashPay sync or the Platform address sync starts its loop. It reads
what the running syncs cover, across every loaded wallet:

| Sync | Watched while it runs | Filters |
|---|---|---|
| DashPay | New contact requests addressed to any of the wallets' identities | `contactRequest` creates on the DashPay contract where `toUserId` is one of the identities: up to 100 ids per clause, 12 clauses per filter |
| Platform addresses | Only once the app turns address streaming on: every address the wallets have derived | Address filters of up to 256 addresses each, either side |

The filters must fit one request: 16 filters and 112 KiB at most. Contact requests are added
first, then addresses. A kind that does not fit whole is left out, and its sync keeps polling
at its normal pace.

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
