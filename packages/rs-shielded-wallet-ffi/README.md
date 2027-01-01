# shielded-wallet-ffi

The Dash Platform shielded wallet as one small native library, `libdashshielded`.

It is for a host wallet that wants shielded DASH and nothing else of Platform,
and has little room for it. A host that wants identities, names, DashPay or
tokens uses the Swift, Kotlin or React Native SDK instead: those carry all of
Platform, and are several times the size.

The crate started from
[EdgeApp/dash-shielded-native](https://github.com/EdgeApp/dash-shielded-native)
(MIT, Copyright (c) 2026 Airbitz, Inc.) and keeps the names of its calls. It is
not a drop-in replacement: see [what differs](#how-it-differs-from-edges-module).

A host app uses it through the React Native package
`@dashevo/react-native-shielded`, which holds the Kotlin and Swift that call it.

## What it does

The calls on a wallet take a host number first, which `host_new` gives out. A host
is one user of the library, such as one React Native instance. The wallets it
opens are its own: for another host the alias is not open.

| Call | What it does |
|---|---|
| `host_new` | A new host. |
| `set_document_directory` | Where wallet files go, as `<network>/<alias>` under it. In the folder's name, whatever is not a small letter, a digit, `-` or `_` is written as `%` and hex, so no two aliases share files. Call it before `initialize`. |
| `initialize` | Opens the wallet of a mnemonic under an alias, restoring what an earlier run stored. |
| `start_sync`, `stop_sync` | The background scan for the wallet's notes, once a minute. It starts at once, unless the wallet caught up with the pool in the last 30 seconds. |
| `poll` | Sync state, balance and history as the wallet holds them. Makes no request. |
| `derive_shielded_address` | The wallet's shielded address. |
| `propose_transfer` | The exact fee of a transfer to a shielded address, and an id to send it with. |
| `create_transfer` | Sends a proposed transfer. |
| `transfer_hold` | The transfers whose outcome is not known. While there is one, `create_transfer` is refused as `NOT_SENT`. |
| `release_transfer_hold`, `release_unreadable_transfer_hold` | Ends that hold on the user's word, for a listed transfer or for saved ones that do not read back. Cancels nothing: the earlier transfer may still be paid. |
| `unshield` | Moves shielded value to a transparent Platform address. |
| `shielded_withdraw` | Moves shielded value to a Core chain address. |
| `platform_receive_address` | A transparent Platform address of this wallet, for an unshield. |
| `is_valid_address`, `derive_viewing_key`, `derive_shielded_address_from_seed` | Checks and derivations that need no open wallet. |
| `warm_up_prover`, `is_prover_ready` | Builds the proving key ahead of the first spend. |
| `stop` | Closes the wallet and releases its files, after the calls under way are done. After an error the wallet is still held: call it again. If it never succeeds, the store lost a write for good, and only a restart of the process frees the alias. |
| `host_abandon` | For a host that goes away for good, such as a React Native instance that is reloaded: closes the wallets it opened, without waiting, and opens none any more. Another host's `initialize` of such an alias waits for it. |

Every call blocks its thread until it returns, so a host calls them off its
main thread. The work itself runs on the library's own threads, which have an
8 MB stack, so the calling thread's stack size does not matter.

A platform reaches the calls through one of two files, which only convert
arguments and results:

- Swift: the C functions of [`src/c_api.rs`](src/c_api.rs), prefixed
  `dash_shielded_`. The build writes their header, `dash_shielded.h`.
- Kotlin: the JNI functions of [`src/jni_api.rs`](src/jni_api.rs), the static
  methods of the React Native package's `DashShieldedLibrary`.

Nothing checks at run time that a library and its bindings match, so build both
from the same source.

The mnemonic is a parameter of each call that spends. The library keeps no
copy between calls.

A call answers with its result as JSON, or with a code and a reason. For a call
that spends, the code says what the wallet knows about the payment:

| Code | Meaning |
|---|---|
| `NOT_SENT_RETRYABLE` | Nothing was sent, and trying again can work. For `create_transfer`: the same proposal can still be sent. |
| `NOT_SENT` | Nothing was sent, so trying again cannot pay twice, but the same call will not work. For `create_transfer`: make a new proposal. |
| `MAYBE_SENT` | The spend may have been sent and may still execute. Wait for it to appear in the history, and do not send it a second time. |
| `SHIELDED_ERROR` | Every failure of a call that moves no value. |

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
  wallet's notes changed since.
- A memo is written in Platform's memo format, so another Dash wallet reads it
  as text.
- The calls on a wallet name the host that opened it, where Edge's reached every
  wallet of the process.
- The Kotlin and Swift are written by hand over JNI and C, not generated by
  UniFFI, and Android needs no JNA.
- `initialize` uses the SDK's own node list on mainnet and testnet. Its host
  and port name the one node of a devnet (`devnet:<name>`). There is no
  `regtest`: quorum keys come from a quorum service, and a local network has
  none.
- `initialize` fails when the stored wallet cannot be loaded, and refuses a
  mnemonic that is not the stored wallet's.
- A failed spend says whether it was sent (`NOT_SENT`, `MAYBE_SENT`), where
  Edge's gave one error for both.
- A history entry's `to_address` is an address of its kind: shielded for a
  transfer, Platform for an unshield, Core chain for a withdrawal.
- A history entry has a `status` (`PENDING`, `CONFIRMED`, `FAILED`, `UNKNOWN`)
  and a `direction` (`IN`, `OUT`, `SELF`), and its date and height are absent
  when unknown, where Edge's were 0.
- A proposal id is never reused. `create_transfer` with an id it does not hold,
  or on a wallet that is not open, fails as `MAYBE_SENT`: an earlier call may have
  sent it. After `NOT_SENT_RETRYABLE` the
  id stays valid; after `NOT_SENT` the transfer needs a new quote.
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
