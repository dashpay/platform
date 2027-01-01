# @dashevo/react-native-sdk

A React Native module over the Dash Platform mobile SDKs: the Swift SDK
(`SwiftDashSDK`, `packages/swift-sdk`) on iOS and the Kotlin SDK
(`org.dashj:dash-sdk-android`, `packages/kotlin-sdk`) on Android. It gives a
React Native wallet the calls of the
[DashPay integration guide](https://github.com/dashpay/platform/blob/v5.2-dev/book/src/dashpay/overview.md): names,
profiles, shielded payments and contacts.

It is a Turbo Module and needs React Native 0.86 or later with the new
architecture.

The TypeScript layer only forwards. It validates nothing, adds no defaults,
retries nothing and caches nothing: the SDKs do that, and their errors reach
JavaScript unchanged. The one change it makes to an argument is for iOS:
`tokenUpdateConfig` and `executeBatch` also name the `null` fields that iOS
would not see (see [Handles](#handles)).

## Status

This version holds the TypeScript API, the codegen spec, the packaging and
the two native modules: iOS (`ios/`) and Android (`android/`).

Every call is wired to its SDK call on both platforms. What has been checked
so far:

- **Android: run live on Dash testnet** (API 35, `arm64-v8a`, Debug and a
  Release APK built without R8): all 42 calls, every event, a JavaScript
  reload, `closeManager` while a sync runs, the error fields, both
  `androidKeySecurityPolicy` values, and calls on a locked device. A Release
  build with R8 on has not been run live since the Kotlin SDK gained the keep
  rule it needs (see [Android: R8 minification](#android-r8-minification)).
- **iOS: built, not run yet.** Debug and Release build for the iOS
  Simulator, with static libraries and with both `use_frameworks!` linkages;
  a Debug build with `:static` linkage needs React Native built from source
  (see [iOS: `use_frameworks!`](#ios-use_frameworks)). No run on a simulator
  or device has been made yet.
- **Host-held mnemonics** (`mnemonicStorage: 'hostHeld'`,
  `unlockWalletWithMnemonic`, `lockWallet`; see
  [Where the mnemonic lives](#where-the-mnemonic-lives)): run live on Dash
  testnet on Android (API 35, `arm64-v8a`, Debug), through a manager close
  and an app restart. On iOS they are covered by the Swift
  SDK's unit tests only, like the rest of the iOS module.
- **Tracked masternodes** (`locateMasternode`, `trackMasternode`,
  `trackedMasternodeWithdraw` and the rest; see
  [Tracked masternodes](#tracked-masternodes)): not run yet on either
  platform. The TypeScript layer and the example's screens have Jest tests.
  The Android module compiles against the Kotlin SDK and its JVM tests
  pass. The iOS module has not been built with these calls yet.
- **Event subscriptions** (`subscribeToEvents`) and the state transition
  watch calls: not run yet on either platform. The TypeScript layer and the
  example's screens have Jest tests, and the iOS module builds in the
  example's Debug build for the iOS Simulator. The Android module compiles
  against the Kotlin SDK and its JVM tests pass.
- **The evidence of the wallet writes' waits** (the `...WithWaitResult`
  forms of the identity credit, token, document, contract, identity key,
  name, proposal, moderation, masternode, fee share, shielded, token pool,
  asset-lock shielded, Platform address funding and DashPay writes; see
  [Evidence of a write's wait](#evidence-of-a-writes-wait)): not run yet on
  either platform. The TypeScript layer and the example's screens have Jest
  tests, and the iOS module builds in the example's Debug build for the iOS
  Simulator. The Android module compiles against the Kotlin SDK and its JVM
  tests check its shapes against
  `android/src/test/resources/wallet-write-evidence.json`. The iOS
  conversion was checked against the same file once, on macOS, by hand: no
  test of the package runs it.
- **The search for post-quantum addresses** (`discoverPostQuantumAddresses`):
  not run yet on either platform. The TypeScript layer and the example's
  screen have Jest tests, and the iOS module builds in the example's Debug
  build for the iOS Simulator. The Android module compiles against the Kotlin
  SDK and its JVM tests pass.
- **Pending operations** (`pendingOperations`, `pendingOperationStoreStatus`,
  `abandonPendingOperation` and the `pendingOperationResolved` event): not run
  yet on either platform. The TypeScript layer and the example's screen have
  Jest tests, and the Android module's JVM tests pass. The iOS module's Swift
  code was compiled and its calls were run once on macOS, by hand: no test of
  the package runs them.
- **Packaging:** the release workflow publishes this package to npm with each
  Platform release
  ([#7193](https://github.com/dashpay/platform/pull/7193)); the 5.2
  prereleases are there under the tag `5.2-dev`. The Kotlin SDK's Maven
  Central publishing waits on
  [#7159](https://github.com/dashpay/platform/issues/7159).

**The Android library cannot be resolved by a host yet.** It depends on
`org.dashj:dash-sdk-android`, which no release has published to Maven Central
so far: the release workflow builds the library and attaches
`dash-sdk-android-<version>.aar` to each Platform GitHub release, and its
Maven Central step is skipped until its publishing credentials are set up.
Until then an Android host builds the Kotlin SDK itself, publishes it to its
local Maven repository and adds `mavenLocal()` to the repositories its own
build resolves dependencies from: see
[Android: building against a local Kotlin SDK](#android-building-against-a-local-kotlin-sdk).

## Example

```typescript
import {
  addListener, bindShielded, configureShielded, createWallet, openManager,
  parseShieldedTipAmount, reviewShieldedTip, sendShieldedTip, startShieldedSync,
  isDashSdkError,
} from '@dashevo/react-native-sdk';

const manager = await openManager({ network: 'testnet', androidKeySecurityPolicy: 'deviceBound' });
await configureShielded(manager, `${documentsDir}/shielded-testnet.db`);
const walletId = await createWallet(manager, { mnemonic, birthHeight: 0 });
await bindShielded(manager, walletId, [0]);
await startShieldedSync(manager);

const subscription = addListener((event) => {
  if (event.type === 'shieldedBalance' && event.state.kind === 'ready' && event.state.ordinaryBalanceEstablished) {
    showBalance(event.walletId, event.state.ordinarySpendableCredits); // credits, as a decimal string
  }
});

const amount = await parseShieldedTipAmount(manager, '0.5');
const source = { kind: 'account', account: 0 } as const;
// Review from the payer that will send: each payer has its own history.
const review = await reviewShieldedTip(manager, walletId, source, 'alice');
// Show review.recipient and review.change to the user (`maybePaid`: an
// earlier tip from this payer may have gone; send only if the user confirms), then:
try {
  await sendShieldedTip(manager, {
    walletId, source, username: 'alice',
    expectedRecipient: review.recipient, amount,
  });
} catch (error) {
  if (isDashSdkError(error) && error.delivery === 'maybeSent') {
    // May still execute: show it as pending and never send it again.
  } else if (isDashSdkError(error) && error.domain === 'wallet' && error.code === 85) {
    // shieldedTipPending: this call sent nothing. Another tip is being sent,
    // or an earlier payment to this recipient may still execute; either may
    // be this same tip. Do not offer it again until every earlier attempt of
    // this app's to pay the recipient is known to have failed (see Errors).
  }
}
```

## Installing in a host app

Requirements, all set by the SDKs underneath:

- **iOS 18.0** or later. The simulator slice is **arm64 only**: an Intel Mac
  cannot build for the simulator. The pod excludes `x86_64` from simulator
  builds of itself and of the app target
  (`EXCLUDED_ARCHS[sdk=iphonesimulator*]`), so a build for a generic iOS
  Simulator destination works without a Podfile hook. A host whose app
  target sets `EXCLUDED_ARCHS` itself keeps `$(inherited)` in it.
- **Android minSdk 29**, and **64-bit ABIs only** (`arm64-v8a`, `x86_64`). The
  Orchard prover needs 64 bits, so an `armeabi-v7a` or `x86` split gets no
  native library.
- React Native **0.86** or later, new architecture on.

Then install the package and run `pod install`. Autolinking adds the pod
`react-native-sdk` and the Android library.

An iOS app built with the iOS 27 SDK or later must also adopt the UIScene
lifecycle, which React Native 0.86's template does not, or it stops at
launch: see [iOS: adopt the UIScene lifecycle](#ios-adopt-the-uiscene-lifecycle).

### Android: exclude the wallet secrets from backup

The Kotlin SDK stores the mnemonic and identity keys encrypted under Android
Keystore keys, which never leave the device. A backed-up copy can never be
decrypted on another device, and a restored one can hide a key that needs
repair. Exclude the store from backup, as the Kotlin SDK's `WalletStorage`
documentation asks, with the rules it ships:

```xml
<application
    android:fullBackupContent="@xml/dash_sdk_backup_rules"
    android:dataExtractionRules="@xml/dash_sdk_data_extraction_rules">
```

If the app has its own rules, add the exclusion of
`datastore/org.dashfoundation.wallet.secrets.preferences_pb` (domain `file`) to
them instead. See `packages/kotlin-sdk/sdk/src/main/res/xml/`.

### Android: R8 minification

From version 5.2.0 the Kotlin SDK's library ships the keep rules a host that
minifies (`minifyEnabled = true`) needs, including the one for the DataStore
classes its secret store uses. The host adds none of its own.

### Android: `androidKeySecurityPolicy`

`openManager` passes this value to the Kotlin SDK's `WalletStorage(context,
policy)`. Omitted, the Kotlin SDK's default applies, `authGated`. From the
Kotlin SDK's `KeySecurityPolicy` documentation
(`packages/kotlin-sdk/sdk/src/main/kotlin/org/dashfoundation/dashsdk/security/KeySecurityPolicy.kt`):

- `authGated` (`AUTH_GATED`): every decrypt of an identity key for signing
  needs Android user authentication (biometric or device credential) within
  the last 30 seconds (`KeystoreManager.AUTH_VALIDITY_SECONDS`). Outside that
  window signing fails unless a `BiometricGate` can show a prompt, which needs
  an Activity. This module passes the Kotlin SDK no `BiometricGate`, so it
  never prompts. **A host that signs without an Activity on screen, for example
  from a background task or a plugin with no UI of its own, cannot sign under
  this policy.** On a device with no screen lock the Kotlin SDK writes new keys
  under the device-bound key instead, and reports that to a Kotlin caller
  (`WalletStorage.effectiveKeySecurityPolicy()`). This module has no call
  that reads it: from JavaScript, a host cannot tell which policy is in effect
  after that fallback.
- `deviceBound` (`DEVICE_BOUND`): identity keys are wrapped by a
  non-exportable Android Keystore key with no authentication gate, so signing
  never prompts. The host gates access to signing itself (its own PIN or
  biometrics). Hardware-backed where the device provides it, software-backed
  Keystore otherwise.

**Choose once per install.** The two policies use different Keystore keys:
identity keys stored under one cannot be decrypted under the other, and have
to be derived again. Mnemonics are not affected by the choice.

The module enforces the choice only **per process**. Within one process, an
`openManager` with another policy than the first one's is rejected with a
`bridge` error ("the policy is fixed per process"). After the process
restarts nothing compares the new policy with the old one: an `openManager`
with the other policy succeeds, and the identity keys stored under the
earlier policy can no longer be decrypted. Keeping the same value across
launches is the host's job: store it with the app's settings, not per
screen or per call.

iOS ignores this option. The Swift SDK's Keychain items are readable only
while the device is unlocked, so calls that sign or read the mnemonic fail
while it is locked.

### Android: what the module holds

- One Room database (`DashDatabase`, a fixed name in the app's database
  folder) and one `WalletStorage`, built on the first `openManager` and
  shared by every manager of the process, as the Kotlin SDK's example app
  shares them. They live as long as the process.
- The `WalletStorage`'s key security policy is the first `openManager`'s.
  A later `openManager` of the same process whose `androidKeySecurityPolicy`
  differs is rejected with a `bridge` error; an omitted one stands for the
  Kotlin SDK's default, `authGated`. A new process starts with no policy (see
  above).
- Per manager, its own Kotlin `Sdk` and `PlatformWalletManager`, closed by
  `closeManager` and when React Native tears the module down (a JavaScript
  reload, for example). An `openManager` for a network whose manager is still
  closing waits for that close to end; for a network whose manager is open,
  it is rejected.
- `iosStorePath` is not used on Android. `storesPostQuantumAddresses` is
  passed to `PlatformWalletManager(..., storesP2pqkhAddresses)` when given.

### Android: building against a local Kotlin SDK

Until `org.dashj:dash-sdk-android` is published (see Status), this is the only
way to build the Android module. The module needs the Kotlin SDK of this
branch, not the last release: the Kotlin SDK at tag `v5.1.1` has neither
three of the calls it makes (`Dashpay.resolveDpnsName`,
`Dashpay.reservePaymentAddress` and `PlatformWalletManager.fetchDashPayProfile`)
nor the error fields it reads (`DashSdkError.delivery` and Rust's own retry
flag, and `DashSdkError.nativeResultCode`, added for this module).

Build the native library and publish the Kotlin SDK to the local Maven
repository (`~/.m2`) under a version of your own:

```bash
cd packages/kotlin-sdk
./build_android.sh   # libdash_sdk_jni.so for arm64-v8a and x86_64
./gradlew :sdk:publishToMavenLocal -PsdkVersion=5.2.0-local
```

Then, in the host app:

1. Add the local Maven repository to the host's own repositories, for the
   `org.dashj` group only. The app's classpath is resolved with the host's
   repositories, so a repository this library declared would not be used. In
   the root `android/build.gradle` of an app made from the React Native
   template:

   ```groovy
   allprojects {
       repositories {
           mavenLocal {
               content { includeGroup "org.dashj" }
           }
       }
   }
   ```

   A host whose `settings.gradle` declares its repositories in
   `dependencyResolutionManagement` adds it there instead.

2. Tell the module which version to depend on, in the host's
   `android/gradle.properties` (or with `-P` on the Gradle command line, or as
   an extra property of the host's root project):

   ```properties
   dashSdkAndroidVersion=5.2.0-local
   ```

Without `dashSdkAndroidVersion`, the module depends on
`org.dashj:dash-sdk-android` at this package's version, as a release will.

### iOS: adopt the UIScene lifecycle

Since the iOS 27 SDK, UIKit stops an app built with it at launch, before any
screen shows, when the app does not adopt the UIScene lifecycle (an
`EXC_BREAKPOINT` in `_UIApplicationEvaluateRuntimeIssueForNoSceneLifecycleAdoption`).
React Native 0.86's template does not adopt it: it makes its window in
`application(_:didFinishLaunchingWithOptions:)` and has no scene delegate.
This module uses no window and no launch options, so it works under either
lifecycle; the host app adopts scenes itself. The example app does it with
React Native 0.86, in `example/ios/DashSdkExample/AppDelegate.swift` and
`Info.plist`:

- `Info.plist` has a `UIApplicationSceneManifest` with one
  `UIWindowSceneSessionRoleApplication` configuration, whose
  `UISceneDelegateClassName` is `$(PRODUCT_MODULE_NAME).SceneDelegate`, no
  storyboard, and `UIApplicationSupportsMultipleScenes` `false`: React Native
  runs one scene.
- The app delegate makes the `RCTReactNativeFactory` and keeps it and its
  launch options. It makes no window and starts nothing.
- The scene delegate's `scene(_:willConnectTo:options:)` makes the window
  with `UIWindow(windowScene:)` and calls
  `startReactNative(withModuleName:in:initialProperties:launchOptions:)` in
  it. It also sets that window as the app delegate's `window`: React Native
  0.86's LogBox makes the app delegate's window key again when it closes.
- UIKit gives the URL or user activity the app was opened with to the
  scene's connection options, not to the app delegate, while React Native
  reads them from its launch options (`Linking.getInitialURL()`). The scene
  delegate adds the first URL context's `url` under `.url` and the first user
  activity under `.userActivityDictionary`, as the example's
  `reactLaunchOptions` does.
- A link that arrives while the app runs reaches the scene delegate's
  `scene(_:openURLContexts:)` and `scene(_:continue:)`, not the app
  delegate's `application(_:open:options:)` or
  `application(_:continue:restorationHandler:)`. An app that handles links
  forwards those two to `RCTLinkingManager`. The example registers no URL
  scheme, so it has neither.

From React Native 0.88 the template has a scene delegate, and
`startReactNative(withModuleName:in:connectionOptions:)` passes the URL and
user activity itself.

### iOS: `use_frameworks!`

The pod builds with static libraries (React Native's default) and under
`use_frameworks!`, for the iOS Simulator, as checked with React Native 0.86:

| Podfile | Debug | Release |
|---|---|---|
| no `use_frameworks!` | builds | builds |
| `use_frameworks! :linkage => :dynamic` | builds | builds |
| `use_frameworks! :linkage => :static` | builds only with `RCT_USE_PREBUILT_RNCORE=0` | builds |

With `:static` linkage, a Debug build against React Native's prebuilt core
fails to link React Native's own debug symbols (in its codegen output and in
other libraries' Fabric components, not in this pod). That is a limit of
React Native's prebuilt core: install the pods with
`RCT_USE_PREBUILT_RNCORE=0 pod install` to build React Native from source.

Under `use_frameworks!`, `pod install` also writes React Native's framework
header search paths into the app project's own `HEADER_SEARCH_PATHS`
(`project.pbxproj`), and does not remove them when the Podfile goes back to
static libraries. When switching back, restore `project.pbxproj` from version
control or remove those paths by hand.

### iOS: three `UserDefaults` keys the Swift SDK reads

The Swift SDK reads `useDockerSetup`, `platformDAPIAddresses` and
`platformQuorumURL` from `UserDefaults.standard` when it is created, to point
itself at a local network. (A devnet manager does not use them: it takes its
quorum service from `openManager`.) In a host app those are the app's own defaults: do
not use these three keys for anything else, or `openManager` connects
elsewhere than the network it was given.

## Devnets

A devnet is opened by its name:

```ts
const manager = await openManager({ network: 'devnet', devnet: { name: 'mezcal' } });
await startSpv(manager, {
  dataDir: `${documentsDir}/SPV/devnet-mezcal`,
  peers: [],
  restrictToConfiguredPeers: false,
});
```

- The SDK turns the name into the URL of the devnet's quorum service,
  `https://quorums.<name>.networks.dash.org`, and takes the quorum keys and
  the DAPI nodes from there. `devnet.quorumUrl` names another service. The
  SDK checks the name in either case.
- `startSpv` announces the devnet's name to its peers. With `peers` empty and
  `restrictToConfiguredPeers: false` it connects to the active masternodes the
  quorum service lists, since a devnet has no seeds; it rejects with a
  `bridge` error when none are listed, or when `stopSpv` is called during the
  lookup. With `peers` empty and `restrictToConfiguredPeers: true` nothing is
  looked up and SPV starts offline.
- `network: 'devnet'` without `devnet`, or `devnet` with another network, is
  refused with a `bridge` error.
- The calls that take a network for an address format
  (`validateCoreAddress`, `paymentAddressString`, `paymentAddressBytes`) take
  `'devnet'` without a name.
- **All devnets are one network to the SDKs' stores.** One devnet manager can
  be open at a time, and the rows stored for one devnet show up when another is
  opened. Delete the devnet's wallets with `deleteWallet`, then clear the app's
  data, before opening another devnet.
- **A separate `iosStorePath` per devnet is not enough.** The Keychain is
  shared, and a phrase has the same wallet id on every devnet: deleting the
  wallet on one devnet deletes its mnemonic and keys for the others too. Never
  use one phrase on two devnets in the same app.
- Name the shielded store and the SPV folder after the devnet, as above.
- Opening a devnet looks its nodes up over the network, so `openManager` can
  take several seconds, and rejects when the quorum service does not answer.
- A `quorumUrl` with `http://` works only if the app allows cleartext traffic
  (App Transport Security on iOS, the network security configuration on
  Android).

## Where the mnemonic lives

`createWallet` takes `mnemonicStorage`, and the host picks one per wallet:

| | `stored` (the default) | `hostHeld` |
|---|---|---|
| Where the mnemonic is | An encrypted copy in the SDK's store: the Keychain on iOS, Keystore-wrapped storage on Android | The native module's memory only. Nothing is written |
| After an app start | Calls that derive or sign from it work with no step | `loadWallets` lists the wallet; calls that derive or sign from the mnemonic reject until `unlockWalletWithMnemonic(manager, walletId, mnemonic)` |
| The phrase goes away | With `deleteWallet` | With `lockWallet`, `deleteWallet`, `closeManager`, a JavaScript reload, or the end of the process |
| A locked device | Reads of the mnemonic fail (see [Errors](#errors)) | Reads of the mnemonic work: they do not touch the device's key store |

`hostHeld` is for a host wallet that already keeps the mnemonic in its own
encrypted store and does not want a second copy on the device:

```typescript
// First run: nothing is stored.
const walletId = await createWallet(manager, { mnemonic, mnemonicStorage: 'hostHeld' });

// Every later start, and after every closeManager:
const [walletId] = await loadWallets(manager);
await unlockWalletWithMnemonic(manager, walletId, mnemonic); // the host reads it from its own store
```

- `unlockWalletWithMnemonic` holds the phrase only after Rust has confirmed
  it reproduces this wallet's keys. Another wallet's mnemonic rejects with a
  `wallet` error, code 2; text that is no mnemonic with a `wallet` error,
  code 6. The refused phrase is not held; a mnemonic already held for the
  wallet stays, and `lockWallet` drops it.
- Before `unlockWalletWithMnemonic`, a call that needs the mnemonic rejects
  as for a wallet that has none: on Android a `wallet` error, code 6, "no
  mnemonic stored for the supplied wallet_id". Calls that need no mnemonic
  keep working: `loadWallets`, the syncs, the name and profile reads, and
  `bindShielded` for an account that was bound before.
- The phrase is not handed over for each operation. Rust asks for it through a
  synchronous native callback that JavaScript cannot answer, so the native
  module keeps it in memory between `unlockWalletWithMnemonic` and
  `lockWallet`.
- Identity private keys are not covered. The SDKs derive them from the
  mnemonic and store them in the Keychain and in Keystore-wrapped storage
  under either value; `deleteWallet` removes them.
- Nor is the key `syncKeyExchangeContactRequests` keeps in the same store: one
  random key per wallet, never derived from the mnemonic, that the secrets of
  the wallet's key exchanges are wrapped under. `deleteWallet` removes it too.
- `unlockWalletWithMnemonic` also works on a `stored` wallet: its calls then
  read the held phrase until `lockWallet`, and the stored copy stays.
- `unlockWallet`, without a mnemonic, is a different call: it verifies the
  mnemonic the wallet already has, stored or held, and resolves `false` for
  a `hostHeld` wallet whose phrase has not been handed over.
- The wallet calls that work on the stored mnemonic see a held one this way:
  `walletMnemonic` returns it (before a stored one), `deleteWalletMnemonic`
  wipes it too, and `walletIdsWithMnemonic` lists stored mnemonics only, so
  not a `hostHeld` wallet.

## Encoding

- **Bytes** (ids, addresses, hashes) are hex strings without `0x`. Results are
  always lowercase; arguments may use either letter case. A value of the wrong
  length for its type is refused before any SDK call.
- **Core transaction ids** (`Txid`) are in display order: the order block
  explorers, Dash Core and the DashPay payments list show, the reverse of the
  bytes on the wire. This holds for every txid a call returns (a sent
  payment, stored transactions and outputs, asset locks, drains, events,
  `heldAssetLock`) and for every txid a call takes (the resume and reclaim
  calls, `storedTransactions`), on both platforms; the native modules
  reverse the SDKs' wire-order bytes in both directions. An outpoint is a
  txid in that order with its output index (`vout`), or the text
  `<txid>:<vout>` (`outPointHex`, `outPoint`), the key the SDKs store asset
  locks by. A Core block hash (`StoredTransaction.blockHash`) is written the
  same way. A masternode's `proTxHash` is not a txid here: it is its key on
  Platform and keeps the wire order the voting and withdrawal calls take.
- **Every 64-bit quantity** is a decimal string: credits, revisions, block
  heights, note counts, store positions, the sync interval and timestamps. A
  JavaScript number is exact only up to 2^53 - 1, about 90,072 DASH in
  credits. 1,000 credits are one duff; 10^11 credits are one DASH.
- Account numbers, indexes, limits and page counts are numbers.
- A tagged union carries its tag in `kind` (results) or `type` (events).
- **Document JSON** (`queryDocuments`, `fetchDocumentHistory`, and
  `fetchDocument` on Android) is the SDKs' JSON text, passed on unchanged, so
  the hex rule above does not apply to it. Every identifier is a base58
  string, the form an id argument takes: `$id`, `$ownerId` and the other `$`
  ids, and each property the document type declares as an identifier (a byte
  array with `contentMediaType` `application/x.dash.dpp.identifier`, such as
  the Keyword Search contract's `contractId`), inside objects and arrays too.
  Other byte arrays are base64 strings. iOS `fetchDocument` returns a flat
  object of its own instead (see `fetchDocument`).

## Handles

- A **manager** is an opaque `ManagerId` string from `openManager`. There is one
  per network per process: a second one would share the first one's stores, so
  `openManager` rejects for a network that already has an open manager, and
  waits while one of that network is still shutting down (after `closeManager`
  or a JavaScript reload). `closeManager` shuts it down. From the moment it is
  called, the manager id is unknown to every other call, which rejects with a
  `bridge` error, and the manager's events stop. A second `closeManager` of
  the same id while the shutdown runs waits for that shutdown and resolves
  with it on iOS, and rejects with a `bridge` error on Android. **Its promise
  can take tens of seconds to resolve, on both platforms**: it waits for
  every native operation already running, such as a sync pass or a payment
  in flight, and has no upper bound if one never returns. Do not block the
  UI on it. One exception, on iOS: the Platform address calls of
  `addresses.ts` (transfers, withdrawals, fundings from an asset lock) run on
  the wallet's `ManagedPlatformAddressWallet`, which the Swift SDK's
  `PlatformWalletManager.shutdown()` does not wait for. Let them settle
  before closing. A funding cut off usually leaves its lock in
  `walletAssetLocks`, to resume once the manager is open again, but the SDK
  stores that row on a best-effort basis: a broadcast lock can be missing
  after a restart. Keep the outpoint a rejection names (`heldAssetLock`)
  whenever one arrives, and never read a missing row as proof that nothing
  was sent.
- A **wallet** is its 32-byte wallet id. The id belongs to one network:
  `deleteWallet` on a manager of another network rejects and removes nothing,
  as it does for a stored wallet whose network is not recorded. While any
  manager is creating a wallet, `deleteWallet` rejects on iOS and waits on
  Android.
- A **contact request** is the pair of identity ids it is between.
- A wallet's mnemonic crosses the bridge from JavaScript to native in
  `createWallet`, and again in each `unlockWalletWithMnemonic` of a `hostHeld`
  wallet. By default both SDKs keep an encrypted copy (Keychain on iOS,
  Keystore-wrapped storage on Android) and read it for signing, and
  `deleteWallet` removes it; with `hostHeld` they keep none (see
  [Where the mnemonic lives](#where-the-mnemonic-lives)). Signers stay native.
- `generateMnemonic` returns a new recovery phrase to JavaScript in plain
  text, and `validateMnemonic` takes one from JavaScript. That copy is the
  host's to protect: never log it, show it only behind the host's own gate,
  and drop every reference to it once the wallet is created or the user
  leaves the flow.
- Three wallet calls return secrets the SDKs store, for reveal screens only:
  `walletMnemonic` (a wallet's stored mnemonic, or the one the native module
  holds in memory for it), `coreAddressPrivateKey`
  (one Core address's private key) and `providerKey` with
  `includePrivate` (a provider key's private half). The same rules apply:
  call them only after the host has authenticated the device owner, never
  log the value, and drop it when the screen goes away.
- When `createWallet` rejects, the wallet is normally gone again. If its
  removal was refused too, the rejection's `message` says so and a wallet
  without a stored mnemonic may remain: `loadWallets` lists it and
  `deleteWallet` removes it.
- Pass each argument as the type the API declares. React Native does not
  type-check arguments, so the native modules do, before any SDK call: a
  missing or `null` required argument or field, a field of the wrong type, and
  a number that is not a whole number in range are rejected as a `bridge`
  error that names the argument and never repeats its value. A top-level
  argument of the wrong JavaScript type is a `bridge` error on iOS; on Android
  React Native refuses it itself, as a plain JavaScript `Error`.
- A few fields must be present and may be `null`, which means something
  there: `tokenUpdateConfig`'s `maxSupply`, `identityId` and `position`
  (`null` removes the setting) and an `executeBatch` item's `pricing` (`null`
  stops direct purchases). Leaving one out is a `bridge` error on both
  platforms. React Native on iOS drops a `null` field of an object before the
  module sees it, so for these objects the call also sends `$nullFields`, the
  names of the object's `null` fields
  ([`src/internal/null-fields.ts`](src/internal/null-fields.ts)).

## Events

`addListener(listener)` receives one stream for every open manager; each event
names its manager. The events are `shieldedBalance`, `shieldedSyncProgress`,
`shieldedTreeProgress`, `shieldedSyncCompleted`, `dashPaySyncing` and
`pendingOperationResolved` (see `DashSdkEvent` in `src/types.ts`). The stream fans in from every native module
that sends events (see [Package layout](#package-layout)): an area module's
events arrive on the same listener, and `remove()` ends them all. Events emitted while no listener is attached
are not kept: after attaching, read the current state with `shieldedBalance`.
`remove()` on the returned subscription stops delivery. The events of an
event subscription (`subscribeToEvents`) do not come here: each goes to its
own subscription's listener (see [Event subscriptions](#event-subscriptions)).

A `shieldedBalance` event carries the latest state, and a revision can be
skipped. `dashPaySyncing` mirrors a flag both SDKs read about once a second,
so a pass shorter than that can go unreported. On Android that
once-a-second read starts with `startDashPaySync`, or with `loadWallets`
when it restores at least one stored wallet, and with nothing else:
`dashPaySyncNow` alone does not start it, so before either its passes send
no `dashPaySyncing` event. `stopDashPaySync` does not stop the read.

A `pendingOperationResolved` event says that the wallet closed a pending
operation, and carries it as `pendingOperations` lists it. It is a signal to
read that list again (see [Pending operations](#pending-operations)).

## Sync loops

Neither SDK starts a sync by itself. `startShieldedSync` starts the shielded
pool sync, and `startDashPaySync` the DashPay sync, which is what fills and
refreshes the cached profiles and contact lists. `loadWallets` brings back what
an earlier sync stored, so after a restart `getOwnProfile` and
`getContactProfile` give the last known profiles, also offline. A profile no
sync has read yet is `null` until `startDashPaySync` or `dashPaySyncNow` has
run: before that, `null` does not say that the identity has no profile. Before
an app offers to create one, it asks Platform with `fetchProfile`. A profile
there rules creating out. `null` there means no usable profile: a profile
document with no field the SDK keeps reads the same, and `createProfile` then
fails because the identity already has one, so use `updateProfile`.

`dashPaySyncing` events depend on a separate read of the syncing flag. On
iOS the Swift SDK reads it from `openManager` on, so a pass of either call
sends them. On Android the read starts only with `startDashPaySync`, or with
`loadWallets` when it restores at least one stored wallet: a
`dashPaySyncNow` pass before either sends no event (see [Events](#events)).

Neither SDK announces an incoming contact request. Run `syncContactRequests`
or `dashPaySyncNow` and read `contactLists`. Neither of the two reads the
private requests: `syncPrivateContactRequests` (`core.ts`) reads those of
protocol version 15, and `syncKeyExchangeContactRequests` (`dashpay.ts`) those
that came through a key exchange (protocol version 16). An app that shows
requests runs both when the user refreshes the list.

### Contact requests at protocol version 16

Rust says which kind of request goes to a contact. The order, for every send and
every accept:

```typescript
await syncKeyExchangeContactRequests(manager, walletId); // once more before each
const route = await contactRequestRoute(manager, walletId, identityId, contactId);
if (route === 'keyExchange') {
  // Private, and paid from the shielded balance: tell the user first.
  const outcome = await sendKeyExchangeContactRequest(manager, walletId, {
    account: 0, senderId: identityId, recipientId: contactId, intent: 'first',
  }); // 'sent', or 'alreadySent': then nothing was sent or paid
}
```

- The older sends take an `intent` too, and resolve with an `outcome`, `'sent'` or `'alreadySent'`.
  `'first'` finds a request that this identity sent before, from any device, and sends and
  pays nothing then. `'again'` sends another one, which is paid for again: the repair for a
  contact whose payments do not arrive. It also gives `'alreadySent'`, and pays nothing, where
  the wallet only now finds a request that was sent since it last looked. It carries the same Dash addresses as before; only
  the shielded address in it is new.
- An older request normally carries a shielded address of the sender, for the contact to pay
  them at privately. Where the wallet could give none, the request goes out without it, and the
  older sends and accepts say why in `missingShieldedAddress` (`null` otherwise). Tell the user
  unless its `isExpected` is true: then it is so for every request, on this network or with this
  library, or your app asked for it. `shieldedNotSetUp` is the one an app can avoid: call `bindShielded` for the wallet
  before it sends.
- For a user who does not want a contact to pay them at a shielded address, pass
  `shieldedAddress: 'leaveOut'` to `sendContactRequest` and `sendPrivateContactRequest`, or
  `'leaveOut'` as the last argument of `sendContactRequestFromQr` and of the older accepts. It is
  for that request alone, and an address the contact has from before can still be paid.
- `classical` names the older calls: `sendContactRequest`,
  `sendPrivateContactRequest`, `acceptContactRequest`, `acceptPublicContactRequest`,
  `acceptPrivateContactRequest`. `keyExchangeKeysMissing`
  and `classicalKeysMissing` name keys the identity has to add first
  (`prepareKeyExchangeKeys`, `prepareClassicalDashPayKeys`). Pass the prepared
  rows to `updateIdentity` unchanged, one kind at a time: until one update has
  landed both kinds are given the same key ids.
- To accept, call `acceptContactRequestThroughKeyExchange` where the route is
  `keyExchange`. Look at `contactLists` after the sync first: a sender who is
  `established` by then was answered before, and there is nothing to pay.
- Where the route is `classical`, the answer to a request that came privately is
  paid from the shielded balance too: `privateContact` says so
  (`receivedPrivately`). Ask the user, then call `acceptPrivateContactRequest`.
  Else call `acceptPublicContactRequest`, which never pays from the shielded
  balance: it rejects with `wallet` code 68 and nothing sent where the wallet finds
  a private request only then. `acceptContactRequest` picks the reply itself, and
  pays for a private one.
- `intent: 'rotation'` gives a contact a new shielded address. Offer it only
  where `latestContactRequests` says `rotation: 'possible'`. `notReadYet` asks for
  a sync first; the other values name why none can follow. Every call can pay, a
  repeated one included, so send it only on the user's explicit wish.
- A contact code belongs to the identity that showed it. `showContactCode` gives the
  one to show, with its kind and until when it is valid. Who scans one reads its
  username (`contactCodeUsername`), resolves it (`resolveName`), asks the user about
  its owner and follows the route: where that is `keyExchange`,
  `sendKeyExchangeContactRequestFromCode` sends the first request, and
  `hasContactCodeProof` of its answer says whether it carries the proof that it came
  from the code. `contactRequestsFromCode` names the senders whose pending requests
  came from a code the identity showed on this device: show those first. They wait for
  the user like any other, and nothing is paid without a tap. A code has a key in it:
  never log it.
- A reply or rotation uses the newest key exchange between the two identities,
  whichever of them wrote it, whose recipient still holds the key it was written
  to, neither disabled nor expired. Only when there is none does it also pay for a
  new key exchange (58,027,200 credits more). Count payments by entries, not by
  amount.
- A send or an accept takes a minute or two. Keep its promise outside the
  screen that started it, and offer no second one for the pair while it runs: the
  wallet holds the pair of a request that is being sent as it holds one that is
  not settled (`privatePairHeld`, `keyExchangeRequestPending`), so its hold alone
  does not tell the two apart.
- A sync can end without an error and still leave requests for a later one. The
  report's `disposition` says so, and its counts do not: `complete` left none,
  `readAgain` left some that another read may reach, and `blocked` some that
  another read right now would not reach either (the device's secret store is
  locked, or a node is behind). Rust reads a second time itself where that helps.
- `syncContactRequestsReporting` reads the public requests and names the
  identities it did not cover. It resolves also when Platform answered for none
  (`reachedNone`). `dashPaySyncNow` counts a wallet as fine when only some of its
  identities were read.

Core SPV sync (`startSpv`, `stopSpv`) and the Platform address balance sync
(`startPlatformAddressSync`, `syncPlatformAddressNow`) are started from
`sync.ts` too, and so are their status reads and those of the shielded and
DashPay syncs. Their events (`spvProgress`, `spvTip`,
`platformAddressSyncWalletResult`, `platformAddressSyncCompleted`; see
`SyncEvent`) come from the native module `DashSdkSync`, which forwards a
manager's events from the first call of `sync.ts` that names that manager.
`resyncWallet` is the recovery for a wallet whose synced data is wrong or
stuck: it reads the chain again and deletes nothing.
`resetPlatformAddressSyncState` resets what the SDK holds in memory and leaves
the SDK's stored rows as they are: both SDKs leave those to the host, and this
package never writes the SDKs' stores.
It ends every `discoverPostQuantumAddresses` of the manager first. When one does
not end within half a minute it rejects, and earlier wallets may already have
been reset: call it again until it succeeds before clearing rows of your own.
The Platform address sync events and `syncPlatformAddressNow`'s result
carry a pass id: after a reset, drop every event whose id is below the one
`syncPlatformAddressNow` resolved, which came from a pass that began before
the reset.

The Platform address balances of `addresses.ts` (`platformAddresses`,
`platformAddressBalances`, `platformAddressTotalCredits`) are what the last
Platform address sync stored. Run `syncPlatformAddressNow`, or start
`startPlatformAddressSync`, first (both in `sync.ts`), or credits received
elsewhere stay missing. A funding from a new Core asset lock
(`fundPlatformAddressesFromAssetLock` and its variants, and their resume)
broadcasts the lock through the manager's SPV client: start it with
`startSpv` (`sync.ts`) and let it sync first.

The post-quantum (P2PQKH) address calls of `addresses.ts` need a manager
opened with `storesPostQuantumAddresses: true`; without it neither SDK
stores such addresses. From protocol version 16 they are the only addresses
of the wallet that can receive credits.

These addresses derive from the mnemonic, which the wallet does not keep, so a
balance sync can find one used but cannot derive the ones after it. Call
`discoverPostQuantumAddresses` once when a wallet is restored and once each
time it is unlocked (after `loadWallets` at an app start, or after
`unlockWalletWithMnemonic` for a `hostHeld` wallet). Rust then derives what is
missing and syncs until no further address is used, in that one call. Do not
loop over `derivePostQuantumAddresses` and a sync instead:

```typescript
const stop = new PostQuantumDiscoveryStop(); // stop.stop() ends the search early
const found = await discoverPostQuantumAddresses(manager, walletId, { stop });
if (!found.showsEveryCredit) {
  // The post-quantum balance may be missing credits: say so, and search again later.
}
```

Only `isComplete` (`end` is `complete`) says that every address was found.
Decide the warning from `showsEveryCredit`, never from a list of ends, and show
it after a rejection too. Both speak for every key type a post-quantum address
may use: the first search looks at the ones the wallet does not hold, and keeps
one that was used. Make a new stop for each search. On iOS
`deleteWallet` and `removeIdentityFromDevice` are refused while a search runs:
stop it and wait for it first. On Android `deleteWallet` stops the wallet's
search itself and waits for it, 30 seconds at most.

`lockWallet` stops the wallet's searches and does not wait for them. The step
under way, such as a balance pass, is finished first and can still end or fail
a search in its own way. The seed is gone once the search settled.

A search may hold the wallet's seed until it ends, so stop it when the app goes
to the background and call it again when the app returns, also when it failed
meanwhile. With SPV as the only quorum source (`setQuorumMode` `spv`) a search
fails until SPV can serve the quorum keys. A `platformAddressSyncWalletResult`
event with `success` says that proofs were just verified for its wallet: call a
search that failed again then, once. The example app does both (`example/src/screens/addresses/postQuantumSearches.ts`).

`transferPlatformCreditsToDestinations`, `withdrawPlatformCredits`,
`withdrawPlatformCreditsAmount` and the withdrawal preflights spend from the
account's P2PKH and post-quantum addresses alike. To sign for a post-quantum
address Rust reads the wallet's mnemonic, so a `hostHeld` wallet must be
unlocked first; otherwise the call rejects as described in
[Where the mnemonic lives](#where-the-mnemonic-lives), with nothing sent. The
balances these calls resolve with are those of P2PKH addresses: the list is
empty when only post-quantum addresses changed, and `postQuantumAddresses`
has the new balances.

`registerIdentityFromAddresses`, `topUpIdentityFromAccountAddresses`
(`identities.ts`) and `shieldFromPlatformAddress` (`core.ts`) do the same, and
need the mnemonic in the same way. `topUpIdentityFromAddresses` is the older
top-up: its caller names the inputs, which can be P2PKH addresses only.

## Tracked masternodes

A tracked masternode is one the user follows without a wallet that owns it.
The calls are in `src/sync.ts`, beside the ones for a wallet's own
masternodes (`masternodes`, `masternodeWithdrawalKeys`,
`masternodeWithdraw`), and return the same `Masternode` record with `source`
`tracked`. Rust reads the search text, keeps the set and decides what a key
is and what it may sign; the package copies values.

| Call | What it does |
|---|---|
| `locateMasternode(manager, query, searchPlatform)` | Finds the masternodes an IP, a proTxHash (as explorers print it) or a private key names. For a key each match lists the roles it fills (`matchedKeys`). `searchPlatform` also asks Platform for the owner and payout roles, which shows a node the key's hash: pass `true` only when the user asked for it. |
| `trackMasternode(manager, proTxHash, label?)` | Starts tracking; resolves the new record. Rejects when it is tracked already. |
| `trackedMasternodes(manager)` | The tracked set, in the order tracked. |
| `refreshTrackedMasternode(manager, proTxHash)` | Asks the network for the list entry, the Platform identities and, once, the registration. An owner-key withdrawal needs one refresh first, which learns the owner key hash. |
| `setTrackedMasternodeLabel(manager, proTxHash, label)` | Renames; `null` or a blank label clears it. |
| `untrackMasternode(manager, proTxHash)` | Stops tracking; resolves whether a record existed. |
| `trackedMasternodesAreDurable(manager)` | Whether the set is still there after a restart. |
| `masternodeCapabilities(roles)` | What a host that holds the keys of `roles` can do (`canWithdraw`, `canVote`, `canUpdateService`, `identifiesPlatformNode`). Rust decides: never derive a capability from a role in JavaScript. No manager, no network. |
| `verifyMasternodeKey(manager, proTxHash, role, key)` | Checks a private key against a role's key of a masternode, locally: `matches`, `doesNotMatch`, or `unverifiable` (the reference is not known; not a pass). |
| `trackedMasternodeWithdraw(manager, { proTxHash, amountCredits, role, key, destinationAddress? })` | Withdraws credits of an evonode's Platform identity to Core, signed with the owner key (`role` `owner`: pays the registered payout address) or the payout address key (`ownerPayout`: pays `destinationAddress`, or the payout address). Resolves the remaining balance. |

A `proTxHash` is 32 bytes of hex in wire order, as a match and a record
carry it (see [Encoding](#encoding)); the claimable balance is the balance
of the identity whose id is those bytes reversed (`getIdentityBalance`).

The tracked set is stored per network where `trackedMasternodesAreDurable`
resolves `true`, and `loadWallets` reads it back, with or without a stored
wallet. Call `loadWallets` on a newly opened manager before the first
change to the set: each change stores the whole set the manager holds in
place of the stored one.

**The withdrawal pays.** Only after a rejection whose `delivery` is `notSent`
may a withdrawal be submitted again without a check: nothing left the wallet.
Once the withdrawal may have reached a node, any outcome
short of the proved balance rejects with wallet code 42
(`masternodeWithdrawalUnconfirmed`): it may have executed. After that error,
after a rejection whose `delivery` is `maybeSent`, and after one with no
`delivery` at all, do not withdraw again before checking whether the
withdrawal went through, for example that the payout arrived on Core. The
claimable balance alone does not prove it: the evonode's rewards, another
withdrawal or a transfer change it too.

A key that is not the chosen role's key of this masternode is refused as
`notSent`, with `retryable` `false`: repeating the same call is no use, and a
new attempt with the right key can be made at once. Text that is not a key, or a WIF of another network, is refused
before anything is sent as well, but without a `delivery`. Call
`verifyMasternodeKey` first: it rejects for such text and sends nothing. Use
only that it rejects, not its verdict: it prefers a loaded wallet's record of
the masternode over the tracked one, and the withdrawal checks the key
against the tracked record itself.

**The key and the search text are secrets.** An owner or payout key is used
for the one call it is passed to and stored nowhere, on either platform, and
`locateMasternode`'s `query` can be a private key. Neither native module logs
such a text, puts it in an error message, caches it or stores it; a rejection
names the argument, never its value. What the copies are:

- **JavaScript.** A string cannot be zeroed. Hold it in memory only for the
  one call (not in navigation state, a store, a log or the clipboard) and
  drop every reference when the call returns.
- **Android.** The text crosses React Native as a `java.lang.String`, which
  cannot be zeroed either. The Kotlin SDK copies it to UTF-8 bytes, which it
  zeroes before the call returns, and the JNI layer reads those bytes into a
  buffer it zeroes after the one C call. The wallet function behind it makes
  one more copy for the call and does not zero it.
- **iOS.** The text crosses React Native as an `NSString` and reaches the
  wallet function as a C string. The Swift SDK zeroes nothing, and the wallet
  function's own copy is not zeroed either.

Platform differences: a failed read of `trackedMasternodes` rejects on both
platforms (unlike `masternodes`, which returns an empty list on iOS). On iOS a `query`,
`key`, `label` or `destinationAddress` that contains a NUL character is a
`bridge` error before the SDK call. Both native modules refuse a role name
they do not know with a `bridge` error; which roles a call takes is Rust's
to say.

Not in this package: the Swift SDK's calls that update a tracked
masternode's service (`trackedMasternodeUpdateService` and its prepare
call), which the Kotlin SDK does not have either.

## Event subscriptions

`subscribeToEvents(manager, filters, options, listener)` (`src/platform.ts`)
streams the committed state transitions that match any of `filters`, from
protocol version 16. It wraps the Swift SDK's `SDK.subscribeToEvents` and its
`PlatformEventSubscription`, and the Kotlin SDK's `Sdk.subscribeToEvents` and
its `EventSubscription`, over the Rust SDK's `subscribe_to_events`, which
decides everything: the sources, reconnects, proofs, what a checkpoint means
and when the subscription is interrupted.

```typescript
import { subscribeToEvents, isDashSdkError } from '@dashevo/react-native-sdk';

const subscription = await subscribeToEvents(
  manager,
  [{ type: 'documents', dataContractId: contractId, documentTypeName: 'note' }],
  { fromBlockHeight: saved }, // a decimal string; leave it out for a live start
  (event) => {
    if (event.type === 'stateTransition') show(event.blockHeight, event.stateTransitionHash);
    if (event.type === 'checkpoint') save(subscription.resumeHeight);
    if (event.type === 'interrupted') pollAnotherWay();
  },
);

const end = await subscription.ended; // after subscription.remove(), its manager's close, or an SDK error
save(end.resumeHeight);
if (end.kind === 'failed') report(end.error); // a DashSdkError, as every call rejects with
```

- **Types.** The filters, options and events have the web SDKs' names and
  tags (`StateTransitionFilter`, `SubscribeToEventsOptions`,
  `SubscriptionEvent`), with this package's encodings: heights, times and
  durations are decimal strings, hashes and the transition bytes hex, and
  where and price clauses JSON text in the form `queryDocuments` takes its
  `where` (`[{"field": …, "operator": …, "value": …}]`; a price clause is one
  clause without its field). An option left out keeps the Rust SDK's
  default; this package has no defaults of its own and checks no count,
  size or combination: the Rust SDK refuses what it does not take.
- **Opening.** The promise resolves once the subscription is open, with
  its first resume height in `subscription.resumeHeight`. A refused open
  rejects it, as every call rejects: below protocol version 16 the Rust SDK
  refuses with `ProtocolVersionNotActive`.
- **The end.** `subscription.ended` resolves, and never rejects, with
  `{ kind: 'removed' }` after `remove()`, `{ kind: 'managerClosed' }` when
  the manager closes, or `{ kind: 'failed', error }` when an SDK error ended
  it, `error` a `DashSdkError` with the same fields as a rejection. Each
  carries the final `resumeHeight`: save it and pass it as `fromBlockHeight`
  to continue. The SDK's errors are terminal: open a new subscription.
- **One event at a time.** The native module reads the next event from the
  SDK only after the listener has returned for the one before (JavaScript
  acknowledges each event), so a slow listener slows the read and at most
  one event waits between the SDK and the listener. The resume height
  therefore never passes an event the listener did not receive. The listener
  is never called before `subscribeToEvents` resolves, nor after `remove()`;
  one that throws still gets the next event.
- **Lifecycle.** `remove()` cancels the subscription natively and stops
  delivery at once; calling it again does nothing. Closing its manager ends
  it (`managerClosed`), and so does a JavaScript reload, which cancels every
  subscription of the torn-down module and reports nothing. No native
  subscription outlives the JavaScript instance that opened it.
- **What the events mean** is the Rust SDK's: a `checkpoint` at height h
  says every match through h was delivered, and the resume height is h + 1;
  delivery is at least once; a transition that failed is never delivered;
  `matchedFilters` and `matchedBatchPositions` are the node's word, not
  proved; `interrupted` means no source can stream until `resumed`.

Where the platforms differ:

- A price clause that is not a JSON object of exactly a string `operator`
  and a `value` is a `bridge` error on Android, where the Kotlin SDK takes
  the two apart (`PriceClause`), and the Rust SDK's `sdk` error on iOS,
  where the Swift SDK passes the text whole.
- A manager that closes while a subscription opens: the open rejects with a
  `bridge` error, or, when the open had already been reported, the
  subscription ends `managerClosed` at once. On Android which of the two
  happens depends on timing; on iOS the second only when the close comes
  after the open returned.
- The resume height `subscribeToEvents` resolves with is the one the SDK
  reports at the open on iOS. On Android it can already be one checkpoint
  later, when that checkpoint was read before the open was reported; the
  checkpoint is then the first event delivered.

The manager's own subscription, the state transition watch, which wakes the
Platform address and DashPay syncs on a match, is read and set with
`isStateTransitionWatchRunning`, `isStateTransitionWatchStreaming`,
`setStreamPlatformAddresses` and `streamsPlatformAddresses` (`src/sync.ts`).
`setStreamPlatformAddresses` is off on every new manager, and turning it on
tells the nodes streamed from which addresses belong together (see its doc
comment): a host that keeps the choice sets it again on each manager it
opens.

## Evidence of a write's wait

A write that waits for Platform's response can also return what the SDK
verified of that wait: the proof's guarantee, the owner's balance, the
response metadata, the verified receipt and, from protocol version 16, the
state before the block. Ask for it by calling the write's `...WithWaitResult`
form instead of its plain form; it takes the same arguments, signs and sends
the same transition and fails the same way. Rust verifies everything and
gives every reason; the native modules only convert it, on both platforms
into the same shape (`src/tokens.ts`), and nothing is read from the network
again to fill it in.

- The votes signed with a stored voting key
  (`castDecisionProposalVoteWithWaitResult`,
  `castMultipleChoiceProposalVoteWithWaitResult`,
  `castContestedResourceVoteWithWaitResult`), the native SDKs' own typed
  writes, resolve with a `WaitEvidenceResult`: `available` with the vote's
  `WaitEvidence`, or the reason there is none, `notWritten` or `unreadable`,
  as a wallet write's evidence gives it. A vote returns no value, so that is
  the whole result. A resolved promise means the vote went through: a
  missing or unreadable evidence never rejects it, and is no reason to vote
  again (decision D-100 = A).
- The wallet's writes resolve with a `WalletWriteResult<T>`: `value`, what
  the plain form returns, and `evidence`, a `WalletWriteEvidenceResult`.
  These are the identity credit, token, document, contract, identity key,
  name, proposal, moderation and fee share writes, the masternode vote the
  wallet signs with its own key (`castMasternodeContestedResourceVoteWithWaitResult`),
  the masternode withdrawals, the shielded spends and shields, the token
  pool writes, the asset-lock shielded writes (the funding, its resume and
  the seed pool run), the Platform address funding to typed destinations, and
  the DashPay writes that publish a document (the public contact request
  sends, the public accept, contact info and the profile writes) with the
  invitation claim, and the DashPay writes paid from the shielded pool (the
  private contact request and its accept, the requests through a key
  exchange and their accept, and a private document entry).
  Those whose plain form returns nothing (the credit transfer and
  withdrawal, the two identity key updates, the token writes that resolve
  `void`, the shielded spends and the tip, the token pool writes but the
  shield from an identity, the asset-lock shielded writes, and the accept
  through a key exchange) resolve with the `WalletWriteEvidenceResult` alone.
- The wallet drain (`shieldedFundFromWalletDrainWithWaitResult`) resolves
  with a `WalletDrainWithEvidence`: `outcome`, exactly what the plain form
  resolves with, and `evidence`, `null` whenever the outcome has an error
  and otherwise a `WalletWriteEvidenceResult`. A drain reports a failure the
  SDK sees in its outcome instead of rejecting, and a `WalletWriteResult`
  means the write succeeded, so the drain does not use that type.

```typescript
const { value: identityId, evidence } = await resumeIdentityWithAssetLockWithWaitResult(
  manager, walletId, { outPointTxid, outPointVout, keySet },
);
showIdentity(identityId); // the registration succeeded, whatever `evidence` says
if (evidence.kind === 'available') {
  for (const { step, wait } of evidence.steps) {
    if (wait.kind === 'waited') {
      showReceipt(step, wait.evidence.receipt); // `null` when the node sent none
    } else {
      showWhyNoWait(step, wait.reason.type); // here earlierResultAdopted (see the table); other for a newer reason
    }
  }
}
```

| Call | Resolves with | Its step | When the step is `absent`, today |
|---|---|---|---|
| `registerIdentityWithFundingWithWaitResult` | `WalletWriteResult<IdentityId>` | `identity_create` | `provedByLaterRead` or `effectProvedByLaterRead` (see below) |
| `registerIdentityFromAddressesWithWaitResult` | `WalletWriteResult<IdentityId>` | `identity_create_from_addresses` | never |
| `resumeIdentityWithAssetLockWithWaitResult` | `WalletWriteResult<IdentityId>` | `identity_create` | `earlierResultAdopted`, `provedByLaterRead` or `effectProvedByLaterRead` (see below) |
| `topUpIdentityFromAddressesWithWaitResult` | `WalletWriteResult<Credits>` | `identity_top_up_from_addresses` | never |
| `topUpIdentityFromAccountAddressesWithWaitResult` | `WalletWriteResult<Credits>` | `identity_top_up_from_addresses` | never |
| `topUpIdentityFromCoreWithWaitResult` | `WalletWriteResult<Credits>` | `identity_top_up` | never |
| `resumeTopUpWithAssetLockWithWaitResult` | `WalletWriteResult<Credits>` | `identity_top_up` | never |
| `resumeTopUpToRecordedRecipientWithWaitResult` | `WalletWriteResult<IdentityTopUpResult>` | `identity_top_up` | never |
| `transferCreditsWithWaitResult` | `WalletWriteEvidenceResult` | `identity_credit_transfer` | `provedByLaterRead` only |
| `transferCreditsToAddressesWithWaitResult` | `WalletWriteResult<Credits>` | `identity_credit_transfer_to_addresses` | `provedByLaterRead` only |
| `withdrawCreditsWithWaitResult` | `WalletWriteEvidenceResult` | `identity_credit_withdrawal` | `provedByLaterRead` or `effectProvedByLaterRead` (see below) |
| `reclaimInvitationAsTopUpWithWaitResult` (`dashpay.ts`) | `WalletWriteResult<Credits>` | `identity_top_up` | never |
| `reclaimInvitationAsNewIdentityWithWaitResult` (`dashpay.ts`) | `WalletWriteResult<IdentityId>` | `identity_create` | `earlierResultAdopted`, `provedByLaterRead` or `effectProvedByLaterRead` (see below) |
| `tokenTransferWithWaitResult` (`tokens.ts`) | `WalletWriteResult<TokenBalances \| null>` | `token_transfer` | never |
| `tokenMintWithWaitResult` (`tokens.ts`) | `WalletWriteResult<TokenBalances \| null>` | `token_mint` | never |
| `tokenBurnWithWaitResult` (`tokens.ts`) | `WalletWriteResult<TokenBalances \| null>` | `token_burn` | never |
| `tokenFreezeWithWaitResult` (`tokens.ts`) | `WalletWriteEvidenceResult` | `token_freeze` | never |
| `tokenUnfreezeWithWaitResult` (`tokens.ts`) | `WalletWriteEvidenceResult` | `token_unfreeze` | never |
| `tokenDestroyFrozenFundsWithWaitResult` (`tokens.ts`) | `WalletWriteEvidenceResult` | `token_destroy_frozen_funds` | never |
| `tokenPauseWithWaitResult` (`tokens.ts`) | `WalletWriteEvidenceResult` | `token_pause` | never |
| `tokenResumeWithWaitResult` (`tokens.ts`) | `WalletWriteEvidenceResult` | `token_resume` | never |
| `tokenClaimWithWaitResult` (`tokens.ts`) | `WalletWriteEvidenceResult` | `token_claim` | never |
| `tokenSetPriceWithWaitResult` (`tokens.ts`) | `WalletWriteEvidenceResult` | `token_set_price` | never |
| `tokenSetPriceTiersWithWaitResult` (`tokens.ts`) | `WalletWriteEvidenceResult` | `token_set_price` | never |
| `tokenPurchaseWithWaitResult` (`tokens.ts`) | `WalletWriteEvidenceResult` | `token_direct_purchase` | never |
| `tokenUpdateConfigWithWaitResult` (`tokens.ts`) | `WalletWriteResult<TokenConfigUpdateOutcome>` | `token_config_update` | never |
| `tokenCoSignConfigUpdateWithWaitResult` (`tokens.ts`) | `WalletWriteResult<TokenConfigUpdateOutcome>` | `token_config_update` | never |
| `createDataContractWithWaitResult` (`contracts.ts`) | `WalletWriteResult<Hex>` | `data_contract_create` | never |
| `updateDataContractWithWaitResult` (`contracts.ts`) | `WalletWriteResult<Hex>` | `data_contract_update` | never |
| `createDocumentWithWaitResult` (`contracts.ts`) | `WalletWriteResult<string>` | `document_create` | never |
| `replaceDocumentWithWaitResult` (`contracts.ts`) | `WalletWriteResult<string>` | `document_replace` | never |
| `deleteDocumentWithWaitResult` (`contracts.ts`) | `WalletWriteResult<Hex>` | `document_delete` | never |
| `eraseDocumentWithWaitResult` (`contracts.ts`) | `WalletWriteResult<DocumentEraseOutcome>` | `document_erase` | never; no steps when it submitted nothing |
| `transferDocumentWithWaitResult` (`contracts.ts`) | `WalletWriteResult<string>` | `document_transfer` | never |
| `setDocumentPriceWithWaitResult` (`contracts.ts`) | `WalletWriteResult<string>` | `document_set_price` | never |
| `purchaseDocumentWithWaitResult` (`contracts.ts`) | `WalletWriteResult<string>` | `document_purchase` | never |
| `claimContractFeesWithWaitResult` (`contracts.ts`) | `WalletWriteResult<ClaimedContractFees>` | `contract_fee_claim` | never |
| `updateIdentityWithWaitResult` (`identities.ts`) | `WalletWriteEvidenceResult` | `identity_update` | never |
| `updateIdentityKeyLimitsAsReviewedWithWaitResult` (`identities.ts`) | `WalletWriteEvidenceResult` | `identity_key_limits_update` | never |
| `registerDpnsNameWithWaitResult` (`names.ts`) | `WalletWriteResult<string>` | up to three, in this order: `dpns_expiring_preorder_delete` (only when it deleted a pending preorder about to expire), `dpns_preorder`, `dpns_domain` | `dpns_preorder`: `earlierResultAdopted` when it revealed a pending preorder an earlier registration left; the others never |
| `giveUpDpnsNameWithWaitResult` (`names.ts`) | `WalletWriteResult<DpnsNameGivenUp>` | `dpns_name_delete` or `dpns_name_tombstone`, by `method` | never |
| `setDpnsNamePriceWithWaitResult` (`names.ts`) | `WalletWriteResult<DpnsMarketplaceName>` | `document_set_price` | never |
| `delistDpnsNameWithWaitResult` (`names.ts`) | `WalletWriteResult<DpnsMarketplaceName>` | `document_transfer` (a delist is a transfer to the owner) | never |
| `transferDpnsNameWithWaitResult` (`names.ts`) | `WalletWriteResult<DpnsMarketplaceName>` | `document_transfer` | never |
| `purchaseDpnsNameWithWaitResult` (`names.ts`) | `WalletWriteResult<DpnsMarketplaceName>` | `document_purchase` | never |
| `createDecisionProposalWithWaitResult` (`voting.ts`) | `WalletWriteResult<CreatedProposalDocument>` | `document_create` | never |
| `editDecisionProposalWithWaitResult` (`voting.ts`) | `WalletWriteResult<string>` | `document_replace` | never |
| `createMultipleChoiceProposalWithWaitResult` (`voting.ts`) | `WalletWriteResult<CreatedProposalDocument>` | `document_create` | never |
| `editMultipleChoiceProposalWithWaitResult` (`voting.ts`) | `WalletWriteResult<string>` | `document_replace` | never |
| `enterMultipleChoiceProposalChoiceWithWaitResult` (`voting.ts`) | `WalletWriteResult<CreatedProposalDocument>` | `document_create` | never |
| `castMasternodeContestedResourceVoteWithWaitResult` (`voting.ts`) | `WalletWriteResult<number>` | `masternode_vote` | never |
| `masternodeWithdrawWithWaitResult` (`sync.ts`) | `WalletWriteResult<Credits>` | `identity_credit_withdrawal` | never |
| `trackedMasternodeWithdrawWithWaitResult` (`sync.ts`) | `WalletWriteResult<Credits>` | `identity_credit_withdrawal` | never |
| `transferFeeSharesWithWaitResult` (`contracts.ts`) | `WalletWriteResult<ContractFeeShareTransferState>` | `fee_share_transfer` | never |
| `offerFeeSharesWithWaitResult` (`contracts.ts`) | `WalletWriteResult<ContractFeeShareOfferState>` | `fee_share_offer` | never |
| `withdrawFeeShareOfferWithWaitResult` (`contracts.ts`) | `WalletWriteResult<ContractFeeShareOfferState>` | `fee_share_offer_withdrawal` | never |
| `purchaseFeeSharesWithWaitResult` (`contracts.ts`) | `WalletWriteResult<ContractFeeSharePurchaseState>` | `fee_share_purchase` | never |
| `moderateContractUserWithWaitResult` (`contracts.ts`) | `WalletWriteResult<ModeratedContractUser>` | `contract_user_moderation` | never |
| `deleteContractDocumentWithWaitResult` (`contracts.ts`) | `WalletWriteResult<ContractDocumentDeletion>` | `contract_user_moderation` | never |
| `restoreContractDocumentWithWaitResult` (`contracts.ts`) | `WalletWriteResult<ContractDocumentRestore>` | `contract_user_moderation` | never |
| `changeContractDocumentFieldsWithWaitResult` (`contracts.ts`) | `WalletWriteResult<ContractDocumentFieldsChange>` | `contract_user_moderation` | never |
| `proposeSettledContractDocumentDeletionWithWaitResult` (`contracts.ts`) | `WalletWriteResult<ContractTeamActionSignature>` | `contract_user_moderation` | never |
| `approveContractTeamActionWithWaitResult` (`contracts.ts`) | `WalletWriteResult<ContractTeamActionSignature>` | `contract_user_moderation` | never |
| `sendShieldedTipWithWaitResult` (`core.ts`) | `WalletWriteEvidenceResult` | `shielded_transfer` | never |
| `shieldedTransferWithWaitResult` (`core.ts`) | `WalletWriteEvidenceResult` | `shielded_transfer` | never |
| `shieldFromIdentityWithWaitResult` (`core.ts`) | `WalletWriteResult<Credits>` | `shield_from_identity` | `provedByLaterRead` or `effectProvedByLaterRead` (see below) |
| `shieldedUnshieldWithWaitResult` (`shielded.ts`) | `WalletWriteEvidenceResult` | `unshield` | never |
| `shieldedWithdrawWithWaitResult` (`shielded.ts`) | `WalletWriteEvidenceResult` | `shielded_withdrawal` | never |
| `shieldedIdentityTopUpFromPoolWithWaitResult` (`shielded.ts`) | `WalletWriteEvidenceResult` | `identity_top_up_from_shielded_pool` | never |
| `shieldedIdentityCreateFromPoolWithWaitResult` (`shielded.ts`) | `WalletWriteResult<IdentityId>` | `identity_create_from_shielded_pool` | `effectProvedByLaterRead` when its wait returned nothing and proved reads found an identity at its id holding every submitted key (see below) |
| `shieldedFundFromAssetLockWithWaitResult` (`shielded.ts`) | `WalletWriteEvidenceResult` | `shield_from_asset_lock` | never |
| `shieldedResumeFundFromAssetLockWithWaitResult` (`shielded.ts`) | `WalletWriteEvidenceResult` | `shield_from_asset_lock` | for a drain's lock: `earlierResultAdopted` or `effectProvedByLaterRead` (see below) |
| `seedShieldedPoolNotesWithWaitResult` (`shielded.ts`) | `WalletWriteEvidenceResult` | `shield_from_asset_lock`, one per batch, in the order they were sent; none when the pool was at its target | never |
| `shieldedFundFromWalletDrainWithWaitResult` (`shielded.ts`) | `WalletDrainWithEvidence` | `shield_from_asset_lock` | `earlierResultAdopted` or `effectProvedByLaterRead` (see below) |
| `shieldedTokenTransferWithWaitResult` (`shielded.ts`) | `WalletWriteEvidenceResult` | `token_shielded_transfer_with_shielded_fee` | never |
| `shieldedTokenUnshieldWithWaitResult` (`shielded.ts`) | `WalletWriteEvidenceResult` | `token_unshield_with_shielded_fee` | never |
| `shieldedTokenPurchaseFromPoolWithWaitResult` (`shielded.ts`) | `WalletWriteEvidenceResult` | `token_purchase_from_shielded_pool` | never |
| `shieldedTokenTransferFromIdentityWithWaitResult` (`shielded.ts`) | `WalletWriteEvidenceResult` | `token_shielded_transfer` | never |
| `shieldedTokenUnshieldFromIdentityWithWaitResult` (`shielded.ts`) | `WalletWriteEvidenceResult` | `token_unshield` | never |
| `shieldedTokenBurnFromPoolFromIdentityWithWaitResult` (`shielded.ts`) | `WalletWriteEvidenceResult` | `token_burn_from_pool` | never |
| `shieldedTokenShieldFromIdentityWithWaitResult` (`shielded.ts`) | `WalletWriteResult<UInt64String>` | `token_shield` | never |
| `shieldedTokenPurchaseToPoolFromIdentityWithWaitResult` (`shielded.ts`) | `WalletWriteEvidenceResult` | `token_direct_purchase_to_pool` | never |
| `shieldedTokenMintToPoolFromIdentityWithWaitResult` (`shielded.ts`) | `WalletWriteEvidenceResult` | `token_mint_to_pool` | never |
| `fundPlatformAddressesFromAssetLockToDestinationsWithWaitResult` (`addresses.ts`) | `WalletWriteResult<PlatformAddressUpdatedBalance[]>` | `address_funding_from_asset_lock` | never |
| `sendContactRequestWithWaitResult` (`core.ts`) | `WalletWriteResult<ContactRequestResult>` | `dashpay_contact_request`, or none (see below) | `earlierResultAdopted` for a request this call found on Platform with a proved read (see below) |
| `sendContactRequestFromQrWithWaitResult` (`dashpay.ts`) | `WalletWriteResult<ContactRequestResult>` | as `sendContactRequestWithWaitResult` | as `sendContactRequestWithWaitResult` |
| `acceptPublicContactRequestWithWaitResult` (`dashpay.ts`) | `WalletWriteResult<AcceptedContactRequest>` | `dashpay_contact_request` (the reply), or none when the wallet tracked a reply already | `earlierResultAdopted` for a reply this call found on Platform |
| `setContactInfoWithWaitResult` (`dashpay.ts`) | `WalletWriteResult<ContactInfoPublishOutcome>` | `dashpay_contact_info_create` or `dashpay_contact_info_replace`; none when it published nothing | never |
| `createProfileWithWaitResult` (`dashpay.ts`) | `WalletWriteResult<DashPayProfile>` | `dashpay_profile_create` | never |
| `updateProfileWithWaitResult` (`dashpay.ts`) | `WalletWriteResult<DashPayProfile>` | `dashpay_profile_replace` | never |
| `claimInvitationWithWaitResult` (`dashpay.ts`) | `WalletWriteResult<IdentityId>` | `identity_create` | `earlierResultAdopted` or `effectProvedByLaterRead` for a claim the wallet adopted (see below) |
| `sendPrivateContactRequestWithWaitResult` (`core.ts`) | `WalletWriteResult<ContactRequestResult>` | `dashpay_private_contact_request` for a request it paid for; `dashpay_contact_request` or none when it paid for nothing (see below) | `earlierResultAdopted` for a public request this call found on Platform with a proved read (see below) |
| `acceptPrivateContactRequestWithWaitResult` (`dashpay.ts`) | `WalletWriteResult<AcceptedContactRequest>` | `dashpay_private_contact_request` for a reply it paid for; `dashpay_contact_request` or none when it paid for nothing | as `sendPrivateContactRequestWithWaitResult` |
| `sendKeyExchangeContactRequestWithWaitResult` (`dashpay.ts`) | `WalletWriteResult<KeyExchangeRequestOutcome>` | `dashpay_key_exchange_contact_request` for `sent`; none for `alreadySent` | never |
| `sendKeyExchangeContactRequestFromCodeWithWaitResult` (`dashpay.ts`) | `WalletWriteResult<KeyExchangeRequestFromCode>` | as `sendKeyExchangeContactRequestWithWaitResult` | never |
| `acceptContactRequestThroughKeyExchangeWithWaitResult` (`dashpay.ts`) | `WalletWriteEvidenceResult` | `dashpay_key_exchange_contact_request` for a reply it paid for; `dashpay_contact_request` or none when it took a request the wallet had sent as the reply | `earlierResultAdopted` for a public request this call found on Platform with a proved read |
| `createPrivateDocumentEntryWithWaitResult` (`contracts.ts`) | `WalletWriteResult<PrivateDocumentEntryCreated>` | `private_document_create` | never |
| `resumeFundPlatformAddressesFromAssetLockToDestinationsWithWaitResult` (`addresses.ts`) | `WalletWriteResult<PlatformAddressUpdatedBalance[]>` | `address_funding_from_asset_lock` | never |

The last column is what the wallet (Rust, beneath both SDKs) gives today; a
later version may give a step another reason, so handle `absent` for any
step. Every write but a DPNS registration and a seed pool run is one step. A
DPNS registration sends up to three transitions, and its evidence lists them
in the order they were sent; how many depends on the call, so find a step by
its name, never by its position:

```typescript
const { value: fullName, evidence } = await registerDpnsNameWithWaitResult(manager, walletId, identityId, 'alice');
if (evidence.kind === 'available') {
  const domain = evidence.steps.find((s) => s.step === 'dpns_domain');
  const preorder = evidence.steps.find((s) => s.step === 'dpns_preorder');
  // preorder?.wait.kind is 'absent' (earlierResultAdopted) when an earlier call sent the preorder
}
```

A seed pool run is the one write whose steps share a name: it sends one
shield per batch, and its evidence has one `shield_from_asset_lock` step per
batch, in the order the batches were sent. Read the whole list; a lookup by
name finds the first batch only. A run that fails rejects and hands out no
evidence, also when earlier batches succeeded.

Some writes can give evidence with no steps, `{ kind: 'available', steps:
[] }`, never `notWritten` or `unreadable`:

- When the erase submits nothing, its value (`DocumentEraseOutcome`,
  `notSubmitted`) says why, and there no steps do mean that nothing was
  sent.
- A seed pool run that found the pool at its target, and a contact info save
  that stored the edit and published nothing (`deferredUntilTwoContacts`,
  `skippedWatchOnly`): there no steps do mean that nothing was sent.
- A DashPay send whose request the wallet tracked as sent already, and an
  accept whose reply it tracked already: the call holds no result of a wait,
  and no more. That never says that nothing was sent, nor that any call
  waited for the request, which the wallet may track from a proved read
  alone, as one another device sent. The writes paid from the shielded pool
  give it so too: a private send or accept the wallet tracked already, a
  send through a key exchange whose value is `alreadySent` (the wallet had
  sent the request), and an accept through a key exchange that took a
  request the wallet had sent as its reply. A private document entry never
  has empty steps: one that resolves always paid and waited.

A DashPay send or accept that found its request (or reply) on Platform with
a proved read of this same call, and took it over, names its step instead:
`dashpay_contact_request`, `absent` with `earlierResultAdopted`. The public
sends and accept give it, and so do the private send and accept and the
accept through a key exchange, for a public request a proved read of this
call returned; the sends through a key exchange never do. Only a request
that is the very one the read found (the same sender, recipient, account
reference and kind) is reported so. The read shows a `contactRequest`
document of the sender, to the recipient, with that account reference, on
Platform at its height; it does not show which transition created it. In
both cases the value is `alreadySent` for a send. The value's
`missingShieldedAddress` is the plain form's, unchanged.

A DashPay write paid from the shielded pool is one state transition, a
private document create that appends what the write sends:
`dashpay_private_contact_request` for a private request or reply,
`dashpay_key_exchange_contact_request` for a request through a key exchange
or its accept (with the key exchange where the request starts one: one step,
not two), and `private_document_create` for a private document entry. A
result is a payment this call made only when its evidence has a step under
the write's own name holding a wait; tell the user that a fee was paid only
then. The wait proves the notes the payment spent; that alone does not prove
that its transition executed, and a verified receipt of its success, when
the node sent one, does (`executionProved`). So such a result means the
payment was submitted and its wait came back. After that wait the wallet
marks the notes spent; they stay reserved until a later shielded sync
settles them only where the confirmed activity row did not reach the host or
the local spent-state update failed. None of these writes gives
`provedByLaterRead` or `effectProvedByLaterRead`.

Two reasons say that this call sent the transition, its wait returned no
verified result, and proved reads made afterwards showed that it landed.
They differ in what the read pins. `provedByLaterRead` is the strong one: a
proved block holds exactly the transition this call sent, with result code
0, so it executed and no other transition can be meant.
`effectProvedByLaterRead` says less: the reads show the state the
transition writes, and cannot tell this call's transition from another that
writes the same state, such as another device with the same seed or an
earlier attempt. A write gives the one its landing was shown by:

- A credit transfer, between identities or to Platform addresses:
  `provedByLaterRead` only, as only a proved block that holds the transfer
  shows it executed.
- A credit withdrawal: `provedByLaterRead` for the block, or
  `effectProvedByLaterRead` where the nonce it signed is used and Platform
  stores a withdrawal document with its amount and script.
- A shield from an identity: `provedByLaterRead` for the block, or
  `effectProvedByLaterRead` where the nonce it signed is used and the pool
  records the nullifiers of its bundle as spent.
- An identity registration paid by an asset lock (the registration, its
  resume and the reclaim of an invitation as a new identity):
  `provedByLaterRead` for the block, or `effectProvedByLaterRead` where an
  identity at the lock's id holds a key this call signed, which another
  registration the same lock paid for would leave as well. A resume or a
  reclaim that signed an open registration again gives
  `effectProvedByLaterRead` for a proved block too: that block can hold an
  attempt an earlier call sent. A registration paid by a new lock never
  adopts an earlier one.
- The identity create from the shielded pool, the wallet drain and the
  resume of a drain's lock, and the invitation claim:
  `effectProvedByLaterRead` only (below).

An invitation claim the wallet adopted (Platform refused this claim because
the voucher is spent, and a proved read found, at the invitation's id, an
identity carrying exactly the keys submitted) gives its `identity_create`
step `absent`: `earlierResultAdopted` where this call's one submission was
refused outright, `effectProvedByLaterRead` where the refusal came after a
submission of this call whose result is not known. Either read shows that
such an identity exists, not which transition created it, so with
`effectProvedByLaterRead` the identity may still be an earlier call's. A
resumed top-up never takes over an earlier result: when its lock was
already used, the wallet refuses the resume before sending anything
(`AssetLockAlreadyConsumed`, Rust's wallet code 24). Its `delivery` is
`maybeSent`, as an earlier attempt may have paid: do not top up again.

An identity create from the shielded pool gives its step `absent` with
`effectProvedByLaterRead` when its wait returned nothing and proved reads then
found an identity at the id the create derives holding every submitted key.
That read does not show which transition created the identity: the id
commits to the spent notes, so another device with the same seed spending the
same notes for the same keys makes the same identity.

A wallet drain, or a resume of a drain's lock, can complete with no wait of
this call, and its `shield_from_asset_lock` step is then `absent`.
`earlierResultAdopted`: before anything was priced, proved or sent, Platform
proved the drain's lock consumed by an earlier attempt; this call sent
nothing. `effectProvedByLaterRead`: this call submitted the shield, a node
refused it as spending a lock that is already consumed, and a proved read
made afterwards showed the lock consumed. That read proves the lock is
consumed; it does not say which submission consumed it, this call's or an
earlier attempt's.

A token pool write carries the wait of its one transition as it came. A
resolved promise means the write was submitted and its wait came back, not
that it executed: the proof in that wait shows the state the transition
affects, which alone does not prove that this transition executed, and a
verified receipt of its success, when the node sent one, does. The step's
`executionProved` says which. The wallet keeps the write pending until a
shielded sync settles it either way. The asset-lock shielded writes' step
holds what the wait established in the same way: the lock, consumed, with
`executionProved` saying whether a receipt showed the shield executed.

What a rejection asks of you differs by write:

- **A spend from the shielded pool** (the transfer, the tip, the unshield,
  the withdrawal, the top-up and the identity create from the pool) that
  rejects with `delivery: 'maybeSent'` (`shieldedSpendUnconfirmed`) may
  still execute: never send it again. Its notes stay reserved until a
  shielded sync settles them.
- **An identity create from the pool whose inputs are consumed** (wallet code
  91) is also `maybeSent` and also never sent again, but it can no longer
  execute: proved reads showed every note it spends already spent and the
  identity absent. Do not show an identity as pending for it.
- **A shield from an identity** spends no notes. One that may have been sent
  stays a pending operation until the wallet knows its outcome: never send it
  again, and read `pendingOperations` instead (see
  [Pending operations](#pending-operations)).
  `shieldedIdentityDebitRecoveryRecords` lists only the shields a version of the
  app from before the pending operations sent.
- **A token pool write paid from the credit pool** (the transfer, the
  unshield and the purchase from the pool) that rejects with `delivery:
  'maybeSent'` (`shieldedSpendUnconfirmed`, wallet code 18) may have
  executed: never send it again. The credit notes of its fee stay reserved
  until a shielded sync settles it, and the transfer's and the unshield's
  token notes too.
- **A token pool write an identity pays for that spends token notes** (the
  transfer, the unshield and the burn from an identity) that rejects with
  `maybeSent` may have executed: never send it again. Its token notes stay
  reserved until a shielded sync settles it.
- **A token pool deposit an identity signs** (the shield of an identity's
  tokens, the purchase into the pool and the mint into the pool) spends no
  notes. One that rejects with `maybeSent` (`shieldedSpendUnconfirmed`,
  wallet code 18) may have executed: do not repeat it blindly. The wallet
  keeps a record of it under the identity contract nonce it was signed with,
  and judges that record when the next deposit of that token from that
  identity is prepared, from what shielded syncs have scanned of the token's
  pool and a fresh proof of the nonce. That next deposit:
  - goes out on the same nonce, so that at most one of the two executes,
    while the earlier deposit is unresolved, its nonce is proved unused and
    no scan is outstanding;
  - is refused before anything is sent, with `shieldedIdentityDebitPending`
    (wallet code 55, `notSent`), while it is unresolved and that cannot be
    shown;
  - is a new payment on a fresh nonce that executes on its own, in addition
    to the first if that one landed, once the earlier deposit is settled (its
    note found in the scanned pool, or its nonce proved used while its note
    never arrived).

  So after a `maybeSent` deposit, a later deposit that goes through does not
  tell whether the first one executed. Only the settled state does, and no
  SDK exposes the record yet: show the first as possibly executed, and do not
  make a second deposit to retry it. Decide whether to pay again neither from
  a balance read nor from a second call going through
  (`pendingOperations` and `shieldedIdentityDebitRecoveryRecords` list the
  credit shields from an identity, not these deposits). On Android a panic in the native call comes
  back as code 18, never as code 55.
- **A funding of the pool from an asset lock, or its resume,** holds a lock.
  One that rejects with `delivery: 'lockHeld'` names it in `heldAssetLock`:
  resume that outpoint (`shieldedResumeFundFromAssetLock`, or its
  `...WithWaitResult` form), never fund again. A rejected resume is resumed
  again only when it is `lockHeld` too. On Android a panic in the native
  call comes back as `transactionBroadcastUnconfirmed` (wallet code 20,
  `maybeSent`, not retryable) with no lock named: reconcile the stored locks
  (`shieldedAssetLocks`) before sending a replacement.
- **A seed pool run** is classified as a whole and never names a lock, even
  when the batch that failed holds one. It rejects with `notSent` only when
  it failed before anything was sent; any other failure is `maybeSent` with
  no `heldAssetLock`, and the batches before the failing one, or that one,
  may have executed. Before another run, list the stored locks
  (`shieldedAssetLocks`) and finish a batch's lock that is still held with
  `shieldedResumeFundFromAssetLock` rather than funding it again. A new run
  reads the pool's note count first and seeds only what is still missing.
- **A wallet drain** does not reject for a failure the SDK reports: it
  resolves with an outcome, and one that is not completed goes on only as
  the drain rules say for its operation id, never as a new drain. It rejects
  only in the bridge, before the native drain is entered: for an argument
  the module cannot read, a manager id that names no open manager (closed or
  removed), or on Android a module torn down before the call started. That
  call started nothing, but an earlier attempt with the same operation id
  may have run: keep the id, read its status (`shieldedWalletDrainStatus`)
  and do what the drain rules say before starting another drain.
- **A DashPay contact request send** (`sendContactRequest`,
  `sendContactRequestFromQr`) **or public accept** that rejects with
  `maybeSent` may have published the request or the reply: do not write it
  again before contact requests are synced (`syncContactRequests`) or the
  contact is read. While a public request is broadcast with no proof of its
  outcome, the wallet refuses every request or acceptance to that recipient
  (wallet code 76, `publicContactRequestUnconfirmed`); the DashPay sync
  settles it.
- **A contact info save** that rejects with `maybeSent` may have published
  the document. The wallet stores the edit locally before it sends and keeps
  it when the send fails, so the contact shows the edit whether or not
  Platform has the document, and a sync that could not read the document
  leaves it so. Run a DashPay sync and read the contact before deciding to
  save again, and do not take matching details alone as proof that the
  document was published.
- **A profile write** that rejects with `maybeSent` may have written the
  profile: sync profiles (`syncProfiles`) before writing it again.
- **An invitation claim** that rejects with `maybeSent` may have claimed the
  invitation: read its claim status before claiming again, as the identity
  it names is there once a claim went through. Both SDKs have that read
  (Swift `invitationClaimStatus(uri:)`, Kotlin
  `Dashpay.invitationClaimStatusForThisWallet(uri)`), which this package
  does not bridge yet.
- On Android a panic in one of these DashPay writes rejects with `maybeSent`
  (`transactionBroadcastUnconfirmed`, wallet code 20, for all but the
  profile write); the iOS library aborts on a panic.
- **A DashPay write paid from the shielded pool** (the private request and
  its accept, the requests through a key exchange and their accept, a
  private document entry) that rejects with `maybeSent`
  (`shieldedSpendUnconfirmed`, wallet code 18) may be on chain: do not start
  another write for it, as not seeing it after a shielded sync does not
  prove that it failed. The wallet saved the transition before broadcasting
  it and may broadcast the same saved bytes again during a later shielded
  sync while the spend is still eligible, so the write can still land later;
  that is not a second payment. Where no panic caused it, the wallet keeps
  the payment's notes reserved until a shielded sync settles it. On Android
  a panic in one of these writes rejects with `shieldedSpendUnconfirmed` and
  `maybeSent` too; the iOS library aborts on a panic.
- **A Platform address funding from an asset lock** that rejects with
  `delivery: 'lockHeld'` names the lock in `heldAssetLock`: resume that
  outpoint (`resumeFundPlatformAddressesFromAssetLockToDestinations`, or its
  `...WithWaitResult` form) rather than funding again. A rejected resume is
  resumed again only when it is `lockHeld` too: the wallet refuses a lock it
  does not track (wallet code 23) and a lock that cannot be used again
  (wallet code 24, `maybeSent`, which does not say whether the funding went
  through).

A shielded write proves its spend before sending it, which takes tens of
seconds; the `...WithWaitResult` forms wait for exactly what the plain forms
wait for, no more.

How to read a wallet write's result:

- **A resolved promise means the write succeeded**, whether or not its
  evidence could be read. Broken or missing evidence never rejects it:
  `evidence.kind` is then `notWritten` (the call wrote none, a bug on the
  Rust side) or `unreadable` (this version of the SDK cannot read what was
  written, or the native module could not convert what it read; `reason` is
  for people and differs between the platforms). The value stands either
  way.
- **An `available` evidence with no steps** is evidence, not missing
  evidence: the call holds no result of a wait. It never says that nothing
  was sent, except from an erase whose value is `notSubmitted`, from a seed
  pool run, which sends nothing when the pool is at its target, and from a
  contact info save whose value says it published nothing.
- Each step is named as Rust writes it (`step`, for example
  `identity_top_up`), in the order the transitions were sent. A step's
  `wait` is `waited`, with its `WaitEvidence`, or `absent`, with why this
  call holds no result of a wait for it: `earlierResultAdopted` (a resumed
  registration found, with a proved read, the identity an earlier attempt
  with the same lock had registered, and took it in, a DPNS registration
  revealed a preorder an earlier call had sent, a drain found its lock
  consumed by an earlier attempt, a DashPay send or accept found its
  request on Platform, or a claim's one submission was refused because an
  earlier claim had created the identity: either way this call sent nothing
  for that step, or nothing that executed, and waited for nothing),
  `provedByLaterRead` (this call's wait returned no verified result, and a
  proved block then found holds exactly the transition it sent: a transfer,
  a withdrawal, a shield from an identity or a registration paid by an
  asset lock) or `effectProvedByLaterRead` (this call's wait returned no
  verified result, and proved reads then showed the state its transition
  writes, not which transition wrote it: a withdrawal, a shield from an
  identity or a registration whose effect was read (or, for a registration
  signed again, whose block was found), an identity create from
  the shielded pool, a drain refused as spending a consumed lock, or a claim
  whose identity a read found after a submission of this call whose result
  is not known). A step name or a reason this version
  does not know passes on as written: the name as it is, the reason as a
  `BatchOtherValue`.
- A `WaitEvidence` with no receipt or no balance has the field set to
  `null` on both platforms, never left out.
- **A rejected promise does not by itself mean that nothing was sent.** It
  is the plain form's error: read `delivery` (`maybeSent`: show the write as
  pending and never make it again), `heldAssetLock` (resume the funding from
  that lock, which `trackedAssetLocks` lists, instead of paying again) and
  `retryable` first (see [Errors](#errors)). The wallet keeps a credit
  transfer, a withdrawal or a credit shield whose outcome is not known as a
  pending operation: read `pendingOperations` (see
  [Pending operations](#pending-operations)). On Android a panic in the native code of one of these writes,
  plain form and twin alike, rejects too, with `delivery: 'maybeSent'`; the
  iOS library is built to abort on a panic, which ends the app.
- On Android a write whose native call is running when React Native tears
  the module down (a JavaScript reload) still resolves its promise with its
  result, as long as React Native can still deliver it: the Kotlin SDK
  hands a completed write back to a cancelled caller, and the module does
  not suspend before settling. It is never turned into a rejection. The
  plain forms of the DPNS registration, the four name marketplace writes,
  the masternode vote, the shielded spends and shields, the token pool
  writes, the asset-lock funding of the pool, its resume, the seed pool run,
  the wallet drain, the Platform address fundings to typed destinations, the
  DashPay contact request sends, the public accept, contact info, the profile
  writes, the invitation claim and the DashPay writes paid from the shielded
  pool do the same.

The shape of missing or unreadable evidence (`notWritten`, `unreadable`) is
the rule for every wallet write: the value always comes back, with the
evidence or the reason there is none (decision D-100 = A).

These wallet writes have no `...WithWaitResult` form in this package. The
package calls them, and one of the two SDKs has no form for the call:

- The accept that replies in kind (`acceptContactRequest`, `core.ts`): the
  Swift SDK has the form (`acceptContactRequestReplyingInKindWithWaitResult`);
  the Kotlin SDK has none, which waits on decision D-86. The accepts that
  reply one way have it: `acceptPublicContactRequestWithWaitResult`,
  `acceptPrivateContactRequestWithWaitResult` and
  `acceptContactRequestThroughKeyExchangeWithWaitResult`.
- `deleteDocumentByValues`: the Swift SDK has the form and the Kotlin SDK
  does not yet.
- The shield from Platform addresses (`shieldFromPlatformAddress`): the
  package calls it without a fee limit, and the Kotlin SDK's form for that
  call waits on decision D-86.
- The Platform address transfers and withdrawals, and the fundings to fixed
  recipients (`fundPlatformAddressesFromAssetLock`,
  `resumeFundPlatformAddressesFromAssetLock`): the Swift SDK has the forms;
  the Kotlin SDK has no form of them yet (its `withdrawWithP2pqkh` overloads
  the package calls wait on D-86).

These have the form in an SDK, and this package has no call for them on
either platform:

- A key exchange sent alone (the Swift SDK's `sendKeyExchangeWithWaitResult`).
  The Kotlin SDK has no call that sends one alone, and a request through a
  key exchange writes its key exchange in the same transition.
- The shields to a recipient (the Swift SDK's
  `shieldedShieldToRecipientWithWaitResult`,
  `shieldedShieldToRecipientWithP2pqkhWithWaitResult` and
  `shieldedShieldFromIdentityToRecipientWithWaitResult`) and the shield from
  P2PKH addresses alone (`shieldedShieldWithWaitResult`).
- The Platform address fundings for an external recipient and their refund
  (the Swift SDK's `fundFromAssetLockExternalWithWaitResult`,
  `resumeFundFromAssetLockExternalWithWaitResult`,
  `refundUnpayableExternalFundingWithWaitResult` and
  `resumeFundFromAssetLockToRecordedRecipientsWithWaitResult`; the Kotlin SDK
  has the last two).
- The top-up of an identity the wallet does not hold (the Swift SDK's
  `topUpExternalIdentityWithFundingWithWaitResult`).
- The app transition submit (the Swift SDK's
  `submitAppTransitionWithWaitResult`).
- The CoinJoin drain into the pool (the Swift SDK's
  `shieldedFundFromCoinJoinDrainWithWaitResult`); the Kotlin SDK's form
  waits on D-86.

The SDKs' typed writes outside the wallet (in the Swift SDK the document
and credit transitions and the emergency switch vote on `SDK`, and the
writes of `Addresses`) are not wallet writes; of those this package bridges
the three votes above.

## The hold after a shielded transfer

A `shieldedTransfer` that rejected with `maybeSent` (code 18) holds its wallet
until it is settled. The wallet keeps this hold itself, from the record it
saved before sending, so an app shows it and keeps no record of its own.

- **Read it** with `shieldedTransferHold(managerId, walletId)`: `transfers`,
  each open transfer with its `account`, `activityId` (its `entryId` in
  `shieldedActivity`), `recipient`, `amount`, `fee`, `startedAtMs` and
  `rebroadcasts`, and `unreadable`, which is `true` when a saved shielded spend
  does not read back. `recipient`, `amount`, `fee` and `startedAtMs` are `null`
  on both platforms where the wallet cannot read them. `rebroadcasts` is `0`
  until a shielded sync claimed the first re-broadcast, and it is not a number
  of sendings: a sync after a long absence sends once and moves it past every
  sending it missed. Read the hold when a screen opens, after every shielded
  sync (the `shieldedSyncCompleted` event) and after every send.
- **What is refused** while `transfers` is not empty or `unreadable` is `true`:
  another shielded transfer, whoever it pays, and a payment into the pool for
  the recipient of a listed transfer (for anyone, when that recipient is `null`
  or `unreadable` is `true`). Both reject with wallet code 133
  (`SHIELDED_TRANSFER_UNRESOLVED_ERROR_CODE`), `notSent` and not `retryable`:
  show it as not sent, never as a payment that may have gone through. A payment
  into the pool for an address of the wallet itself goes through.
- **What ends it:** a shielded sync that sees the transfer executed or proves
  that it never can, with nothing to call. The user can also release it:
  `releaseShieldedTransferHold` for a listed transfer, and
  `releaseUnreadableShieldedTransferHold` for what does not read back, which no
  sync can settle. That one covers the records that hold the wallet at that
  moment. Ask the user first, after a sync: a release cancels nothing, so a
  payment made after it can pay twice. `acknowledgePossibleExecution` is
  required, has no default, and Rust refuses `false`. Both are refused while a
  shielded transfer or a tip from the wallet is being sent.
- **What does not end it:** a balance, a restart, or `deleteWallet`. A wallet
  added again from its phrase is still held, so read the hold before a wallet
  is deleted and tell the user.

## Pending operations

Some writes can end with an outcome the wallet did not see: the network went
away, or the app was killed after the write was signed. The wallet records each
of these before it sends it, and keeps the record as a **pending operation**: a
transfer or a withdrawal of an identity's credits, a top-up of an identity from
Platform addresses, a transfer, a withdrawal or a shield from Platform
addresses, a shield from an identity, and the registration of an identity paid
by an asset lock. It looks for the outcome by itself, sends the same signed
bytes again for a while, and goes on after a restart once `openManager` and
`loadWallets` ran. So an app shows the record and sends nothing again.

- **Read them** with `pendingOperations(managerId, walletId)`, oldest first: the
  open ones (`isOpen`), and the closed ones of about the last 30 days. Read it
  after a write rejected with `maybeSent`, after `loadWallets`, and on every
  `pendingOperationResolved` event. That event says that the wallet closed an
  operation, not that its outcome is known: read `operation.status`, as after
  `abandoned` and `unattributed` the payment may have executed. It is a signal
  and not a history:
  an operation closed while no manager was open sends none, one the user gave up
  on may send none, and Android can skip one of two that close at once.
- **What each says:** `kind` names the write and the identity it is about,
  `status` where it stands (`dispatched`: sent, or possibly sent, outcome not
  known; `landed`: it executed; `failedPaid`: it failed in a block and paid its
  fee; `cannotLand`: it did not execute and never will; `unattributed`: its
  inputs are used and the wallet cannot tell by what; `abandoned`: the user gave
  up on it). `isStalled` says that the wallet stopped sending it again and still
  looks for its outcome. `id` is the operation id in the message of codes 101
  and 102.
- **While one is open** the same write, and any write that spends what it holds,
  rejects with wallet code 101 and `notSent`. Code 102, `notSent` too, says that
  the earlier write turned out to have executed. A third refusal has no code
  of its own: it comes with the general code 99, `notSent` and `retryable`
  `false`, and its `message` says that the earlier write **may** have executed
  and that the wallet cannot tell. As other errors have code 99 too, read
  `pendingOperations`: the earlier one is then `unattributed`. In all three
  `notSent` is about the new write, not the earlier one. Code 102 and this third
  refusal are given once: the same call made again is a new payment and goes
  ahead, so never repeat it without the user, who checks the balance first. Code 103 says that the store of these records failed; a new write
  refused with it was not sent, and it says nothing of an earlier one.
- **Where they are kept:** `pendingOperationStoreStatus(managerId)` is
  `database` on both platforms, so a restart finds them again.
- **Giving one up** is the user's choice, for an operation whose `canAbandon` is
  `true`: `abandonPendingOperation(managerId, walletId, { operationId,
  acknowledgePossibleExecution })`. **It is not a cancel.** The write may already
  have executed, and it may still execute later. The wallet only stops following
  it and frees what it held, so the same write sent again can execute too, and
  the user pays twice. Say so first and have the user check the balance.
  `acknowledgePossibleExecution` is required, has no default, and Rust refuses
  `false` (code 104). Code 104 also refuses an operation that is closed or being
  signed, and one whose end the wallet cannot write now: a busy wallet, or a
  shield whose shielded account is not bound (`bindShielded`, then again). A
  refusal leaves the operation as it was, and its `delivery` (`notSent`) is about
  this call, not about the operation.
- **What is not listed here:** spends from the shielded pool (`shieldedActivity`,
  and [the hold after a shielded transfer](#the-hold-after-a-shielded-transfer)),
  batches (`listPendingBatches`), and the shields from an identity that a
  version of the app from before this list sent
  (`shieldedIdentityDebitRecoveryRecords`).

**A `kind` can be `unknown`.** It is never left out of the list: where the wallet
can read the record, it keeps its other fields, can be given up like any other,
and `tag` holds the number the wallet keeps the kind under. Show such a row with plain words ("A payment whose
outcome is not known"). Both platforms name the same kinds:

| Operation | `kind` | Its identities |
|---|---|---|
| Top-up of an identity from Platform addresses | `identityTopUpFromAddresses` | `identityId` |
| Withdrawal of an identity's credits | `identityCreditWithdrawal` | `identityId` |
| Transfer of credits to an identity | `identityCreditTransfer` | `identityId`, `recipientId` |
| Transfer of credits to Platform addresses | `identityCreditTransferToAddresses` | `identityId` |
| Transfer between Platform addresses | `platformAddressTransfer` | none |
| Withdrawal from Platform addresses | `platformAddressWithdrawal` | none |
| Shield from Platform addresses | `shieldFromAddresses` | none |
| Shield from an identity | `shieldFromIdentity` | `identityId` |
| Registration paid by an asset lock ([#7912](https://github.com/dashpay/platform/issues/7912)) | `unknown`, `tag` 3 | not known |
| A record the wallet cannot read at all | `unknown`, `tag` 0 | not known |

A `status` the Kotlin SDK has no case for is `unknown` with its number `raw`; iOS
has no such status, and both platforms report one the wallet itself cannot read as `unreadable`.

**A record the wallet cannot read at all**, for example one a newer version of
the app wrote, is listed as open with the status `unreadable`, `tag` 0,
`createdAtUnixSeconds` `"0"`, `lastAttemptAtUnixSeconds` `null` and
`rebroadcasts` 0. Those are placeholders: show no time for it, and do not read
them as "never sent". The wallet does not look for its outcome. Given up, it is
removed, so it does not stay in the list as `abandoned`.

## Unfinished asset locks

A registration or a top-up paid from Core builds an asset lock first. When the
app ends before Platform used it, the lock stays unfinished, and the payment it
was built for may still go through. While a registration lock is unfinished,
Rust refuses every new registration from Core. While a lock that pays an
identity is unfinished, it refuses a new top-up of that identity from Core. Both
reject with wallet code 132 (`UNFINISHED_ASSET_LOCKS_ERROR_CODE`) before
anything is built or sent, and a restart does not lift it.

- **Recognise it** by `code`, not by `delivery`: that is `lockHeld` for a top-up
  whose earlier lock can be resumed, and `notSent` otherwise.
  `unfinishedAssetLocks` of the error names every lock in the way. Go by the
  error and never by the list below: a listed lock the user agreed to pay beside
  refuses nothing, nor does a top-up recovered from the chain (`fundingType` 1,
  `status` 5) below protocol version 16, where the network cannot say whether it
  was used.
- **Read the locks** with `unfinishedAssetLocks(managerId, walletId)`: each with
  its amount, its status and `action`, which says what takes it further
  (`resumeIdentityWithAssetLock`, `resumeTopUpToRecordedRecipient`, or a step
  before one of them). Nothing takes a `registrationSlotTaken` one further, and
  it must not be resumed. `refreshUnfinishedAssetLocks` asks Platform first and
  drops the ones it has used, except a used registration lock whose identity the
  wallet does not hold: that one stays listed, and its resume takes the identity
  in and sends nothing. So a lock that is left can still be a used one.
- **Let the user decide.** They resume a lock, or agree to pay beside it after a
  warning that both payments may go through. Pass each lock of the error to
  `acknowledgeUnfinishedAssetLock`, then make the call again. A refused
  registration has given its slot back, so call `provisionNewIdentity` first.
- **When the acknowledgement is refused,** `code` 23 means that there is nothing
  to agree to: go on with the next lock. `code` 24 means that the lock was used
  meanwhile, so its payment may have gone through: stop, tell the user, and pay
  only when they confirm again. Which lock may be acknowledged is Rust's to say.
- An agreement holds for that lock until the wallet is loaded again. Nothing is
  stored, and the lock can still be resumed.

## Errors

Every function rejects with a `DashSdkError` for an error the SDK reported:

| Field | Meaning |
|---|---|
| `domain` | `wallet` (Rust `PlatformWalletFFIResultCode`), `sdk` (Rust `DashSDKErrorCode`), `keystore` (the platform's secret store) or `bridge` (the native module itself, for example an unknown manager id or a value that is not hex) |
| `code` | The Rust code, as Rust numbers it, for `wallet` and `sdk`; `null` otherwise. For an error an SDK raised itself before calling Rust, `null` on Android and the code of the error's kind on iOS |
| `consensusCode` | The consensus error code when Platform refused a state transition (rs-dpp numbering); `null` otherwise |
| `consensusKind` | Its family: `basic`, `signature`, `fee`, `state` or `unknown`; `null` when `consensusCode` is |
| `documentActionNotPermitted` | For code 40156 with a typed refusal, `documentId` and `actorId` in lowercase hex, `documentTypeName`, `action` and `reason` (`FieldsNotGranted` or `NotPermitted`). Otherwise `null`, including when either ID cannot be decoded as 32 bytes. |
| `delivery` | `notSent`, `maybeSent` or `lockHeld`, forwarded from the SDK error. A wallet error Rust classified carries one, so it can be set on a call that does not pay; it means something only for a call that pays. `null` when the error carries none (see below) |
| `heldAssetLock` | When `delivery` is `lockHeld`: the asset lock the failed payment holds, as the SDK error names it (`txid` in display order, `vout`, and `outPointHex`, the key of its stored row). Resume the funding from it instead of paying again. `null` otherwise |
| `unfinishedAssetLocks` | For `wallet` code 132: every earlier asset lock the new payment was refused beside, each in the form of `heldAssetLock`. `null` for every other error (see [Unfinished asset locks](#unfinished-asset-locks)) |
| `retryable` | Whether the SDK says the same call may be made again; always `false` for `keystore` and `bridge` |
| `platformRefusal` | Whether to show the rejection as Platform's refusal, as Rust's wallet marked it: `true` only for a `maybeSent` rejection Platform's consensus rules refused (`consensusCode` names the rule). It stays `maybeSent`, with its hold: show "Platform refused this" with the code and ask the user to check before trying again. `false` for every other error |
| `message` | For people, not for branching |
| `batchIntent` | For a failed batch call (`executeBatch`, `resolvePendingBatch` of `tokens.ts`): the signed batch the SDK error names (iOS `BatchError.intent`, Android `BatchException.error.intent`); `null` for every other error and for a batch error that names none |
| `batchMayStillExecute` | For a failed batch call: whether the batch may still execute, as the SDK error says (iOS `BatchError.mayStillExecute`, Android `BatchException.mayStillExecute`); `null` for every other error |

A `maybeSent` payment may still execute: show it as pending and never send it
again. The writes [Pending operations](#pending-operations) names are followed
by the wallet: read `pendingOperations` for what became of one. One with `platformRefusal` `true` keeps that hold: nothing proves the
signed transition never reached the network, so show it as Platform's refusal
and ask the user to check before trying again. The codes are the SDKs' own;
this package does not map them.

`delivery` is passed on as the SDK error carries it; the module does not clear
it for calls that do not pay. Rust classifies the wallet errors it raises,
so a call that moves no money can reject with `notSent` or `maybeSent`.
Branch on `delivery` only after a call that pays, and ignore it otherwise. It
is `null` when the error carries no class:

- every `keystore` and `bridge` error, but for the calls that pay for a
  contact request through a key exchange (see below);
- a `wallet` error that nothing classified;
- `sdk` errors, on both platforms: on iOS every one (the Swift SDK's
  `SDKError` has no class), on Android those the native layer reported no
  class for, which is the usual case for an rs-sdk-ffi error.

Wallet code 85 (`shieldedTipPending`) is a refusal with `notSent`: this call
sent nothing. Rust gives it while another tip from this wallet is being sent,
whoever that one pays, or while an earlier shielded payment to the recipient
may still execute. It does not say which, and in both cases the earlier
payment may be this same tip, sent twice.

The refusal says nothing about how an earlier attempt ended, and neither does
its going away: a sync ends it both when the earlier payment executed and when
it could not. So the rule is about the host's own earlier attempts to pay this
recipient:

- An attempt whose call is still running ends with that call's own result.
- An attempt that rejected with `maybeSent` ends in `shieldedActivity`: its
  entry moves from pending (status 0) to confirmed (1) or failed (2).
- Send the tip again only when every earlier attempt is known to have failed.
  One whose outcome cannot be found is unknown, and the tip is not sent again.
- With no earlier attempt of its own, the host has nothing to reconcile: the
  refusal came from a different tip being sent, and this one can be tried when
  that one has ended.

Four more wallet codes refuse a tip with `notSent` and are not retried as they
are:

- 86 (`shieldedTipRecipientMismatch`): the `contactIdentityId` was given and
  the name now belongs to another identity.
- 95 (`shieldedTipNameNotFound`): the name does not exist.
- 96 (`shieldedTipNoShieldedAddress`): no valid shielded address is published
  for the name: its identity has no DashPay profile, or the profile has none.
- 97 (`shieldedTipRecipientChanged`): the name now resolves to another identity
  or address than `expectedRecipient`. Review and confirm again.

`reviewShieldedTip` rejects with the first three, `sendShieldedTip` with all
four.

Wallet codes 120 to 128 say why a key exchange, or a contact request through
one, was not written, each with `notSent`. `sendKeyExchangeContactRequest`,
`sendKeyExchangeContactRequestFromCode` and
`acceptContactRequestThroughKeyExchange` give them, and
`KEY_EXCHANGE_ERROR_CODES` names them:

| Code | Name | What to do |
|---|---|---|
| 120 | `noShieldedFunds` | Shield funds into the account |
| 121 | `shieldedBalanceNotKnown` | Run the shielded sync, then call again |
| 122 | `signingKeyMissing` | Add the keys: `prepareKeyExchangeKeys`, then `updateIdentity` |
| 123 | `recipientUnavailable` | Nothing: the recipient holds no key for key exchanges, or does not exist |
| 124 | `pending` | Show the pair as pending; the shielded sync settles it |
| 125 | `alreadyEstablished` | Use the exchange the wallet keeps |
| 126 | `readNotSettled` | Call again when `retryable` is `true` |
| 127 | `signingTurnedOff` | Nothing: the network turned ECDSA P-384 off |
| 128 | `requestsUsedUp` | Nothing: the identity can send this contact no further request. The contact stays as it is |

Every payment from the shielded pool, these calls included, can also give code
130 (`SHIELDED_BALANCE_HELD_ERROR_CODE`) with `notSent`: the free notes of the
account do not cover it, and others are held by an earlier payment that is not
settled yet. The held amount is not gone. `shieldedBalance` gives it as
`ordinaryReservedCredits`, and per account as `reservedCredits`. A shielded sync
settles the earlier payment. Never offer to pay that one again.

Code 133 (`SHIELDED_TRANSFER_UNRESOLVED_ERROR_CODE`), `notSent` too, refuses a
shielded transfer or a payment into the pool because an earlier shielded
transfer from the wallet is not settled: see
[The hold after a shielded transfer](#the-hold-after-a-shielded-transfer).

`sendPrivateContactRequest` gives code 131 with `notSent` when a public request
to the recipient was awaiting its outcome (code 76) and the wallet now finds it
on Platform. The wallet records that request and signs and pays for nothing: the
two identities are linked on chain already, which a private request cannot undo.
Say so, and send one with `intent: 'again'` only when the user asks for a private
request as well.

The three calls also give code 71, which `delivery` tells apart. With `notSent`
another private request to the contact is being sent, or may already be paid
for: run `syncKeyExchangeContactRequests` before trying again. With `maybeSent`
it is this request, paid for and not read back yet: the same sync reads it. After
a `maybeSent` (71, or 18 when the payment itself is unconfirmed) never offer a
new send. A `first` request, or an accept, may be asked for once more when the
user says so: Rust finds one that arrived, refuses while its payment may still
land, and pays only once it cannot. A `rotation` must never be repeated so.
`sendKeyExchangeContactRequestFromCode` gives code 86 with `notSent` where the
username of the code belongs to another identity than `recipientId` by now:
resolve it again and ask the user about the new owner.
Every rejection of these three calls by the module carries a `delivery`, `bridge`
errors included. What fails before the call that pays (an argument, an unknown
manager, a request the wallet does not hold) is `notSent`; an error without a
class of its own from then on is `maybeSent`. On Android the Kotlin SDK says when
it starts to pay. The Swift SDK does not, so on iOS what it refuses itself, such
as a call while its manager shuts down, is `maybeSent` too. An error with no
`delivery`, such as one React Native raises for an argument of the wrong type,
is still to be read as `maybeSent`: only `notSent` says that nothing went out.
`syncKeyExchangeContactRequests` rejects with code 70 on a network below
protocol version 16.

`reviewShieldedTip`'s `unresolved` is not part of the rule for code 85. `true`
means a saved payment to the recipient may still execute. `false` does not mean
an earlier payment failed, and it does not cover a tip that is still being sent.

A batch (`executeBatch`) whose `batchMayStillExecute` is `true` must never
be signed again, its items neither together nor one by one, until
`resolvePendingBatch` proves what became of it. It is `false` after a refusal
in a block, which is proved and paid for, although `delivery` stays `maybeSent`
there: other items may be signed at once. A `null` `batchIntent` does
not show that nothing was signed (the SDK may not have been able to read the
outcome), and after a batch call started, a rejection that is not a batch
error (`batchMayStillExecute` `null`) does not show that nothing was sent
either: read `listPendingBatches` before signing anything again. On iOS a
batch error other than a failed resolution has no Rust `code` and no
`delivery`, as the Swift SDK's `BatchError` keeps neither; on Android the
other fields are those of the SDK error the batch error wraps.

A batch that went through resolves with a `BatchOutcome`: `available` with its
`result`, or the reason there is none to read, `notWritten` or `unreadable`, as
for the evidence of a write. Those two are a fault in our own code, not a
refusal: the batch was sent and nothing refused it, but they do not say whether
it executed. Never sign its items again, and read `listPendingBatches` for
whether the wallet still holds it.

On PV16, `executeBatch` can sign and send 2 to 10 items. A paid refusal
rolls back item writes but charges fees and consumes only the first item's
nonce. After an uncertain submission, check `listPendingBatches` for the
original wallet and signer, including after a restart. The example screen's
local guard cannot establish that an earlier attempt has settled.

PV1–15 allow one item, below the SDK's two-item minimum. Rust checks the count
against the SDK's current protocol version. An over-limit batch within the
parser's 64-item limit and with a store available fails before signing
with `consensusCode` 10412 (`MaxDocumentsTransitionsExceededError`),
`batchMayStillExecute` set to `false` and `batchIntent` set to `null`.

The three batch calls need the wallet's durable
pending-batch store, which every wallet of a manager has once
`configureShielded` has run on that manager: call it once per manager, in
every process. No `bindShielded` and no seed is needed. Without the store
they reject with wallet code 110
(`PendingBatchStoreUnavailable`; on iOS `executeBatch` reports it with a
`null` code). The doc comment of `executeBatch` lists the pre-signing checks.

The native contract: every promise rejects with code `DASH_SDK_ERROR`
(`NATIVE_ERROR_CODE`) and the fields above in `userInfo`. Any other rejection
is passed on unchanged.

Where the two SDKs differ, the difference is passed on, not hidden:

- For an identity the wallet does not hold, `getOwnProfile`, `contactLists`,
  `privateContact` and `keyExchangeRequestPending` reject on iOS and resolve
  `null`, `false` or empty lists on Android. `acceptContactRequest`,
  `acceptPublicContactRequest` and
  `acceptContactRequestThroughKeyExchange` reject on both, with the SDK's
  `wallet` error on iOS and a `bridge` error on Android.
- An argument an SDK refuses before it calls Rust is a `wallet` error on iOS
  and a `bridge` error on Android, and the two SDKs do not refuse the same
  values: a sync interval of `"0"`, an amount of `"0"`, and a page count or
  account number of 2^31 or more are refused by the Kotlin SDK and passed to
  Rust by the Swift SDK.

On a locked device the error does not always name the lock (seen live on
Android; on iOS the code paths are the same, but they have not been run yet):

- `createWallet` rejects with a `keystore` error on both platforms: the
  mnemonic cannot be stored while the device is locked.
- A call whose mnemonic Rust reads through the SDK's resolver, such as
  `bindShielded` or `discoverIdentities`, rejects with a generic `wallet`
  error, code 6, with `retryable` `false` and nothing in its fields that says
  the device was locked
  ([#7198](https://github.com/dashpay/platform/issues/7198)). The same call
  succeeds once the device is unlocked.

The module itself rejects, as `bridge` errors: an unknown manager id, a second
`openManager` for a network that already has an open manager, an argument or
field that is missing, `null` or of the wrong type, a number that is not a
whole number in range, a value that is not hex of the length its type has or
not a decimal number, and the accept calls when the wallet holds no
incoming request from that sender.

On iOS:

- The module also rejects with `bridge` for a wallet id its manager has not
  loaded (`loadWallets` or `createWallet`), in a call made on the wallet, and
  for a number that is not an unsigned 32-bit integer. It reads and checks
  every argument, and every field of an object argument, before any lookup or
  SDK call, so a bad value always gives the same error, and its message names
  the argument and field, never the value. Wallet and identity ids are 32
  bytes, a shielded address 43.
- `code` is the code of the Swift error's case, which is not always the
  number Rust sent: an error the Swift SDK raised itself, or a case it chose
  after a Rust failure, carries the code of its case; a wallet `unknown`
  carries 99 also for a Rust code newer than the Swift SDK; and an `sdk` error
  carrying Platform's verdict, or a Rust code the Swift SDK has no case for,
  carries `null`.
- `consensusKind` is never `unknown`: the Swift SDK drops a consensus verdict
  of a family it does not name, code and all, so both fields are `null`.
- If `createWallet` cannot store the mnemonic and the wallet cannot be
  removed again either (the Swift SDK refuses the removal while another of
  the manager's calls is running, or while any manager is creating a
  wallet), the rejection is the storage error and its
  `message` says the wallet may remain.

## Left out of this version

- **Funding the shielded pool from a host's own Core wallet.** The shielded
  area's funding calls (`shieldedFundFromAssetLock`, the wallet drains and
  `seedShieldedPoolNotes` in `src/shielded.ts`) spend from the Core wallet
  the SDK holds for the wallet id, not from Core funds the host keeps
  elsewhere.
- **Regtest and explicit DAPI addresses.** A manager opens on mainnet, on
  testnet or on a named devnet (see [Devnets](#devnets)).
- **Storing a masternode's owner and payout keys on Android.** The Kotlin
  SDK has no slot for them, so `storeMasternodeKey('owner' | 'payout')`
  rejects on Android and stores them on iOS only. This is decided, not
  pending (decision D-48): Android keeps only the voting key, the iOS slots
  and the `owner` and `payout` key kinds of this package stay, and
  SwiftExampleApp no longer imports those two keys
  ([#7680](https://github.com/dashpay/platform/pull/7680)). Stored-key votes
  need only the voting key, which `loadAndStoreMasternodeIdentity` stores on
  both platforms, and a withdrawal with an owner or payout key takes the key
  for that one call, on both platforms, without storing it
  (`trackedMasternodeWithdraw`, see
  [Tracked masternodes](#tracked-masternodes)).
- **The contact step of an invitation.** No call sends the request to the inviter. A
  host resolves the name the invitation gives (`resolveName`), asks
  `contactRequestRoute`, and sends to the identity.
- **Paying a contact made through a key exchange on Core.** Such a request gives
  no Core address, so `reserveContactPaymentAddress` and `sendDashPayPayment`
  are refused before anything is sent. Pay
  `privateContact(...).shieldedAddress` with `shieldedTransfer`.

## Packaging

The package version is the platform version: `scripts/release/bump_version.js`
moves it with the workspaces, and the Android library depends on
`org.dashj:dash-sdk-android` of the same version (not on Maven Central yet,
see Status).

The iOS pod compiles the SwiftDashSDK sources with the module glue and links
`DashSDKFFI.xcframework`. Neither is in git under this folder.
`scripts/prepare-ios.mjs`, run by `prepack`, places them in `ios/vendor/`:

- the sources are copied from `../swift-sdk/Sources/SwiftDashSDK`;
- the xcframework is downloaded from the Platform GitHub release of the
  package version (`DashSDKFFI-<version>.xcframework.zip`).

A download is refused unless its SHA-256 equals the release's published
checksum file, and unless the Swift sources in the checkout are the ones the
release's xcframework was built from (its `commit.txt` asset): the Swift code
and the library must come from the same revision. That comparison covers the
whole folder, so a file git does not track there, ignored or not, is refused
too. The sources that go into the package are then exported from that commit
by git, not copied from the checkout, so they are exactly what the commit
holds. The packed package is about 107 MB.

Each Platform release publishes the package to npm under the release's
version and npm dist-tag: `.github/workflows/release-react-native-sdk.yml`,
called from `release.yml` once the Swift SDK release has attached the
xcframework, runs the checks below, packs the package at the release tag and
publishes it.

For development, `npm run prepare:ios -- --local` takes the xcframework from a
local build at `../swift-sdk/DashSDKFFI.xcframework` instead. Nothing checks a
local build against the sources, so `prepack` never uses one.

## Package layout

The calls are split by area, one native Turbo Module per area, so each
area's calls live in files of their own. `src/index.ts` only re-exports;
the public API is the same whichever file a call lives in.

| Area | TypeScript | Native module |
|---|---|---|
| First calls: managers, wallets, names, profiles, shielded pool, DashPay sync, contacts, `addListener` | `src/core.ts` | `DashSdk` |
| Wallets: mnemonics, wallets, accounts, balances, transactions, Core payments | `src/wallet.ts` | `DashSdkWallet` |
| Sync: Core SPV and Platform sync, a wallet's masternodes, tracked masternodes | `src/sync.ts` | `DashSdkSync` |
| Platform addresses | `src/addresses.ts` | `DashSdkAddresses` |
| Identities | `src/identities.ts` | `DashSdkIdentities` |
| Names (DPNS) | `src/names.ts` | `DashSdkNames` |
| Voting: contests, masternode voting keys, emergency switches, proposals | `src/voting.ts` (added, with its `index.ts` line, by the area's first call) | `DashSdkVoting` |
| DashPay | `src/dashpay.ts` | `DashSdkDashPay` |
| Shielded pool | `src/shielded.ts` | `DashSdkShielded` |
| Contracts, documents, moderation | `src/contracts.ts` | `DashSdkContracts` |
| Tokens | `src/tokens.ts` | `DashSdkTokens` |
| Platform queries, blocks, state transitions, event subscriptions, diagnostics, settings | `src/platform.ts` | `DashSdkPlatform` |

An area's module is added with its first call; until then its
`src/<area>.ts` is an empty stub, except voting's, which that first call
adds. A module `DashSdk<Area>` has:

- `src/NativeDashSdk<Area>.ts`, its codegen spec, and `src/<area>.ts`, its
  calls and public types;
- iOS: `ios/DashSdk<Area>.h` and `.mm` (the Objective-C++ Turbo Module,
  forwarding each argument unread) and `ios/DashSdk<Area>Impl.swift` (the
  Swift calls);
- Android: `DashSdk<Area>Module.kt`, extending the generated
  `NativeDashSdk<Area>Spec`;
- tests: `tests/cases/<area>.ts` (forwarding cases) and, for checks of its
  own, `tests/<area>.test.ts`.

Shared plumbing, which areas use and do not edit:

- TypeScript: `call()` (`src/internal/call.ts`) turns rejections into
  `DashSdkError`; `registerEmitter` (`src/internal/events.ts`) adds a
  module's `onEvent` to what `addListener` fans in from; an area adds its
  event types to `DashSdkEvent` by augmenting `DashSdkAreaEvents` from its
  own file (see `types.ts`).
- iOS: `DashSdkCalls` (read every argument first, then run one SDK call on
  the main actor; find a manager by id in any module, process-wide, and a
  loaded wallet); `DashSdkPayments` (the same for a call that pays, whose
  rejection says whether something may have been sent); `DashSdkArguments`,
  `DashSdkMarshal` and `DashSdkErrors`;
  a manager entry's `onClose` hooks; `DashSdkEmitGate` for a module that
  emits events.
- Android: `ModuleCalls` (the coroutine scope, settling promises, the
  manager and wallet lookups, an `EventGate` for a module's own emitter);
  `PaidResults` (what a call that pays needs, `launchPayingOnce` among it);
  `Args`, `Marshal`, `Results` and `ErrorInfo`; `ManagerEntry.onClose`.

An area's own converters go in its own files (a Swift extension, a Kotlin
object), not in the shared ones.

### Adding a call

1. **Spec**: declare the method in the area's `src/NativeDashSdk<Area>.ts`,
   following the rules in `NativeDashSdk.ts`'s header (object arguments are
   `UnsafeObject`, required numbers nullable, results plain shapes). A method
   name is unique across every spec.
2. **API**: export a function of the same name from `src/<area>.ts` that
   forwards through `call()`, with its public types. Its doc comment names
   the Swift call, then the Kotlin call.
3. **iOS**: an Objective-C++ method that forwards to the Swift class, and a
   Swift method that reads every argument with `DashSdkCalls.read`, then
   makes exactly one Swift SDK call in `DashSdkCalls.run`.
4. **Android**: the override in `DashSdk<Area>Module.kt`, inside
   `calls.run(promise) { ... }`, reading every argument there.
5. **Only one SDK has it**: the other platform rejects with a `bridge`
   error, "<call> is not available on Android: the Kotlin SDK has no
   <method>" (`Unavailable.onAndroid`), or on iOS
   (`DashSdkCalls.unavailableOnIOS`); the doc comment says so.
6. **Tests**: a forwarding case in `tests/cases/<area>.ts`; the public type
   against its native shape with `shape<P, N>(true)` (`tests/helpers/shapes.ts`);
   Kotlin JVM tests of new conversions in `android/src/test`.
7. **Example**: a button for the call on a screen of the example app (see
   its README, "Adding a screen").

A new module also gets one line in `package.json`'s
`codegenConfig.ios.modulesProvider` and one in `DashSdkPackage`'s table.
`npm test` and `npm run codegen:check` fail when a spec method has no
exported function of the same name, or a module is not registered on both
platforms.

## Development

This folder is not a Yarn workspace: React Native and its tooling expect
`node_modules`, and the monorepo's Yarn install uses Plug'n'Play. It installs
on its own with npm:

```bash
cd packages/react-native-sdk
npm ci
npm run typecheck
npm run lint
npm test                # jest with react-native mocked, and the script tests
npm run codegen:check   # React Native codegen for iOS and Android, no host app
```

`npm run codegen:check` generates the native interfaces of every spec into
`.codegen/` and checks each declares every method and emitter; each iOS
module implements its `Native<Module>Spec` from `DashSdkSpec/DashSdkSpec.h`,
and each Android module extends
`org.dashfoundation.dashsdk.reactnative.Native<Module>Spec`, registered by
`DashSdkPackage` (named in `react-native.config.js`).

The Android module's conversions (hex, decimal strings, errors, results,
events) have JVM tests in `android/src/test`. They need no device and no
native library; run them with the library's `testDebugUnitTest` task in a
host app's Gradle build that resolves the Kotlin SDK (see above).
