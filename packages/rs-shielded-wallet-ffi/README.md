# shielded-wallet-ffi

The Dash Platform shielded wallet as one small native library, `libdashshielded`.

It is for a host wallet that wants shielded DASH and nothing else of Platform,
and has little room for it. A host that wants identities, names, DashPay or
tokens uses the Swift, Kotlin or React Native SDK instead: those carry all of
Platform, and are several times the size.

The crate started from
[EdgeApp/dash-shielded-native](https://github.com/EdgeApp/dash-shielded-native)
(MIT, Copyright (c) 2026 Airbitz, Inc.) and keeps the names of its calls. It is
not a drop-in replacement: a host generates the Kotlin or Swift again from this
crate's interface, and adapts to [what differs](#how-it-differs-from-edges-module).
UniFFI compares the two when the library loads, so bindings of another version
fail there instead of calling it wrongly.

## What it does

The calls on a wallet are methods of a `WalletHost`, one user of the library,
such as one React Native instance. The wallets a host opens are its own: for
another host the alias is not open. The other calls are plain functions.

| Call | What it does |
|---|---|
| `set_document_directory` | Where wallet files go, as `<network>/<alias>` under it. Call it before `initialize`. |
| `initialize` | Opens the wallet of a mnemonic under an alias, restoring what an earlier run stored. |
| `start_sync`, `stop_sync` | The background scan for the wallet's notes, once a minute. It starts at once, unless the wallet caught up with the pool in the last 30 seconds. |
| `poll` | Sync state, balance and history as the wallet holds them. Makes no request. |
| `derive_shielded_address` | The wallet's shielded address. |
| `propose_transfer` | The exact fee of a transfer to a shielded address, and an id to send it with. |
| `create_transfer` | Sends a proposed transfer. |
| `unshield` | Moves shielded value to a transparent Platform address. |
| `shielded_withdraw` | Moves shielded value to a Core chain address. |
| `platform_receive_address` | A transparent Platform address of this wallet, for an unshield. |
| `is_valid_address`, `derive_viewing_key`, `derive_shielded_address_from_seed` | Checks and derivations that need no open wallet. |
| `warm_up_prover`, `is_prover_ready` | Builds the proving key ahead of the first spend. |
| `stop` | Closes the wallet and releases its files, after the calls under way are done. After an error the wallet is still held: call it again. If it never succeeds, the store lost a write for good, and only a restart of the process frees the alias. |
| `abandon` | For a host that goes away for good, such as a React Native instance that is reloaded: closes the wallets it opened, without waiting, and opens none any more. Another host's `initialize` of such an alias waits for it. Letting go of the host's last reference does the same. |

Every call blocks its thread until it returns, so a host calls them off its
main thread. The work itself runs on the library's own threads, which have an
8 MB stack, so the calling thread's stack size does not matter. The interface is [`src/dash.udl`](src/dash.udl); UniFFI generates
the Kotlin and Swift for it.

The mnemonic is a parameter of each call that spends. The library keeps no
copy between calls.

A failed call throws `DashError`. For a call that spends, the variant says
what the wallet knows about the payment:

| Variant | Meaning |
|---|---|
| `NotSent` | Nothing was sent, so trying again cannot pay twice. `retryable` says whether trying again can work. For `create_transfer` it says whether the same proposal can still be sent; if not, make a new one. |
| `MaybeSent` | The spend may have been sent and may still execute. Wait for it to appear in the history, and do not send it a second time. |
| `Internal` | Any other failure, and every failure of a call that moves no value. |

## What it does not do

- **Fund the pool.** Moving DASH from the Core chain into the pool needs a Core
  chain transaction, and this library has no Core chain client. Value arrives
  by a transfer from another shielded wallet.
- **Anything else of Platform**: no identities, names, DashPay or tokens.

## How it differs from Edge's module

- The Core chain calls are gone (`core_receive_address`, `start_core_sync`,
  `core_balance`, `shield_from_asset_lock`, `tracked_asset_locks`,
  `resume_shield_from_asset_lock`), with the Core chain client behind them.
- `propose_transfer` returns the fee the wallet will pay for the notes it would
  spend now, and `create_transfer` is refused before anything is sent when the
  wallet's notes changed since. Both return records, not JSON text.
- A memo is written in Platform's memo format, so another Dash wallet reads it
  as text.
- The calls on a wallet are methods of a `WalletHost`, where Edge's were plain
  functions that reached every wallet of the process.
- `initialize` uses the SDK's own node list on mainnet and testnet. Its host
  and port name the one node of a devnet (`devnet:<name>`). There is no
  `regtest`: quorum keys come from a quorum service, and a local network has
  none.
- `initialize` fails when the stored wallet cannot be loaded, and refuses a
  mnemonic that is not the stored wallet's.
- A failed spend says whether it was sent (`NotSent`, `MaybeSent`), where
  Edge's gave one error for both.
- A history entry's `to_address` is an address of its kind: shielded for a
  transfer, Platform for an unshield, Core chain for a withdrawal.
- A history entry has a `status` (`PENDING`, `CONFIRMED`, `FAILED`, `UNKNOWN`)
  and a `direction` (`IN`, `OUT`, `SELF`), and its date and height are absent
  when unknown, where Edge's were 0.
- A proposal id is never reused. `create_transfer` with an id it does not hold,
  or on a wallet that is not open, fails as `MaybeSent`: an earlier call may have
  sent it. After `NotSent` the id
  stays valid, or keeps answering `NotSent` when the transfer needs a new quote.
- `poll` reports `scan_progress` as the share of the pass's commitments already
  in the wallet's tree, where Edge's reported 50 while syncing.

## Building

```bash
./build_native.sh android            # arm64-v8a and armeabi-v7a
./build_native.sh ios                # device and simulator
```

Both use the workspace's `release-small` profile: optimised for size, with the
prover's crates kept at full speed, and with unwinding kept so a Rust panic
reaches the host as an error.

Size on Android arm64 at this crate's first version: 20.3 MB, 10.6 MB
compressed as in an APK.

## Testing

```bash
cargo test -p shielded-wallet-ffi
```

The unit tests make no network request. To run the library against a live
network:

```bash
cargo run --release -p shielded-wallet-ffi --features live-example --example live_wallet -- \
    testnet /tmp/shielded-state
```

`SHIELDED_MNEMONIC` names the wallet to open. A third argument spends: `transfer <credits>` to the wallet's
own address, `unshield <credits>` to its own Platform address, or
`withdraw <credits> <core address>`.
