# @dashevo/react-native-shielded

The Dash Platform shielded wallet for React Native, and nothing else of
Platform.

It is for a host wallet that wants shielded DASH and has little room for it.
A host that wants identities, names, DashPay or tokens uses
[`@dashevo/react-native-sdk`](../react-native-sdk) instead: that package
carries all of Platform, and its native library is several times the size.

The package started from
[EdgeApp/dash-shielded-native](https://github.com/EdgeApp/dash-shielded-native)
(MIT) and keeps its interface: `Tools`, `makeSynchronizer` and `Synchronizer`.
[What differs](#how-it-differs-from-dash-shielded-native) is listed below.

## What it adds to an app

| | Minimum system | Native library | Compressed as in an APK |
|---|---|---|---|
| Android arm64-v8a | Android 9 (API 28) | 20.4 MB | 10.6 MB |
| Android armeabi-v7a | Android 9 (API 28) | 16.3 MB | 9.7 MB |
| iOS arm64 | iOS 15.6 | 48.1 MB static archive, before linking | not measured |

## Using it

```ts
import { makeSynchronizer, Tools } from '@dashevo/react-native-shielded';

const wallet = await makeSynchronizer({
  network: 'testnet',
  mnemonicSeed,
  account: 0,
  alias: 'main',
  defaultHost: '',
  defaultPort: 0,
});

wallet.subscribe({
  onStatusChanged: ({ name }) => {},        // 'SYNCING' | 'SYNCED' | 'STOPPED'
  onBalanceChanged: ({ availableCredits }) => {},
  onTransactionsChanged: ({ transactions }) => {},
  onUpdate: ({ scanProgress, networkBlockHeight }) => {},
  onError: ({ message }) => {},
});
await wallet.startSync();

const { shieldedAddress } = await wallet.deriveShieldedAddress();

// A transfer to another shielded address: quote the fee, then send.
const { proposalId, feeCredits } = await wallet.proposeTransfer({
  toAddress,
  amountCredits: '100000000',
  memo: 'thanks',
});
const { txid } = await wallet.createTransfer({ proposalId, mnemonicSeed });

// Out of the pool: to a transparent Platform address, or to a Core chain address.
await wallet.unshield(platformAddress, '50000000', mnemonicSeed);
await wallet.shieldedWithdraw(coreAddress, '50000000', mnemonicSeed);

await wallet.stop();
```

Amounts are whole credits as decimal strings. 1 DASH is 100,000,000,000
credits.

The mnemonic is an argument of each call that spends. The library keeps no
copy between calls.

`Tools` holds what needs no open wallet: `isValidAddress`,
`deriveShieldedAddress`, `deriveViewingKey`, `warmUpProver`, `isProverReady`.
Building the proving key takes a few seconds, once per process; call
`warmUpProver` ahead of the first spend so the spend does not wait for it.

### When a spend fails

`createTransfer`, `unshield` and `shieldedWithdraw` reject with a
`DashShieldedError`. Its `code` is what the wallet knows about the payment,
and a host must act on it instead of guessing:

| `code` | Meaning |
|---|---|
| `NOT_SENT` | Nothing was sent, so trying again cannot pay twice. |
| `MAYBE_SENT` | The spend may have been sent and may still execute. Wait for it to appear in the history, and do not send it a second time. |
| `SHIELDED_ERROR` | A failure of a call that moves no value, or of a call that never reached the native module. |

With `NOT_SENT`, `retryable` says whether the same call can still go through. A
`createTransfer` that is not retryable needs a new proposal: usually the wallet's
notes changed since the quote.

### A transfer that may have been sent holds the wallet

After a `createTransfer` that ended with `MAYBE_SENT`, the wallet refuses another one with
`NOT_SENT` until a sync settles the first: it was paid, or it never can be. `transferHold` says
what holds the wallet. A user who checked and does not want to wait can end it:

```ts
const { transfers, unreadable } = await wallet.transferHold();
// After telling the user that the earlier transfer may still be paid, so another can pay twice:
for (const transfer of transfers) {
  await wallet.releaseTransferHold(transfer, true);
}
// A saved transfer that cannot be read is not in the list, and no sync can settle it:
if (unreadable) {
  await wallet.releaseUnreadableTransferHold(true);
}
```

The wallet keeps the hold across a restart, so keep no record of it.

### After a spend

For a few seconds after a spend the balance is lower than it will be: the
notes it spent are gone at once, and its change comes back with the next sync
pass.

### When JavaScript is reloaded

The native module gives up the wallets it opened, and `makeSynchronizer` in the
new instance waits until they are closed. A payment that was under way is
finished first; its answer is lost with the old instance, so look for it in the
history.

### Networks

`mainnet` and `testnet` use the SDK's own node list, and `defaultHost` and
`defaultPort` are not used. `devnet:<name>` opens a devnet through the one
node named by `defaultHost` and `defaultPort`.

## What it does not do

- **Fund the pool.** Moving DASH from the Core chain into the pool needs a Core
  chain transaction, and this package has no Core chain client. Value arrives
  by a transfer from another shielded wallet.
- **Anything else of Platform**: no identities, names, DashPay or tokens.
- **Remember how far it scanned.** Every `initialize` scans the pool from its
  first note ([dashpay/platform#7935](https://github.com/dashpay/platform/issues/7935)).

## Installing

The native library is not in git. Build it before a host app is built against a checkout:

```bash
npm install
npm run build:android    # android/src/main/jniLibs
npm run build:ios        # ios/vendor
```

Both need Rust with the targets named in
[`rs-shielded-wallet-ffi/build_native.sh`](../rs-shielded-wallet-ffi/build_native.sh);
Android also needs an NDK and `cargo-ndk`, iOS needs Xcode.

Build again after a change of `rs-shielded-wallet-ffi`: `npm pack` refuses a library
that was built from another version of it. A release always builds anew.

A host app needs React Native 0.86 or newer with the new architecture.

**Android.** `minSdkVersion` 28 or higher. Wallet files are in the app's
`noBackupFilesDir`, which Android leaves out of backups. Only `arm64-v8a` and `armeabi-v7a`
are built, so on an x86_64 emulator every call rejects with `SHIELDED_ERROR`.
The package ships its own R8 rules.

**iOS.** `platform :ios, '15.6'` or higher in the Podfile. Only an arm64
simulator is built, so the pod excludes x86_64 simulator builds. The static
library carries its own SQLite and `blst`; a host that links another static
copy of either should check for duplicate symbols.

## How it differs from dash-shielded-native

- The Core chain calls are gone: `coreReceiveAddress`, `startCoreSync`,
  `coreBalance`, `shieldFromAssetLock`, `trackedAssetLocks`,
  `resumeShieldFromAssetLock`.
- `createTransfer` rejects when it fails, with a `code` that says whether the
  transfer was sent. It no longer resolves with `{ errorMessage }`.
- `proposeTransfer` quotes the fee the wallet will pay for the notes it would
  spend now, and `createTransfer` is refused before anything is sent when the
  wallet's notes changed since.
- A memo is written in Platform's memo format, so another Dash wallet reads it
  as text.
- The callbacks of `subscribe` are called when what they report changes, not
  on every poll. A failed sync pass arrives through `onError`.
- `scanProgress` is the share of the sync pass's commitments already in the
  wallet's tree.
- A history entry has a `status` and a `direction`. Its `blockTimeInSeconds` and
  `minedHeight` are absent when unknown, where Edge's were 0.
- A history entry's `toAddress` is an address of its kind: shielded for a
  transfer, Platform for an unshield, Core chain for a withdrawal.
- `initialize` fails when the stored wallet cannot be loaded, and refuses a
  mnemonic that is not the stored wallet's.
- The native module is a Turbo Module named `DashShielded`. There is no Node
  entry point.

## Development

```bash
npm run typecheck
npm run lint
npm test
```

The tests run in Node against a mock of the native module.
