# React Native

`@dashevo/react-native-sdk` gives a React Native wallet the calls of this chapter: identities,
names, profiles, shielded payments and contacts. It is a Turbo Module over the Swift SDK
(`SwiftDashSDK`) on iOS and the Kotlin SDK (`org.dashj:dash-sdk-android`) on Android, so a
React Native wallet pays from the shielded pool with the same Orchard prover and the same
checks as a native one.

The TypeScript layer only forwards. It validates nothing, adds no defaults, retries nothing,
caches nothing and holds no keys: the Swift and Kotlin SDKs do all of that, and their errors
reach JavaScript unchanged. What the other pages of this chapter say the SDKs check, they
check here too. This page covers what is particular to React Native: installing, the form
values take across the bridge, the calls for each flow, events and errors.

The module covers more of the two SDKs than this chapter needs: Core sync and payments,
Platform addresses, data contracts and documents, tokens and voting each have a file of calls
in the package's
[`src/`](https://github.com/dashpay/platform/tree/v5.2-dev/packages/react-native-sdk/src).
What it does not do is under [Left out of this version](#left-out-of-this-version).

## Requirements

| | Needs |
|---|---|
| React Native | 0.86 or later, with the new architecture |
| iOS | 18.0 or later. The simulator slice is arm64 only, so an Intel Mac cannot build for the simulator |
| Android | minSdk 29 (Android 10), and 64-bit ABIs only (`arm64-v8a`, `x86_64`). The Orchard prover needs 64 bits, so an `armeabi-v7a` or `x86` split gets no native library |
| Networks | `mainnet`, `testnet` and [a named devnet](#devnets) |

These are the requirements of the Swift and Kotlin SDKs underneath.

## Installing

```bash
npm install @dashevo/react-native-sdk@5.2-dev
cd ios && pod install
```

The tag `5.2-dev` is the newest prerelease of Platform 5.2 on npm.

Autolinking adds the pod `react-native-sdk` and the Android library. The package's version is
the Platform version, and its Android library depends on the Kotlin SDK of the same version.

As this page is written, `org.dashj:dash-sdk-android` is not on Maven Central
([#7159](https://github.com/dashpay/platform/issues/7159)). Until it is, an Android host builds
the Kotlin SDK into its local Maven repository and points the module at that version, as the
[package README](https://github.com/dashpay/platform/blob/v5.2-dev/packages/react-native-sdk/README.md)
describes under "Android: building against a local Kotlin SDK". An iOS host needs nothing
more: the npm package carries the Swift SDK's sources and its `DashSDKFFI.xcframework`.

To run a Platform checkout instead of a release, install the package from it:

```bash
# In the checkout: the iOS library, then the package's types and its iOS vendor folder.
packages/swift-sdk/build_ios.sh --target all
cd packages/react-native-sdk
npm ci
npm run build
npm run prepare:ios -- --local

# In the app:
npm install <checkout>/packages/react-native-sdk
cd ios && pod install
```

`npm run prepare:ios -- --local` copies the Swift SDK's sources and the local
`DashSDKFFI.xcframework` into the package's `ios/vendor/`, which the pod links.

### iOS

- **Frameworks.** In a Podfile that uses `use_frameworks!`, `:linkage => :dynamic` builds in
  Debug and in Release. `:linkage => :static` builds in Release; a Debug build on React
  Native 0.86 also needs React Native's core built from source, by running `pod install` with
  `RCT_USE_PREBUILT_RNCORE=0` in the environment.
- **Three `UserDefaults` keys are taken.** The Swift SDK reads `useDockerSetup`,
  `platformDAPIAddresses` and `platformQuorumURL` from `UserDefaults.standard` when it is
  created, to point itself at a local network. In a host app those are the app's own
  defaults: use these keys for nothing else, or `openManager` connects elsewhere than the
  network it was given.
- **A locked device.** The Swift SDK's Keychain items can be read only while the device is
  unlocked, so calls that sign or read the mnemonic fail while it is locked
  (see [A locked device](#a-locked-device)).

### Android

**Keep the wallet secrets out of backups.** The Kotlin SDK stores the mnemonic and identity
keys encrypted under Android Keystore keys, which never leave the device. A backed-up copy
cannot be decrypted on another device, and a restored one can hide a key that needs repair.
Exclude the store with the rule files the Kotlin SDK ships:

```xml
<application
    android:fullBackupContent="@xml/dash_sdk_backup_rules"
    android:dataExtractionRules="@xml/dash_sdk_data_extraction_rules">
```

`fullBackupContent` applies up to Android 11 and `dataExtractionRules` from Android 12, where
it covers device-to-device transfer too. An app with rules of its own adds the exclusion of
`datastore/org.dashfoundation.wallet.secrets.preferences_pb` (domain `file`) to them instead.
`android:allowBackup="false"` turns cloud backup off as well, but from Android 12 it does not
stop a device-to-device transfer, so it does not replace the rules.

**Choose `androidKeySecurityPolicy` once.** `openManager` passes it to the Kotlin SDK's
`WalletStorage`, which wraps the identity keys under it. It does not affect the mnemonic.

| Policy | Signing | Fits a host that |
|---|---|---|
| `authGated` (the default) | Every decrypt of an identity key needs Android user authentication (biometric or device credential) within the last 30 seconds. The module gives the Kotlin SDK no prompt to show, so outside that window signing fails | Signs only while it is on screen, right after the user unlocked or authenticated |
| `deviceBound` | Identity keys are wrapped by a non-exportable Keystore key with no authentication gate, and signing never prompts | Gates signing itself (its own PIN or biometrics), or signs with no Activity on screen |

- **It is enforced per process.** The first `openManager` of a process fixes the policy, and
  a later `openManager` with another one (an omitted policy counts as `authGated`) rejects
  with a `bridge` error.
- **Nothing checks it across launches.** A new process opens with whatever policy it is
  given, without an error. Identity keys stored under the other policy then cannot be
  decrypted and have to be derived again. Pass the same policy on every launch: make it a
  constant of the app.
- **A device with no screen lock** cannot hold an authentication-gated key, so under
  `authGated` the Kotlin SDK writes new keys under the device-bound key instead. The module
  has no call that reads which policy is in effect: a host that needs to know checks the
  device's screen lock itself.

**R8.** A host that enables R8 (`minifyEnabled`, which the React Native template turns on
with `enableProguardInReleaseBuilds`) needs no rules of its own with a Kotlin SDK of version
5.2.0 or later, whose library ships them.

## Values across the bridge

- **Bytes** (ids, addresses, hashes) are hex strings without `0x`. Results are lowercase;
  arguments may use either case. A value of the wrong length for its type is refused before
  any SDK call.
- **Every 64-bit quantity** is a decimal string: credits, revisions, block heights,
  timestamps, store positions and sync intervals. A JavaScript number is exact only up to
  2^53 - 1, about 90,072 DASH in credits, so compute with `BigInt`. 1,000 credits are one
  duff and 10^11 credits one DASH.
- **Account numbers, indexes, limits and page counts** are numbers.
- **A tagged union** carries its tag in `kind` in results and in `type` in events.
- **Arguments are checked natively.** React Native does not type-check arguments, so the
  native modules do, before any SDK call. A missing, `null` or mistyped argument or field is
  a `bridge` error that names it and never repeats its value. On Android a top-level
  argument of the wrong JavaScript type is refused by React Native itself, as a plain
  `Error`.

### Handles

- **A manager** is an opaque `ManagerId` string from `openManager`, tied to one network.
  There is one per network per process: a second would share the first one's stores, so
  `openManager` rejects with a `bridge` error for a network that already has an open manager.
- **`closeManager`** invalidates the handle and stops the manager's events at once, on iOS
  and on Android. Its promise resolves when the SDK's shutdown has ended, which waits for
  native work already running, such as a sync pass or a payment. On iOS that can take tens of
  seconds, with no upper bound if an operation never returns, so do not block the UI on it.
  An `openManager` for the same network made meanwhile waits for the shutdown instead of
  rejecting.
- **A wallet** is its 32-byte wallet id, and **a contact request** the pair of identity ids it
  is between.
- **The mnemonic** crosses the bridge from JavaScript to native in `createWallet`. By default
  both SDKs keep an encrypted copy (Keychain on iOS, Keystore-wrapped storage on Android) and
  read it to sign; `deleteWallet` removes it. A wallet that keeps the mnemonic in its own store
  can ask for no copy instead (see [A mnemonic the wallet keeps
  itself](#a-mnemonic-the-wallet-keeps-itself)). Signers stay native.
- **Calls that return secrets.** `generateMnemonic(wordCount)` returns a new phrase, for a
  wallet that has no generator of its own. `walletMnemonic` returns a wallet's phrase, for a
  backup screen, and a few calls return a private key, such as `coreAddressPrivateKey`. Call
  them only after the wallet has authenticated the user, never log the value, and drop it when
  the screen closes.

## Opening a wallet

```typescript
import {
  configureShielded, createWallet, discoverIdentities, loadWallets, openManager,
  walletIdentityIds,
} from '@dashevo/react-native-sdk';

const manager = await openManager({ network: 'testnet', androidKeySecurityPolicy: 'deviceBound' });

// Once per manager, before any wallet is loaded.
await configureShielded(manager, `${documentsDir}/shielded-testnet.db`);

const stored = await loadWallets(manager);
const walletId = stored[0] ?? (await createWallet(manager, { mnemonic, birthHeight: 0 }));

// The identities this device tracks, then any others the seed holds on the network.
const known = await walletIdentityIds(manager, walletId);
const found = await discoverIdentities(manager, walletId); // optional { startIndex, gapLimit }
const identities = [...known, ...found];
```

- `openManager` also takes `contextProvider`, where proofs get their quorum keys
  (`adaptive`, the default, or `trusted`), and on iOS `iosStorePath`, the file of the
  SwiftData store.
- `birthHeight` is where the wallet's scan starts. Omit it for a newly generated mnemonic
  (the scan starts at the current tip) and pass `0` for a restored one.
- When `createWallet` rejects, the wallet is normally removed again. If that removal was
  refused too, the rejection's `message` says so, and a wallet without a stored mnemonic may
  remain. Call `loadWallets` before creating the wallet again; `deleteWallet` removes such a
  wallet.

### Devnets

`openManager` opens a devnet by its name:
`{ network: 'devnet', devnet: { name: '<devnet>' } }`. The SDK reads the quorum keys and the
nodes from the devnet's quorum service, whose URL it makes from the name;
`devnet.quorumUrl` names another one. To the SDKs' stores every devnet is the same network,
so delete one devnet's wallets and clear the app's data before opening another, and never use
one phrase on two devnets in the same app. The package README has the details under
"Devnets".

### A mnemonic the wallet keeps itself

A wallet that already holds the mnemonic in its own encrypted store does not need the SDK's
copy. `createWallet` with `mnemonicStorage: 'hostHeld'` writes none: the native module holds
the phrase in memory only, and the wallet hands it over again after each start.

```typescript
import { createWallet, loadWallets, lockWallet, unlockWalletWithMnemonic } from '@dashevo/react-native-sdk';

// First run.
const walletId = await createWallet(manager, { mnemonic, mnemonicStorage: 'hostHeld' });

// Every later start, and after every closeManager.
const [storedWalletId] = await loadWallets(manager);
await unlockWalletWithMnemonic(manager, storedWalletId, mnemonic);

// When the user signs out of the wallet but the manager stays open.
await lockWallet(manager, storedWalletId);
```

- `unlockWalletWithMnemonic` holds the phrase only after Rust has confirmed it reproduces this
  wallet's keys. Another wallet's mnemonic rejects with `wallet` code 2, text that is no
  mnemonic with `wallet` code 6. The refused phrase is not held; a mnemonic already held for
  the wallet stays, and `lockWallet` drops it.
- Until `unlockWalletWithMnemonic`, calls that derive or sign from the mnemonic reject as for a
  wallet that has none (`wallet` code 6 on Android). `loadWallets`, the syncs and the name and
  profile reads need no mnemonic and keep working.
- The phrase stays in native memory until `lockWallet`, `deleteWallet`, `closeManager` or the
  end of the process. It is not asked for per operation: Rust reads it through a synchronous
  native callback that JavaScript cannot answer.
- Identity private keys are still stored by the SDKs, in the Keychain and in Keystore-wrapped
  storage, under either setting.
- A held mnemonic is read from memory, so a locked device does not refuse that read.

## Names and profiles

The lookups of [Usernames and Profiles](usernames-and-profiles.md). All are proved reads and
cost nothing.

| To | Call | Returns |
|---|---|---|
| Resolve a name | `resolveName(manager, walletId, name)` | The identity id, or `null` when the name is not registered |
| Find names as the user types | `searchNames(manager, walletId, prefix, limit)` | `{ fullName, identityId }` for each match. The SDK normalizes the prefix |
| Read any identity's profile | `fetchProfile(manager, identityId)` | A `DashPayProfile`, or `null`. Needs no wallet |
| Read the cached profile of the wallet's own identity, or of a contact | `getOwnProfile(manager, walletId, identityId)`, `getContactProfile(manager, walletId, ownerIdentityId, contactIdentityId)` | From the cache the [DashPay sync](#dashpay-sync) fills |
| Render a profile address | `paymentAddressString(kind, bytes, network)` | The text form on `network`, or `null` when the bytes are not an address of that `kind` (`core`, `platform` or `shielded`) |

```typescript
import { fetchProfile, paymentAddressString, resolveName } from '@dashevo/react-native-sdk';

async function coreAddressOf(name: string) {
  const identityId = await resolveName(manager, walletId, name);
  if (identityId === null) {
    return { status: 'no such name' };
  }
  const bytes = (await fetchProfile(manager, identityId))?.corePaymentAddress;
  const address = bytes ? await paymentAddressString('core', bytes, 'testnet') : null;
  if (address === null) {
    return { status: 'no public Core address', identityId };
  }
  return { status: 'ok', identityId, address };
}
```

- `fetchProfile` returns `null` when the identity does not exist, when it publishes no
  profile, or when its profile keeps no field once the SDK has dropped what it does not trust
  (an avatar URL, for example). `null` means no usable profile, not proof that none is
  stored.
- Every field of a `DashPayProfile` is `null` when the profile does not publish it, and byte
  fields are hex. `platformPaymentAddress` holds 21 bytes for a P2PKH or P2SH Platform address
  or 33 for a post-quantum one; a profile that publishes both carries the post-quantum one
  here, so the SDK makes the
  [choice between the two fields](usernames-and-profiles.md#when-a-profile-publishes-several-addresses).
- `getOwnProfile` and `getContactProfile` read a cache. `loadWallets` brings back the last
  known profiles, and the DashPay sync refreshes them. Until a sync has read a profile,
  `null` does not say that there is none: ask with `fetchProfile` before offering to create
  one. A `createProfile` for an identity that already has a profile document fails; use
  `updateProfile` then.
- A payment goes to the identity, and the name is its label: resolve the name again before
  each payment and compare (see [A name can move](usernames-and-profiles.md#a-name-can-move)).
  The shielded tip calls compare for the wallet. For a Core payment the wallet compares, and
  sends the transaction with its own Core code or with
  [`sendCoreTransaction`](#core-payments).

## Giving the user a username

The three steps of [Giving Your Users a Username](receiving.md), which explains the costs,
the rules for a label and contested names.

| Step | Calls |
|---|---|
| Create an identity | `provisionNewIdentity(manager, walletId, { withClassicalDashPayKeys })`, which picks the identity index, then `registerIdentityWithFunding(manager, walletId, { amountDuffs, accountIndex, identityIndex, keys })`, which builds the asset lock too |
| Register a name | `dpnsCheckAvailability(manager, name)` and `dpnsContestFundToJoin(manager, name)`, then `registerDpnsName(manager, walletId, identityId, name, maxContestFund)` |
| Publish a profile | `createProfile(manager, walletId, { identityId, ... })`, and `updateProfile` with the same arguments to change it |

```typescript
import {
  createProfile, dpnsContestFundToJoin, prepareShieldedIdentityAddress, provisionNewIdentity,
  registerDpnsName, registerIdentityWithFunding,
} from '@dashevo/react-native-sdk';

// 1. The identity. The wallet picks the index and stores the private keys.
const { identityIndex, keys, fundingMinimumCredits } = await provisionNewIdentity(
  manager, walletId, { withClassicalDashPayKeys: true },
);
const minimumDuffs = (BigInt(fundingMinimumCredits) + 999n) / 1000n;
// Lock more than the minimum: the rest pays for the name and the profile.
const amountDuffs = await askAmount(minimumDuffs); // a decimal string
const identityId = await registerIdentityWithFunding(manager, walletId, {
  amountDuffs, accountIndex: 0, identityIndex, keys, // both as provisioned
});

// 2. The name. A fund that is not null means a contest that masternodes vote on.
const fund = await dpnsContestFundToJoin(manager, 'alice2024');
// Show the fund and wait for the user to agree, then:
await registerDpnsName(manager, walletId, identityId, 'alice2024', fund ?? undefined);

// 3. The profile, with the shielded address other wallets pay the name at.
const shieldedAddress = await prepareShieldedIdentityAddress(manager, walletId, identityId);
await createProfile(manager, walletId, {
  identityId,
  displayName: 'Alice',
  shieldedAddress: { action: 'set', bytes: shieldedAddress },
});
```

- `registerIdentityWithFunding` spends the Core funds of the wallet the SDK holds, so start
  the Core sync first (see [Core payments](#core-payments)). `registerIdentityFromAddresses`
  pays from the wallet's Platform addresses instead, and `shieldedIdentityCreateFromPool`
  from the shielded pool.
- **If the user gives up** before any registration was called, give the index back with
  `releaseProvisionedIdentitySlot(manager, walletId, identityIndex)`. Never call it once a
  registration has started: that call ends the hold itself when nothing was sent.
- **If it is interrupted**, the asset lock is not lost. A rejection with `delivery`
  `lockHeld` names it in `heldAssetLock`, and after a restart `trackedAssetLocks` lists it.
  Pass the lock and the keys of `prepareNewIdentityKeys` at the lock's `registrationIndex` to
  `resumeIdentityWithAssetLock`. Never fund a second lock for the same identity.
- `dpnsCheckAvailability` says whether a name is free. Its `isContested` is `null` on iOS, so
  ask `dpnsContestFundToJoin` on both platforms: `null` there means the name joins no contest.
  A name in a contest is not the user's until the vote ends; `contestedDpnsNames` lists those
  still open.
- **Profile addresses.** Each address of a profile takes `{ action: 'keep' }` (the default),
  `{ action: 'set', bytes }` or `{ action: 'remove' }`. `paymentAddressBytes(kind, text, network)`
  gives the bytes of an address in its text form, and `paymentAddressSupport(manager, walletId)`
  says which addresses the network accepts.
- **Changing a profile.** `updateProfile` keeps every field it is not given. A new `avatarUrl`
  needs the downloaded image in `avatarBytes` with it, from which the wallet makes the two
  hashes it publishes.

## Core payments

A wallet with Core code of its own pays with that. The SDKs also hold a Core wallet for the
same mnemonic, and what the module funds from Core (a new identity, a top-up, a shielding from
an asset lock, a payment to a contact) is paid from it.

- `startSpv(manager, { dataDir, peers: [], restrictToConfiguredPeers: false })` starts the
  Core sync; neither SDK starts it by itself. Until it has synced, the SDKs know of no funds
  to spend and send nothing.
- `sendCoreTransaction(manager, walletId, { recipients: [{ address, amount }] })` pays Core
  addresses, and `sendDashPayPayment` an established contact. Amounts are in duffs. A contact
  made through a key exchange has no Core address: pay its shielded address
  (see [Contacts](#contacts)).
- **A Core payment can resolve without having been sent.** On iOS `sendCoreTransaction` also
  resolves with `kind` `rejected`, or `unknown` when the network may have taken it; on
  Android those reject. `sendDashPayPayment` can resolve `null` on Android, which also means
  that it may have been sent. Never repeat a payment that may have been sent: look for it in
  the wallet's transactions first.

## DashPay sync

Neither SDK starts a sync by itself. The DashPay sync fetches public contact requests and
profiles for every loaded wallet, and refreshes the cache that `getOwnProfile`,
`getContactProfile` and `contactLists` read; `loadWallets` fills it with what an earlier
sync stored. It does not read private contact requests:
`syncPrivateContactRequests` does.

```typescript
import {
  dashPaySyncNow, setDashPaySyncInterval, startDashPaySync, stopDashPaySync,
} from '@dashevo/react-native-sdk';

await setDashPaySyncInterval(manager, '60'); // seconds between passes, from the next pass on
await startDashPaySync(manager); // starting it twice is a no-op

// Pull to refresh: one pass now, resolved when it ends.
const { success, errors, syncUnixSeconds } = await dashPaySyncNow(manager);

await stopDashPaySync(manager); // a pass already running ends by itself
```

- `dashPaySyncNow` reports the wallets that synced, the wallets that failed and when the pass
  ended. All three are zero when no pass ran because one was already running.
- The `dashPaySyncing` event mirrors a flag the SDKs read about once a second, so a pass
  shorter than that can go unreported. On Android that once-a-second poll starts with
  `startDashPaySync`, and also when `loadWallets` restores at least one stored wallet
  (`createWallet` does not start it). A `dashPaySyncNow` pass before either has happened
  sends no `dashPaySyncing` event. Show a pull to refresh as running until its promise
  settles, not from the event.
- Neither SDK announces an incoming contact request. Run the sync or `syncContactRequests`
  for public requests and `syncPrivateContactRequests` for private ones, then read
  `contactLists`.

### Woken by a stream

From protocol version 16, a running DashPay sync is also woken by an event subscription the
manager keeps on new contact requests to the wallets' identities, and its timer then only
runs as a backstop. `isStateTransitionWatchStreaming(manager)` says whether that stream
works. Platform address sync can be woken the same way once
`setStreamPlatformAddresses(manager, true)` is called, which tells the nodes which addresses
belong together. [The Wallet's Stream Watch](../subscriptions/wallet-watch.md) explains both.

An app can also subscribe to state transitions itself with `subscribeToEvents`: see
[Subscribing from Each SDK](../subscriptions/sdks.md#react-native).

## Shielded payments

### Setting up

1. `configureShielded(manager, dbPath)` opens the manager's shielded store, once per manager
   and before wallets are loaded. A second call with another path is refused.
2. Load or create the wallet.
3. `bindShielded(manager, walletId, accounts)` derives the wallet's Orchard keys for the
   ZIP-32 account numbers given and registers them for sync. It reads the stored mnemonic.
4. `startShieldedSync(manager)` starts the background sync, and `stopShieldedSync` stops it.
   `setShieldedSyncInterval(manager, seconds)` sets its interval, and
   `syncShieldedNow(manager)` runs one pass and resolves when it ends.

```typescript
import { bindShielded, startShieldedSync } from '@dashevo/react-native-sdk';

await bindShielded(manager, walletId, [0]);
await startShieldedSync(manager);
```

### The balance

```typescript
import { addListener, shieldedBalance, type ShieldedBalanceUpdate } from '@dashevo/react-native-sdk';

// The revision on screen, per wallet. Revisions start again with each manager: clear it then.
const shown = new Map<string, bigint>();

function show(update: ShieldedBalanceUpdate) {
  const revision = BigInt(update.revision);
  if (revision <= (shown.get(update.walletId) ?? 0n)) {
    return; // older than what is on screen, such as a read that settled after a newer event
  }
  shown.set(update.walletId, revision);
  const { state } = update;
  if (state.kind === 'ready' && state.ordinaryBalanceEstablished) {
    showBalance(update.walletId, state.ordinarySpendableCredits); // credits, a decimal string
  } else {
    showBalanceUnknown(update.walletId); // not a zero
  }
}

const subscription = addListener((event) => {
  if (event.type === 'shieldedBalance' && event.managerId === manager) {
    show(event);
  }
});
const latest = await shieldedBalance(manager, walletId); // null until Rust has emitted one
if (latest !== null) {
  show(latest);
}
```

- `unbound`: no shielded account is bound. `restoreIncomplete`: accounts are bound and their
  ledger is not available yet. `ready`: `ordinarySpendableCredits` is the balance, but only
  when `ordinaryBalanceEstablished` is true. Nothing else is a zero balance.
- `ordinarySpendableCredits` leaves out identity accounts. `accounts` lists every bound
  account, identity accounts included, each with its own `spendableCredits` and
  `established`.
- `revision` grows with each update of a wallet for the life of the native manager, and an
  update can be skipped. `show` keeps the highest revision on screen for each wallet,
  comparing as `BigInt`, so a `shieldedBalance` read that settles after a newer event does
  not replace it. A new manager starts again at 1.

### Paying a name

The three calls of
[Pay a name from the shielded pool](shielded-payments.md#pay-a-name-from-the-shielded-pool):

```typescript
import { parseShieldedTipAmount, reviewShieldedTip, sendShieldedTip } from '@dashevo/react-native-sdk';

const amount = await parseShieldedTipAmount(manager, typedText); // DASH as typed, to credits
const source = { kind: 'account', account: 0 } as const; // or { kind: 'identity', identityId }
const review = await reviewShieldedTip(manager, walletId, source, 'alice');
// Show amount, review.recipient and review.change, and wait for the user to confirm.

await sendShieldedTip(manager, {
  walletId,
  source, // the payer the review read
  username: 'alice',
  expectedRecipient: review.recipient, // unchanged
  amount,
  memo: 'Thanks', // optional, up to 32 bytes of UTF-8
});
```

- Show the parsed amount in the confirmation, not the typed text.
- Review from the payer that will send: each payer (account, or the identity's own account)
  has its own history of recipients, so a review from another payer reads the wrong one.
- `review.recipient` is the identity id and the 43-byte address. `review.change.kind` is
  `new`, `unchanged`, `changed` with the `previous` recipient, or `maybePaid` with the
  `recipient` an earlier tip from this payer may have paid. Show a change plainly; for
  `maybePaid`, show that the earlier tip may have gone and send only on the user's
  confirmation. A recipient is confirmed once a tip to it executed.
- `review.unresolved` is `true` when a saved payment to this recipient may still execute, so
  a send now would be refused. `false` does not mean an earlier payment failed.
- For a tip that starts from a saved contact, pass the contact's identity id to both calls:
  as the fifth argument of `reviewShieldedTip` and as `contactIdentityId` of
  `sendShieldedTip`.
- `sendShieldedTip` resolves the name once more and refuses when the recipient differs from
  `expectedRecipient`.
- Building the proof takes tens of seconds on a phone. It runs natively, not on the
  JavaScript thread; show progress until the promise settles.

How to treat a rejection is under [Errors](#errors): read it before shipping a send.

### Other shielded calls

| To | Call |
|---|---|
| Pay a shielded address, a contact's for example | `shieldedTransfer(manager, { walletId, account, recipient, amount, memo })` |
| Shield credits from the wallet's Platform addresses | `shieldFromPlatformAddress(manager, { walletId, shieldedAccount, paymentAccount, amount })` |
| Shield credits from an identity's balance | `shieldFromIdentity(manager, { walletId, shieldedAccount, identityId, amount })`. Resolves with the identity's proven balance after the debit |
| Learn what became of earlier payments | `shieldedActivity(manager, walletId)` |

`shieldedActivity` returns every shielded operation the SDK has stored for the wallet, in no
particular order, from the SDK's own store and with no network request. A payment is stored
as pending before it is broadcast, and the same entry (the same `account` and `entryId`)
later becomes confirmed, failed or unknown: `status` is 0 pending, 1 confirmed, 2 failed and
3 unknown. That is where the outcome of a shielded payment that rejected with `maybeSent` is
read, after a sync. Show an entry's memo by its `memoText`, the text the wallet reads from it
(a text memo, or a payment reference that is text), and by its `memo` bytes, in hexadecimal,
only when `memoText` is `null`. Do not decode `memo` in the app.

### Receiving

- `prepareShieldedIdentityAddress(manager, walletId, identityId)` prepares the identity's
  dedicated shielded account, adds it to the scan and returns the 43-byte address to publish
  in its profile. It reads the stored mnemonic.
- `shieldedIdentityBalance(manager, walletId, identityId)` is `unverified` until
  `prepareShieldedIdentityAddress` has proved in this session which account is the
  identity's, `unavailable` (not a zero) while that account's ledger is not established, and
  `available` with its `account` and `credits`.
- `receivedShieldedPayments(manager, walletId, identityId)` lists what the identity was paid
  in that account, tips and contacts' payments alike, from the SDK's own store. Each payment
  has its `credits`, its `noteCommitment` and `paidTo`: `contact` with a `contactId`,
  `unknownContact`, or `other` for the address in the profile. A contact is the one the paid
  address was **given to**, which does not prove who paid. An entry of `shieldedActivity`
  with the same commitment in `noteCommitments` is the same payment.
- `movableCredits` of that answer is the most that one transfer can bring to the wallet's
  ordinary shielded balance: `shieldedTransfer` of exactly that amount, from the
  `account` of `shieldedIdentityBalance` to `shieldedDefaultAddress(manager, walletId, 0)`.
  Payments can stay behind: those that cost more to move than they hold, and those beyond what
  one transfer takes. So the balance less `movableCredits` is the fee and what stays, not the
  fee alone. Read it again right before the transfer, as nothing is reserved. It
  is `"0"` when the fee would take everything, when pending spends hold the notes, and while the
  account is not proved. Only while `shieldedIdentityBalance` is `available` and more than `"0"`
  is it the fee, and `loneTransferFee` is then the amount to name. Do not offer an unshield or a
  withdrawal for this: both make the amount public.
- `shieldedDefaultAddress(manager, walletId, account)` is the default address of a bound
  account, or `null` when the account is not bound.

What these answers do and do not promise is in
[Shielded payments](shielded-payments.md).

## Contacts

The flow of [Contacts](contacts.md), with private requests of protocol version 15 and the
requests through a key exchange of version 16.

| Step | Call |
|---|---|
| Fetch incoming requests | `syncContactRequests(manager, walletId)`, `syncContactRequestsReporting(manager, walletId)`, which names the identities it did not cover, or the [DashPay sync](#dashpay-sync) for public ones, and `syncPrivateContactRequests(manager, walletId, maxPages)` for private ones, which the DashPay sync does not read. At protocol version 16 also `syncKeyExchangeContactRequests(manager, walletId)`, for those that came through a key exchange |
| Read the lists | `contactLists(manager, walletId, identityId)`: the identity ids of `incoming`, `outgoing` and `established` contacts |
| Send a request | `sendContactRequest(manager, walletId, { senderId, recipientId, intent, accountLabel, autoAcceptProof })` |
| Send a private request | `sendPrivateContactRequest(manager, walletId, { senderId, recipientId, intent, account, accountLabel, autoAcceptProof })` |
| Accept a request | `acceptContactRequest(manager, walletId, ourIdentityId, senderIdentityId, account)` |
| Ask which kind of request goes to a contact now | `contactRequestRoute(manager, walletId, identityId, contactId)`, after `syncKeyExchangeContactRequests` |
| Send, or rotate, through a key exchange | `sendKeyExchangeContactRequest(manager, walletId, { account, senderId, recipientId, intent, accountLabel })` |
| Accept through a key exchange | `acceptContactRequestThroughKeyExchange(manager, walletId, ourIdentityId, senderIdentityId, account)` |
| Show a contact code | `showContactCode(manager, walletId, identityId, username)` |
| Read a scanned one | `contactCodeUsername(code)`, then `resolveName(manager, walletId, username)`; `contactCodeKind(code)` |
| Send from a scanned one, through a key exchange | `sendKeyExchangeContactRequestFromCode(manager, walletId, { account, senderId, recipientId, code })` |
| Tell the requests that came from the identity's code | `contactRequestsFromCode(manager, walletId, identityId)`, after `syncKeyExchangeContactRequests` |
| Read how a contact was made, and its shielded address | `privateContact(manager, walletId, ourIdentityId, contactIdentityId)` |
| Get the next Core address to pay a contact | `reserveContactPaymentAddress(manager, walletId, fromIdentityId, toContactIdentityId)` |

- `sendContactRequest` needs both identities' classical DashPay keys. An identity created at
  protocol version 16 has none until it adds them: pass the rows of
  `prepareClassicalDashPayKeys(manager, walletId, identityId)` to `updateIdentity` unchanged
  (`[]` means it needs none). `accountLabel` and `autoAcceptProof` are optional.
- `sendPrivateContactRequest` is paid from the shielded account `account`.
- `intent` of both, and of `sendContactRequestFromQr`, is the user's to say
  ([Sending again](contacts.md#sending-a-request-again)). They resolve with an `outcome`,
  `sent` or `alreadySent`; with the second one nothing was sent or paid.
- They, `acceptContactRequest`, `acceptPrivateContactRequest` and `acceptPublicContactRequest`
  also give `missingShieldedAddress`: why the request or the reply that was sent carries no
  shielded address, or `null`
  ([the reasons](contacts.md#when-a-request-goes-out-without-a-shielded-address)). Tell the user
  unless its `isExpected` is true. With `shieldedAddress` `'leaveOut'` they give none on purpose
  ([the choice](contacts.md#a-request-without-a-shielded-address-on-purpose)): a field of the two
  sends' arguments, and the last argument of `sendContactRequestFromQr` and of the three accepts.
- `acceptContactRequest` replies the way the request came: privately, paid from the shielded
  account `account`, to a private request, and with a `contactRequest` otherwise. When the
  wallet holds no incoming request from that sender it rejects with a `bridge` error and
  sends nothing.
- `syncPrivateContactRequests` reads at most `maxPages` pages (omitted: to the end) and
  returns a report. When its `complete` is false, sync again.
- `syncKeyExchangeContactRequests` finds requests only for an identity that holds the keys
  for key exchanges. One created before protocol version 16 adds them as it adds the
  classical pair, with `prepareKeyExchangeKeys(manager, walletId, identityId)` and
  `updateIdentity`. Add one kind, then prepare the other: until one update has landed both
  are given the same key ids. On a network below version 16 the sync rejects with `wallet`
  code 70. Its report's `disposition` says whether anything is left: `'complete'`,
  `'readAgain'`, or `'blocked'` where another read right now would not help.
- **Through a key exchange** (protocol version 16). Before each send or accept run
  `syncKeyExchangeContactRequests`, then `contactRequestRoute`, and follow it:
  `'keyExchange'` names the calls above, `'classical'` the older ones, and the other two
  answers name keys the identity has to add first. Each is paid from the shielded
  account and takes a minute or two, so keep it running when the user leaves the screen, and
  start no second one for the pair meanwhile. `intent` is the user's:
  - `'first'`: the first one through a key exchange to the contact. One already sent that way
    is the answer (`'alreadySent'`), and nothing is paid for it again. So is one of an older
    type that the wallet finds only while this call waits. One of an older type it knew before
    is replaced, and that is paid for.
  - `'rotation'` gives the contact a new shielded address and can pay on every call. Offer it
    only where `latestContactRequests(manager, walletId, identityId, contactId)` answers
    `rotation: 'possible'`.
- **A contact code** belongs to the identity that showed it. Show one with its `validUntil`,
  and where its `kind` is `'keyExchangeRequest'` and `recorded` is `false`, say that requests
  from it arrive as ordinary ones on this device. Who scans one is asked about the owner of
  its username before anything is sent. `hasContactCodeProof` of the answer says whether the
  request carries the proof that it came from the code. Where the username belongs to somebody
  else by then, the send rejects with `wallet` code 86 and `delivery` `notSent`: nothing was
  sent, so resolve it again and ask the user about the new owner. The owner of the code shows
  the requests of `contactRequestsFromCode` first. Each waits for the user as any other does:
  nothing is paid without a tap. A code has a key in it, so never log it.
- **A contact's Core address.** `reserveContactPaymentAddress` returns the next address as
  text and consumes it for good, so call it only once the user has confirmed the payment.
  The wallet then pays it with its own Core transaction. `sendDashPayPayment` does both steps
  from the SDK's Core wallet.
- **A contact's shielded address.** `privateContact(...).shieldedAddress` is the address the
  contact asked to be paid at privately, once a private sync has read it. Pay it with
  `shieldedTransfer`.

```typescript
import {
  acceptContactRequest, contactLists, privateContact, shieldedTransfer, syncContactRequests,
  syncPrivateContactRequests,
} from '@dashevo/react-native-sdk';

await syncContactRequests(manager, walletId); // public requests
const report = await syncPrivateContactRequests(manager, walletId); // private ones
// report.complete false: the pass stopped before the end; sync again later.
const { incoming } = await contactLists(manager, walletId, identityId);
// Show each sender (fetchProfile(manager, senderId)); on the user's accept:
await acceptContactRequest(manager, walletId, identityId, incoming[0], 0);

const contact = await privateContact(manager, walletId, identityId, contactId);
if (contact?.shieldedAddress) {
  await shieldedTransfer(manager, { walletId, account: 0, recipient: contact.shieldedAddress, amount });
}
```

## Events

`addListener(listener)` receives one stream for every open manager, and each event names its
manager. `remove()` on the subscription it returns stops delivery to that listener.

| `type` | When | Fields besides `managerId` |
|---|---|---|
| `shieldedBalance` | A wallet's shielded balance changed. A revision can be skipped | `walletId`, `revision`, `state` |
| `shieldedSyncProgress` | Notes downloaded so far in the running pass | `scanned`, `blockHeight` |
| `shieldedTreeProgress` | Note commitments added to the local tree in the running pass | `committed`, `total` (`"0"` when not known) |
| `shieldedSyncCompleted` | A shielded sync pass over every wallet ended | `syncUnixSeconds`, `walletCount` |
| `dashPaySyncing` | A DashPay sync pass started or ended | `syncing` |

The Core sync, the Platform address sync and shielding from an asset lock send events of their
own on the same stream, declared in `src/sync.ts` and `src/shielded.ts`.

Events sent while no listener is attached are not kept. After attaching, read the current
state with `shieldedBalance`. In a component, remove the listener in the effect's cleanup:

```typescript
import { useEffect } from 'react';
import { addListener, shieldedBalance } from '@dashevo/react-native-sdk';

useEffect(() => {
  const subscription = addListener((event) => {
    if (event.managerId !== manager) return;
    if (event.type === 'shieldedBalance') show(event);
    if (event.type === 'dashPaySyncing') setSyncing(event.syncing);
  });
  shieldedBalance(manager, walletId).then((latest) => latest && show(latest));
  return () => subscription.remove();
}, [manager, walletId]);
```

**A JavaScript reload** tears the module down. Its managers close in the background, and
their handles and listeners are gone. The new JavaScript instance opens its manager again,
and that `openManager` waits for the old manager of the network to finish closing. So open
the manager in one place at startup, never keep a `ManagerId` beyond the JavaScript instance
that opened it, and attach listeners again with it.

## Errors

Every function rejects with a `DashSdkError` for an error the SDK or the module reported.
`isDashSdkError(error)` tells it apart. Any other rejection is passed on unchanged.

| Field | Meaning |
|---|---|
| `domain` | `wallet` (a Rust `PlatformWalletFFIResultCode`), `sdk` (a Rust `DashSDKErrorCode`), `keystore` (the platform's secret store) or `bridge` (the native module itself: an unknown manager id, a value that is not hex, a second manager for a network) |
| `code` | The Rust code for `wallet` and `sdk`, as Rust numbers it, and `null` for `keystore` and `bridge`. For an error an SDK raised before calling Rust: `null` on Android, the code of the error's kind on iOS |
| `consensusCode` | The consensus error code when Platform refused a state transition (rs-dpp numbering, see [Error Codes](../error-handling/error-codes.md)), and `null` otherwise |
| `consensusKind` | Its family: `basic`, `signature`, `fee`, `state`, or `unknown` (Android only). `null` when `consensusCode` is `null` |
| `documentActionNotPermitted` | For code 40156 with a typed refusal, `documentId` and `actorId` in lowercase hex, `documentTypeName`, `action` and `reason` (`FieldsNotGranted` or `NotPermitted`). Otherwise `null`, including when either ID cannot be decoded as 32 bytes. |
| `delivery` | `notSent`, `maybeSent` or `lockHeld`: Rust's classification of whether a payment may have left. `null` when Rust gave none, and for every `keystore` and `bridge` error, but for the calls that pay for a contact request through a key exchange: every rejection of those by the module carries one |
| `retryable` | Whether the SDK says the same call may be made again. Always `false` for `keystore` and `bridge` |
| `heldAssetLock` | With `delivery` `lockHeld`, the asset lock the failed payment holds: `txid`, `vout` and `outPointHex`. `null` otherwise |
| `platformRefusal` | `true` for a `maybeSent` rejection to show as Platform's refusal, with its `consensusCode`. The payment stays one that may have been sent |
| `message` | For people. Never branch on it |

Branch on `domain` and `code`, and on `consensusCode` for a refusal by Platform. The codes
are the SDKs' own; the package does not map them.

### When a payment may still happen

`delivery` is passed on with every `wallet` error Rust classified, but it is about money only
on a call that pays: `sendShieldedTip`, `shieldedTransfer`, `shieldFromPlatformAddress`,
`shieldFromIdentity`, `sendContactRequest`, `sendPrivateContactRequest`,
`acceptContactRequest`, `sendKeyExchangeContactRequest`,
`sendKeyExchangeContactRequestFromCode` and `acceptContactRequestThroughKeyExchange`. On
those calls:

- **`maybeSent`**: the payment may have left and may still execute. Show it as pending and
  never send it again. How it settles depends on what was sent:
  - A shielded operation (a tip, a shielded transfer, a shielding, or a private contact
    request or private reply) has an entry in `shieldedActivity`. A later sync moves it from
    pending (0) to confirmed (1), failed (2) or unknown (3), and that can take more than one
    sync.
  - A public `contactRequest` (from `sendContactRequest`, or from `acceptContactRequest`
    replying publicly) has no shielded entry. The wallet holds it until a public contact
    request sync (`syncContactRequests` or the DashPay sync) settles it with a proved read,
    and until then refuses any other request to the same recipient, public or private, with
    wallet code 76 (`PublicContactRequestUnconfirmed`). A `sendPrivateContactRequest` makes
    that read itself: when it finds the public request on Platform it records it, signs and
    pays for nothing, and rejects with wallet code 131
    (`PublicContactRequestAlreadyDelivered`, `notSent`), because the two identities are
    linked on chain already. Tell the user; a call with `intent: 'again'` sends a private
    request as well.
  - A request through a key exchange is settled by `syncKeyExchangeContactRequests`, which
    reads it back. One whose payment never lands is given up only by a shielded sync
    (`syncShieldedNow`): run it before that read, then ask `latestContactRequests`. A first
    request or an accept may be asked for once more on the user's word:
    the wallet finds one that arrived and pays only once the earlier payment cannot land. A
    rotation must never be repeated so.
- **`notSent`**: this call sent nothing.

Calls that pay from Core with an asset lock, such as `registerIdentityWithFunding`, carry a
`delivery` too, and theirs can also be **`lockHeld`**: the lock was built and is kept in
`heldAssetLock`. Resume from that lock instead of paying again.

**Wallet code 85 (`shieldedTipPending`)** is a refusal with `notSent`: this call sent
nothing. Rust gives it while another tip from this wallet is being sent, whoever that one
pays, or while an earlier shielded payment to the recipient may still execute. It does not
say which, and in both cases the earlier payment may be this same tip, sent twice. Neither
the refusal nor its going away says how an earlier attempt ended, so the rule is about the
wallet's own earlier attempts to pay this recipient:

- An attempt whose call is still running ends with that call's own result.
- An attempt that rejected with `maybeSent` ends in `shieldedActivity`, as confirmed,
  failed or unknown.
- Send the tip again only when every earlier attempt is known to have failed. An attempt
  whose entry reads unknown, or whose outcome cannot be found, is unknown, and the tip is not
  sent again.
- With no earlier attempt of its own, the refusal came from another tip being sent; this one
  can be tried when that one has ended.

`reviewShieldedTip`'s `unresolved` is not part of that rule: `false` does not cover a tip
that is still being sent.

**Wallet codes 86, 95, 96 and 97** refuse the recipient of a tip, also with `notSent`: the
contact's name belongs to another identity (86), the name does not exist (95), no valid
shielded address is published for it (96), or it no longer resolves to the reviewed
recipient (97, from `sendShieldedTip` only: review again).

```typescript
import { isDashSdkError, sendShieldedTip } from '@dashevo/react-native-sdk';

try {
  await sendShieldedTip(manager, args);
  markSent(attempt);
} catch (error) {
  if (!isDashSdkError(error)) throw error;
  if (error.delivery === 'maybeSent') {
    markPending(attempt); // settled by shieldedActivity after a sync; never send it again
  } else if (error.domain === 'wallet' && error.code === 85) {
    markWaitingForEarlierTip(attempt); // sent nothing; see the rule above
  } else if (error.consensusCode !== null) {
    showRefusal(error.consensusCode, error.message); // Platform refused the transition
  } else {
    showFailure(error.message);
  }
}
```

### A locked device

On iOS, and on Android with the exception below, calls that store or read the mnemonic fail
while the device is locked, and they report it in two ways:

- `createWallet` rejects with a `keystore` error.
- A call that reads the mnemonic through Rust's resolver (`bindShielded`,
  `discoverIdentities`, `prepareShieldedIdentityAddress` and the shielded sends, among
  others) rejects with `wallet` code 6 (`MnemonicResolverFailed`) and `retryable: false`: the
  same error as a mnemonic that cannot be read for any other reason. Until a code of its own
  is added ([#7198](https://github.com/dashpay/platform/issues/7198)), the error does not
  tell the two apart.

The Android exception is a device whose Keystore keeps refusing lock-bound keys after the user
has unlocked it, a defect of some vendors' builds. Once the Kotlin SDK has seen the defect on
a device, it stores new mnemonics there under a key with no lock requirement, so
`createWallet` succeeds while the device is locked and those mnemonics can be read while it
is locked. A mnemonic stored before the defect was seen stays under the lock-bound key until
its next successful read moves it, so until then reading it while the device is locked still
fails.

So avoid these calls while the device may be locked, from a background task for example.
On Android under `authGated`, signing also needs the user to have authenticated within the
last 30 seconds.

### Where the platforms differ

The module passes the differences between the two SDKs on rather than hiding them:

- For an identity the wallet does not hold, `getOwnProfile`, `contactLists` and
  `privateContact` reject on iOS, and resolve `null` or empty lists on Android.
  `acceptContactRequest` rejects on both, with the SDK's `wallet` error on iOS and a `bridge`
  error on Android.
- An argument an SDK refuses before it calls Rust is a `wallet` error on iOS and a `bridge`
  error on Android, and the two SDKs do not refuse the same values: a sync interval of `"0"`,
  an amount of `"0"`, and a page count or account number of 2^31 or more are refused by the
  Kotlin SDK and passed to Rust by the Swift SDK.
- On iOS, a call on a wallet id the manager has not loaded (with `loadWallets` or
  `createWallet`) is a `bridge` error. Its `code` is the code of the Swift error's case,
  which is not always the number Rust sent, and `consensusKind` is never `unknown`: the Swift
  SDK drops a verdict of a family it does not name, and both consensus fields are `null`.

## Left out of this version

- **Paying from a Core wallet of the host's own.** The calls that spend Core funds use the
  Core wallet the SDK holds, not funds the host keeps under another mnemonic.
- **Regtest and explicit DAPI addresses.** The Swift SDK takes no DAPI configuration
  at construction yet.
- **The contact step of an invitation.** No call sends the request to the inviter: resolve the
  name the invitation gives with `resolveName` and send to the identity ([Contacts](#contacts)).

## More

- The
  [package README](https://github.com/dashpay/platform/blob/v5.2-dev/packages/react-native-sdk/README.md)
  holds the native contract, the packaging and the development setup, and
  [`src/types.ts`](https://github.com/dashpay/platform/blob/v5.2-dev/packages/react-native-sdk/src/types.ts)
  documents every type.
- The
  [example app](https://github.com/dashpay/platform/tree/v5.2-dev/packages/react-native-sdk/example)
  has a screen for the calls of each area, on iOS and Android.
