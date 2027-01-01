/**
 * The calls of the native module `DashSdk` (`NativeDashSdk.ts`): the
 * manager's life cycle, wallets, names, profiles, the shielded pool, DashPay
 * sync and contacts, and `addListener`. The calls each area adds later live
 * in that area's file (`wallet.ts`, `sync.ts`, ...), over its own native
 * module; `index.ts` re-exports them all.
 *
 * Every function forwards its arguments unchanged to the native module and
 * returns what native returns. Nothing is validated, defaulted, retried or
 * cached here: the SDKs do that, and their errors reach the caller as
 * {@link DashSdkError}. Encodings are described in `types.ts`: bytes are
 * lowercase hex, 64-bit quantities are decimal strings.
 *
 * Each doc comment names the SDK call the native module makes: Swift first,
 * then Kotlin. `PlatformWalletManager` is the manager class of both SDKs; on
 * iOS a wallet is a `ManagedPlatformWallet` and on Android the DashPay calls
 * are on `ManagedPlatformWallet.dashpay`.
 */
import NativeDashSdk from './NativeDashSdk';
import { call } from './internal/call';
import { registerEmitter, subscribeAll } from './internal/events';
import { stopSearches } from './internal/post-quantum-discovery';
import type { WalletWriteEvidenceResult, WalletWriteResult } from './tokens';
import type {
  ContactLists,
  AcceptedContactRequest,
  ContactRequestResult,
  CreateWalletOptions,
  Credits,
  DashPayProfile,
  DashPaySyncSummary,
  DashSdkEvent,
  DiscoverIdentitiesOptions,
  DpnsSearchResult,
  Hex,
  IdentityId,
  ManagerId,
  Network,
  OpenManagerOptions,
  PaymentAddressKind,
  PrivateContactInfo,
  PrivateContactSyncReport,
  SendContactRequestArgs,
  SendPrivateContactRequestArgs,
  SendShieldedTipArgs,
  ReceivedShieldedPayments,
  ShieldedActivityEntry,
  ShieldedAddress,
  ShieldedBalanceUpdate,
  ShieldedIdentityBalance,
  ShieldedTipReview,
  ShieldedTipSource,
  ShieldedTransferArgs,
  ShieldFromIdentityArgs,
  ShieldFromPlatformAddressArgs,
  UInt64String,
  WalletId,
  ShieldedAddressChoice,
} from './types';

registerEmitter((handler) => NativeDashSdk.onEvent(handler));

/** A subscription returned by {@link addListener}. */
export interface DashSdkSubscription {
  /** Stops delivery to this listener. */
  remove(): void;
}

// ---------------------------------------------------------------------------
// Setup
// ---------------------------------------------------------------------------

/**
 * Creates the SDK and its wallet manager for one network and returns the
 * manager's handle. One manager per network per process: a second manager
 * for a network would share the first one's stores (the SwiftData store on
 * iOS, the Room database and the secrets store on Android), so the module
 * rejects opening a network that already has an open manager with a `bridge`
 * error. Close the first one to open it again. While a manager of that
 * network is still shutting down, after {@link closeManager} or a JavaScript
 * reload, the call waits for the shutdown to end, which has no upper bound
 * (see {@link closeManager}).
 *
 * A devnet is opened with `network: 'devnet'` and its name:
 *
 * ```ts
 * await openManager({ network: 'devnet', devnet: { name: 'mezcal' } });
 * ```
 *
 * All devnets are one network here, so only one of them is open at a time.
 *
 * iOS: `SDK(network:contextProvider:)`, on a devnet with the `quorumURL` of
 * `SDK.devnetQuorumBaseURL(name:)` or the one given, the SwiftData container
 * (`DashModelContainer.create(url:)` or `create()`), then
 * `PlatformWalletManager()` and `configure(sdk:modelContainer:)`, or
 * `configure(sdk:modelContainer:storesP2pqkhAddresses:)` when
 * `storesPostQuantumAddresses` is given.
 * Android: `Sdk.create(config, contextProvider)`, on a devnet with the
 * `quorumUrl` of `Sdk.devnetQuorumBaseUrl(name)` or the one given, `DashDatabase.create(context)`,
 * `WalletStorage(context, policy)`, then `PlatformWalletManager(...)`, with
 * `storesP2pqkhAddresses` when `storesPostQuantumAddresses` is given.
 */
export function openManager(options: OpenManagerOptions): Promise<ManagerId> {
  return call(() => NativeDashSdk.openManager(options));
}

/**
 * Shuts the manager down and releases its handle. From the moment it is
 * called, the manager id is unknown to every other call, which rejects with a
 * `bridge` error, and the manager's native events stop. A second
 * `closeManager` of the same id while the shutdown runs differs by platform:
 * on iOS it waits for the same shutdown and resolves with it; on Android it
 * rejects with a `bridge` error, as an unknown id.
 *
 * On both platforms the promise resolves only once every native operation
 * already running has ended, so it can take tens of seconds while a sync pass
 * or a payment is in flight (and has no upper bound if one never returns). Do
 * not block UI on it. iOS: `await PlatformWalletManager.shutdown()`. Android:
 * `closeSuspending()`.
 */
export function closeManager(managerId: ManagerId): Promise<void> {
  return call(() => NativeDashSdk.closeManager(managerId));
}

/**
 * Opens the manager's shielded store at `dbPath`, once per manager, before
 * wallets are loaded. A second call with another path is refused.
 * `configureShielded(dbPath:)` in both SDKs.
 */
export function configureShielded(managerId: ManagerId, dbPath: string): Promise<void> {
  return call(() => NativeDashSdk.configureShielded(managerId, dbPath));
}

/**
 * Loads the wallets stored on the device and returns their ids. It also
 * reads the stored tracked masternodes back (`trackedMasternodes` in
 * `sync.ts`), whether or not a wallet is stored.
 * iOS: `loadFromPersistor()`. Android: `loadPersistedWallets()`, which, when
 * it restores at least one wallet, also starts the once-a-second read of the
 * DashPay syncing flag that `dashPaySyncing` events come from (see
 * {@link startDashPaySync}).
 */
export function loadWallets(managerId: ManagerId): Promise<WalletId[]> {
  return call(() => NativeDashSdk.loadWallets(managerId));
}

/**
 * Creates a wallet from a mnemonic and returns its id. By default the SDK
 * keeps an encrypted copy of the mnemonic, which every later signing call
 * reads. With `mnemonicStorage: 'hostHeld'` it writes none: the native module
 * holds the phrase in memory until {@link lockWallet}, {@link deleteWallet},
 * {@link closeManager} or the end of the process, and after an app start the
 * host hands it over again with {@link unlockWalletWithMnemonic} (see
 * {@link MnemonicStorage}). Nothing below about storing applies to a host-held
 * mnemonic: there is no storage error, and when the call rejects no phrase
 * stays held. When the manager is closed while the create runs, the call can
 * still resolve with the new wallet's id; nothing is held then either.
 *
 * When the mnemonic cannot be stored, the call rejects with the storage error
 * and the wallet is removed again. That removal can itself be refused (on iOS
 * while another call is in flight, on Android when the database delete
 * fails): the rejection's `message` then says so, and a wallet without a
 * stored mnemonic may remain. It cannot sign, {@link loadWallets} lists it,
 * and {@link deleteWallet} removes it. After any rejection, call
 * `loadWallets` before creating the wallet again.
 *
 * iOS: `createWallet(mnemonic:network:name:birthHeight:holdMnemonic:)`, which
 * holds a host-held mnemonic itself; for a stored one, then
 * `WalletStorage.storeMnemonic(_:for:)` under the returned id, which the Swift
 * SDK leaves to its host, and when storing throws, `deleteWallet` for that id,
 * then the rejection. Android:
 * `createWallet(mnemonic, name, birthHeight, mnemonicStorage)`, which stores
 * or holds the mnemonic itself and rolls back; a mnemonic it had already
 * stored can stay in its store after the wallet is removed.
 */
export function createWallet(managerId: ManagerId, options: CreateWalletOptions): Promise<WalletId> {
  return call(() => NativeDashSdk.createWallet(managerId, options));
}

/**
 * Removes a wallet and every secret the SDK stored for it from the device.
 * Removing a wallet that is already gone succeeds. A wallet stored for another
 * network is refused and nothing is removed: delete it with the manager of its
 * own network. A wallet stored without a recorded network is refused the same
 * way by every manager, since none can show the wallet is its own. Like any
 * argument an SDK refuses before it calls Rust, the refusal is a `wallet` error
 * on iOS and a `bridge` error on Android. While any manager is creating a
 * wallet, iOS also refuses (a `wallet` error; call again once `createWallet`
 * has settled) and Android waits for the create to finish.
 * iOS: `deleteWallet(walletId:)`. Android: `removeWallet(walletId)`.
 */
export function deleteWallet(managerId: ManagerId, walletId: WalletId): Promise<void> {
  return call(() => NativeDashSdk.deleteWallet(managerId, walletId));
}

/**
 * Hands over the mnemonic of a loaded wallet for this process: the way a
 * `hostHeld` wallet (see {@link MnemonicStorage}) gets its mnemonic back after
 * an app start. Call it after {@link loadWallets}; until then calls that derive
 * or sign from the mnemonic reject as for a wallet that has none.
 *
 * The phrase is held only after Rust has confirmed it reproduces this wallet's
 * keys. Another wallet's mnemonic, or text that is no mnemonic, rejects with a
 * `wallet` error, and the refused phrase is not held; a mnemonic already held
 * for the wallet stays ({@link lockWallet} drops it). Calling it again with
 * the right mnemonic succeeds. A call that overlaps {@link closeManager} or
 * {@link deleteWallet} of the wallet holds nothing once they have run.
 *
 * A wallet created as `stored` can be unlocked too: calls then read the held
 * phrase, from memory, until {@link lockWallet}; its stored copy is untouched.
 * Reading from memory does not need the device to be unlocked.
 *
 * `unlockWallet` is the other unlock: it takes no mnemonic and verifies the
 * one the wallet already has, stored or held.
 *
 * iOS: `unlockWallet(_:mnemonic:)`. Android: `unlockWalletWithMnemonic(wallet, mnemonic)`.
 */
export function unlockWalletWithMnemonic(
  managerId: ManagerId,
  walletId: WalletId,
  mnemonic: string,
): Promise<void> {
  return call(() => NativeDashSdk.unlockWalletWithMnemonic(managerId, walletId, mnemonic));
}

/**
 * Wipes the mnemonic the native module holds for a wallet (from
 * {@link createWallet} with `hostHeld`, or from
 * {@link unlockWalletWithMnemonic}). The wallet stays loaded and keeps
 * syncing; calls that derive or sign from the mnemonic then reject as for a
 * wallet that has none, until the next `unlockWalletWithMnemonic`. A call that
 * is already reading the phrase finishes with it. Succeeds when nothing is
 * held. A stored mnemonic is untouched, so a `stored` wallet keeps signing.
 *
 * It also stops the wallet's `discoverPostQuantumAddresses` calls made before
 * it. This call does not wait for them: a step under way, such as a balance
 * pass, is finished first and can still end or fail the search in its own
 * way. Such a search may hold the seed until it settled.
 *
 * iOS: `lockWallet(walletId:)`. Android: `lockWallet(walletId)`.
 */
export function lockWallet(managerId: ManagerId, walletId: WalletId): Promise<void> {
  return call(() => {
    stopSearches(managerId, walletId);
    return NativeDashSdk.lockWallet(managerId, walletId);
  });
}

/**
 * The identity ids stored for a wallet; empty when the wallet has none or is
 * not stored. iOS: `PlatformWalletPersistenceHandler.identityIdsForWallet(walletId:)`.
 * Android: the identity rows of the wallet in `DashDatabase.identityDao()`.
 */
export function walletIdentityIds(managerId: ManagerId, walletId: WalletId): Promise<IdentityId[]> {
  return call(() => NativeDashSdk.walletIdentityIds(managerId, walletId));
}

/**
 * Scans the wallet's identity slots on the network and returns the
 * identities found that the wallet did not track yet. Omitted options take
 * the SDK's defaults.
 * iOS: `ManagedPlatformWallet.discoverIdentities(startIndex:gapLimit:)`.
 * Android: `identityRegistration.discoverIdentities(...)`.
 */
export function discoverIdentities(
  managerId: ManagerId,
  walletId: WalletId,
  options: DiscoverIdentitiesOptions = {},
): Promise<IdentityId[]> {
  return call(() => NativeDashSdk.discoverIdentities(managerId, walletId, options));
}

/**
 * Subscribes to the native event stream: the events of every native module
 * of this package that sends any (`DashSdkEvent` lists them). Events of every
 * open manager arrive here, each naming its manager. Events emitted while no
 * listener is attached are not kept: after attaching, read the current state
 * (for example {@link shieldedBalance}).
 */
export function addListener(listener: (event: DashSdkEvent) => void): DashSdkSubscription {
  const subscription = subscribeAll((event) => listener(event as DashSdkEvent));
  return { remove: () => subscription.remove() };
}

// ---------------------------------------------------------------------------
// Names
// ---------------------------------------------------------------------------

/**
 * Resolves a name (`alice` or `alice.dash`) to the identity it points at, with
 * proof, or `null` when the name is not registered.
 * iOS: `ManagedPlatformWallet.resolveDpnsName(_:)`.
 * Android: `dashpay.resolveDpnsName(name)`.
 */
export function resolveName(managerId: ManagerId, walletId: WalletId, name: string): Promise<IdentityId | null> {
  return call(() => NativeDashSdk.resolveName(managerId, walletId, name));
}

/**
 * Lists registered names that start with `prefix`. The SDKs normalize the
 * prefix. `limit` is passed to Rust unchanged, including the meaning Rust
 * gives to `0`.
 * iOS: `ManagedPlatformWallet.searchDpnsNames(prefix:limit:)`.
 * Android: `dashpay.searchDpnsNames(prefix, limit)`.
 */
export function searchNames(
  managerId: ManagerId,
  walletId: WalletId,
  prefix: string,
  limit: number,
): Promise<DpnsSearchResult[]> {
  return call(() => NativeDashSdk.searchNames(managerId, walletId, prefix, limit));
}

// ---------------------------------------------------------------------------
// Profiles
// ---------------------------------------------------------------------------

/**
 * The cached profile of one of the wallet's own identities, or `null` when none
 * is cached. A local read. {@link loadWallets} brings back the last known
 * profile, and the DashPay sync fills and refreshes the cache; it does not run
 * by itself: see {@link startDashPaySync}. Until a sync has read it, `null` does
 * not say that the identity has no profile: {@link fetchProfile} asks Platform,
 * and says what its own `null` means.
 * iOS: `ManagedPlatformWallet.getDashPayProfile(identityId:)`, which rejects for
 * an identity the wallet does not hold. Android: `dashpay.getProfile(identityId)`,
 * which resolves `null` for it.
 */
export function getOwnProfile(
  managerId: ManagerId,
  walletId: WalletId,
  identityId: IdentityId,
): Promise<DashPayProfile | null> {
  return call(() => NativeDashSdk.getOwnProfile(managerId, walletId, identityId));
}

/**
 * The cached profile of a contact of `ownerIdentityId`, or `null` when none
 * is cached. A local read; {@link loadWallets} brings back the last known
 * profile, and the DashPay sync ({@link startDashPaySync}) refreshes it.
 * iOS: `ManagedPlatformWallet.getContactProfile(ownerIdentityId:contactIdentityId:)`.
 * Android: `dashpay.getContactProfile(ownerIdentityId, contactIdentityId)`.
 */
export function getContactProfile(
  managerId: ManagerId,
  walletId: WalletId,
  ownerIdentityId: IdentityId,
  contactIdentityId: IdentityId,
): Promise<DashPayProfile | null> {
  return call(() => NativeDashSdk.getContactProfile(managerId, walletId, ownerIdentityId, contactIdentityId));
}

/**
 * Reads any identity's profile from the network, with proof. `null` when the
 * network holds no such identity, when it publishes no profile, or when its
 * profile keeps no field once the SDK has sanitized it (an untrusted avatar
 * URL is dropped, for example): `null` means no usable profile, not proof
 * that no profile document exists. Needs no wallet.
 * iOS: `PlatformWalletManager.fetchDashPayProfile(identityId:)`.
 * Android: `PlatformWalletManager.fetchDashPayProfile(identityId)`.
 */
export function fetchProfile(managerId: ManagerId, identityId: IdentityId): Promise<DashPayProfile | null> {
  return call(() => NativeDashSdk.fetchProfile(managerId, identityId));
}

/**
 * Renders a profile address's stored bytes as the text users read: a Core
 * address, a bech32m Platform address or a bech32m shielded address of
 * `network`. `null` when the SDK does not read the bytes as an address of
 * that kind.
 * iOS: `DashPayProfile.paymentAddressString(kind:bytes:network:)`.
 * Android: `DashPayPaymentAddresses.string(kind, bytes, network)`.
 */
export function paymentAddressString(kind: PaymentAddressKind, bytes: Hex, network: Network): Promise<string | null> {
  return call(() => NativeDashSdk.paymentAddressString(kind, bytes, network));
}

// ---------------------------------------------------------------------------
// Shielded pool
// ---------------------------------------------------------------------------

/**
 * Derives the wallet's Orchard keys for the ZIP-32 `accounts` and registers
 * them for shielded sync. Reads the stored mnemonic.
 * iOS: `bindShielded(walletId:resolver:accounts:)`.
 * Android: `bindShielded(walletId, accounts)`.
 */
export function bindShielded(managerId: ManagerId, walletId: WalletId, accounts: number[]): Promise<void> {
  return call(() => NativeDashSdk.bindShielded(managerId, walletId, accounts));
}

/** Starts the background shielded sync loop. `startShieldedSync()` in both SDKs. */
export function startShieldedSync(managerId: ManagerId): Promise<void> {
  return call(() => NativeDashSdk.startShieldedSync(managerId));
}

/** Stops the background shielded sync loop. `stopShieldedSync()` in both SDKs. */
export function stopShieldedSync(managerId: ManagerId): Promise<void> {
  return call(() => NativeDashSdk.stopShieldedSync(managerId));
}

/** Sets the background sync interval, in seconds. `setShieldedSyncInterval(seconds:)` in both SDKs. */
export function setShieldedSyncInterval(managerId: ManagerId, seconds: UInt64String): Promise<void> {
  return call(() => NativeDashSdk.setShieldedSyncInterval(managerId, seconds));
}

/** Runs one shielded sync pass now and resolves when it ends. `syncShieldedNow()` in both SDKs. */
export function syncShieldedNow(managerId: ManagerId): Promise<void> {
  return call(() => NativeDashSdk.syncShieldedNow(managerId));
}

/**
 * The latest shielded balance update the manager holds for the wallet, or
 * `null` when Rust has emitted none yet. The same updates arrive as
 * `shieldedBalance` events.
 * iOS: `shieldedBalances[walletId]`. Android: `shieldedBalances.value[walletIdHex]`.
 */
export function shieldedBalance(managerId: ManagerId, walletId: WalletId): Promise<ShieldedBalanceUpdate | null> {
  return call(() => NativeDashSdk.shieldedBalance(managerId, walletId) as Promise<ShieldedBalanceUpdate | null>);
}

/**
 * Every shielded activity entry the SDK has stored for the wallet, in no
 * particular order. A payment is stored as pending before it is broadcast and
 * the same entry later becomes confirmed, failed or unknown, so read this
 * after a sync to learn what became of an earlier payment. This reads the
 * SDK's own store and makes no network request. Each entry's `memoText` is
 * its memo's text as the wallet reads it; show it, and the `memo` bytes only
 * when it is `null`.
 * iOS: the `PersistentShieldedActivity` rows of the wallet, with
 * `PlatformWalletManager.shieldedMemoText(_:)` of each memo.
 * Android: `ShieldedDao.observeActivityByWallet(walletId)`, its current value,
 * with `PlatformWalletManager.shieldedMemoText(memo)` of each memo.
 */
export function shieldedActivity(managerId: ManagerId, walletId: WalletId): Promise<ShieldedActivityEntry[]> {
  return call(() => NativeDashSdk.shieldedActivity(managerId, walletId) as Promise<ShieldedActivityEntry[]>);
}

/**
 * The default 43-byte address of one of the wallet's shielded accounts, or
 * `null` when the account is not bound. `shieldedDefaultAddress(walletId, account)` in both SDKs.
 */
export function shieldedDefaultAddress(
  managerId: ManagerId,
  walletId: WalletId,
  account: number,
): Promise<ShieldedAddress | null> {
  return call(() => NativeDashSdk.shieldedDefaultAddress(managerId, walletId, account));
}

/**
 * Prepares the identity's dedicated shielded account, adds it to the scan and
 * returns the 43-byte address to publish in its profile. Reads the stored
 * mnemonic.
 * iOS: `prepareShieldedIdentityAddress(walletId:identityId:resolver:)`.
 * Android: `prepareShieldedIdentityAddress(walletId, identityId)`.
 */
export function prepareShieldedIdentityAddress(
  managerId: ManagerId,
  walletId: WalletId,
  identityId: IdentityId,
): Promise<ShieldedAddress> {
  return call(() => NativeDashSdk.prepareShieldedIdentityAddress(managerId, walletId, identityId));
}

/**
 * What the identity's own shielded account can pay.
 * `shieldedIdentityBalance(walletId, identityId)` in both SDKs.
 */
export function shieldedIdentityBalance(
  managerId: ManagerId,
  walletId: WalletId,
  identityId: IdentityId,
): Promise<ShieldedIdentityBalance> {
  return call(
    () => NativeDashSdk.shieldedIdentityBalance(managerId, walletId, identityId) as Promise<ShieldedIdentityBalance>,
  );
}

/**
 * The shielded payments the identity received in its own account, spent ones
 * included, each with the contact whose address was paid, which does not prove
 * who paid. Reads local state only.
 * `receivedShieldedPayments(walletId, identityId)` in both SDKs.
 *
 * After an app start the wallet knows the address of the newest request to each
 * contact, and those of earlier requests through a key exchange once those were
 * read (`syncKeyExchangeContactRequests`). To use the money in the wallet's
 * shielded balance, {@link shieldedTransfer} `movableCredits` from the `account`
 * {@link shieldedIdentityBalance} names to the wallet's own
 * {@link shieldedDefaultAddress}. This read reserves nothing and fixes no fee: the
 * transfer selects the notes again when it runs. After a sync or another spend it
 * can take other notes for another fee, or be refused, so read this again right
 * before it.
 */
export function receivedShieldedPayments(
  managerId: ManagerId,
  walletId: WalletId,
  identityId: IdentityId,
): Promise<ReceivedShieldedPayments> {
  return call(
    () => NativeDashSdk.receivedShieldedPayments(managerId, walletId, identityId) as Promise<ReceivedShieldedPayments>,
  );
}

/**
 * Parses an amount the user typed, in DASH, into credits. Show the returned
 * amount in the confirmation, not the typed text. Rust refuses what it cannot
 * read.
 * iOS: the static `PlatformWalletManager.parseShieldedTipAmount(_:)`; the
 * manager id is not used. Android: `PlatformWalletManager.parseShieldedTipAmount(text)`,
 * an instance method, hence the manager id.
 */
export function parseShieldedTipAmount(managerId: ManagerId, text: string): Promise<Credits> {
  return call(() => NativeDashSdk.parseShieldedTipAmount(managerId, text));
}

/**
 * Resolves `username` with proof for the user to confirm a shielded tip:
 * whom it pays, how that compares with the recipient last confirmed for the
 * name from `source`, and whether an earlier payment to it is unresolved.
 * Moves no funds. Pass the `source` the tip will be sent from: each payer has
 * its own history, so another payer's review reads the wrong one. Pass
 * `contactIdentityId` when the tip starts from a saved contact.
 * Rejects with wallet code 95 (`shieldedTipNameNotFound`) for a name that does
 * not exist, 96 (`shieldedTipNoShieldedAddress`) when no valid shielded address
 * is published for it, and 86 (`shieldedTipRecipientMismatch`) when it belongs
 * to another identity than `contactIdentityId`.
 * `reviewShieldedTip(walletId, source, username, contactIdentityId)` in both SDKs.
 */
export function reviewShieldedTip(
  managerId: ManagerId,
  walletId: WalletId,
  source: ShieldedTipSource,
  username: string,
  contactIdentityId?: IdentityId,
): Promise<ShieldedTipReview> {
  return call(
    () => NativeDashSdk.reviewShieldedTip(
      managerId,
      walletId,
      source,
      username,
      contactIdentityId ?? null,
    ) as Promise<ShieldedTipReview>,
  );
}

/**
 * Sends a shielded tip to the recipient {@link reviewShieldedTip} returned.
 * The SDK resolves the name again and refuses if the recipient changed, with
 * wallet code 97 (`shieldedTipRecipientChanged`) and nothing sent: review
 * again. It refuses a name as {@link reviewShieldedTip} does (86, 95, 96).
 * A rejection with `delivery: 'maybeSent'` (for example
 * `shieldedSpendUnconfirmed`) means the tip may still execute: never send it
 * again. A rejection with wallet code 85 (`shieldedTipPending`) sent nothing.
 * Rust gives it while another tip from this wallet is being sent, whoever it
 * pays, or while an earlier payment to the recipient may still execute, and
 * does not say which; either may be this same tip. The refusal ending does
 * not mean an earlier payment failed, and neither does `unresolved: false`
 * from {@link reviewShieldedTip}. Send the tip again only once every earlier
 * attempt of the host's own to pay this recipient is known to have failed: a
 * call still running by its own result, a `maybeSent` one by its
 * {@link shieldedActivity} entry reading failed. Reads the stored mnemonic.
 * iOS: `sendShieldedTip(walletId:source:username:expectedRecipient:contactIdentityId:amount:memo:resolver:)`.
 * Android: `sendShieldedTip(walletId, source, username, expectedRecipient, amount, memo, contactIdentityId)`.
 */
export function sendShieldedTip(managerId: ManagerId, args: SendShieldedTipArgs): Promise<void> {
  return call(() => NativeDashSdk.sendShieldedTip(managerId, args));
}

/**
 * {@link sendShieldedTip}, resolving with the evidence of the tip's wait (one
 * step, `shielded_transfer`, always `waited`: a tip is a shielded transfer),
 * or why the call handed out none. Resolving at all means the tip was sent.
 * It refuses and fails as the plain form does: a rejection with
 * `delivery: 'maybeSent'` (`shieldedSpendUnconfirmed`) may still execute and
 * keeps its notes reserved until a shielded sync settles them, so never send
 * the tip again; wallet code 85 (`shieldedTipPending`) sent nothing.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see {@link WalletWriteEvidenceResult}), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `PlatformWalletManager.sendShieldedTipWithWaitResult` (without a plan).
 * Android: `PlatformWalletManager.sendShieldedTipWithWaitResult`.
 */
export function sendShieldedTipWithWaitResult(
  managerId: ManagerId,
  args: SendShieldedTipArgs,
): Promise<WalletWriteEvidenceResult> {
  return call(
    () => NativeDashSdk.sendShieldedTipWithWaitResult(
        managerId,
        args,
      ) as Promise<WalletWriteEvidenceResult>,
  );
}

/**
 * Pays a shielded address from one of the wallet's shielded accounts. Reads
 * the stored mnemonic. Refused with wallet code 133
 * (`SHIELDED_TRANSFER_UNRESOLVED_ERROR_CODE`) and nothing sent while an
 * earlier shielded transfer from the wallet is not settled:
 * {@link shieldedTransferHold} lists what holds the wallet.
 * iOS: `shieldedTransfer(walletId:resolver:account:recipientRaw43:amount:memo:)`.
 * Android: `shieldedTransfer(walletId, recipientRaw43, amount, account, memo)`.
 */
export function shieldedTransfer(managerId: ManagerId, args: ShieldedTransferArgs): Promise<void> {
  return call(() => NativeDashSdk.shieldedTransfer(managerId, args));
}

/**
 * {@link shieldedTransfer}, resolving with the evidence of the transfer's
 * wait (one step, `shielded_transfer`, always `waited`), or why the call
 * handed out none. Resolving at all means the transfer was sent. A rejection
 * with `delivery: 'maybeSent'` (`shieldedSpendUnconfirmed`) may still
 * execute: do not send it again; its notes stay reserved until a shielded
 * sync settles them.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see {@link WalletWriteEvidenceResult}), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `PlatformWalletManager.shieldedTransferWithWaitResult` (without a plan).
 * Android: `PlatformWalletManager.shieldedTransferWithWaitResult` (without a plan).
 */
export function shieldedTransferWithWaitResult(
  managerId: ManagerId,
  args: ShieldedTransferArgs,
): Promise<WalletWriteEvidenceResult> {
  return call(
    () => NativeDashSdk.shieldedTransferWithWaitResult(
        managerId,
        args,
      ) as Promise<WalletWriteEvidenceResult>,
  );
}

/**
 * Moves credits from the wallet's Platform addresses of `paymentAccount`
 * into the shielded account `shieldedAccount`. Rust chooses the inputs among
 * the account's P2PKH and post-quantum addresses from the balances the last
 * Platform address sync left, so run `syncPlatformAddressNow` before it, and
 * again after it to see the new balances. The wallet has post-quantum
 * addresses only on a manager opened with `storesPostQuantumAddresses: true`;
 * on any other, credits received at one are not found. It reads the wallet's
 * mnemonic when a post-quantum address may pay: without it (a `hostHeld`
 * wallet before {@link unlockWalletWithMnemonic}) the call rejects with
 * `domain` `wallet`, `code` 6, and nothing is sent.
 * iOS: `shieldedShieldWithP2pqkh(walletId:shieldedAccount:paymentAccount:amount:addressSigner:)`.
 * Android: `shieldedShieldWithP2pqkh(walletId, amount, shieldedAccount, paymentAccount)`.
 */
export function shieldFromPlatformAddress(managerId: ManagerId, args: ShieldFromPlatformAddressArgs): Promise<void> {
  return call(() => NativeDashSdk.shieldFromPlatformAddress(managerId, args));
}

/**
 * Moves credits from an identity's balance into the shielded account
 * `shieldedAccount` and returns the identity's proven balance after the debit.
 *
 * The shield is one of the wallet's pending operations. A rejection with
 * `delivery: 'maybeSent'` may still execute: never send it again. The wallet
 * looks for its outcome by itself, also after a restart; read it in
 * {@link pendingOperations} (kind `shieldFromIdentity`, on Android `unknown`
 * with `tag` 23). Until it is known, a second shield from the identity rejects
 * with wallet code 101 and `notSent`. Code 102, `notSent` too, says that the
 * earlier one executed. A refusal with the general code 99 and `notSent` whose
 * `message` says that an earlier request may have executed means that the wallet
 * cannot tell. After either, one more call shields again, so the user checks the
 * balance first. Code 55 (`shieldedIdentityDebitPending`) is about a
 * shield an older version of the app sent: read
 * {@link shieldedIdentityDebitRecoveryRecords} for those.
 * iOS: `shieldedShieldFromIdentity(walletId:shieldedAccount:identityId:amount:identitySigner:)`.
 * Android: `shieldedShieldFromIdentity(walletId, identityId, amount, shieldedAccount)`.
 */
export function shieldFromIdentity(managerId: ManagerId, args: ShieldFromIdentityArgs): Promise<Credits> {
  return call(() => NativeDashSdk.shieldFromIdentity(managerId, args));
}

/**
 * {@link shieldFromIdentity}, returning the identity's proven balance after
 * the debit with the evidence of the shield's wait (one step,
 * `shield_from_identity`). It is `waited`, or, when the wait returned no
 * verified result, `absent` with what proved reads then showed:
 * `provedByLaterRead` where a proved block holds this call's own shield, with
 * result code 0, and `effectProvedByLaterRead` where the nonce it signed is
 * used and the pool records the nullifiers of its bundle as spent, which shows
 * the effect and not which transition caused it. It rejects with
 * `delivery: 'maybeSent'` as the plain form does: never send it again, and
 * follow it in {@link pendingOperations}.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see {@link WalletWriteEvidenceResult}), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `PlatformWalletManager.shieldedShieldFromIdentityWithWaitResult`.
 * Android: `PlatformWalletManager.shieldedShieldFromIdentityWithWaitResult`.
 */
export function shieldFromIdentityWithWaitResult(
  managerId: ManagerId,
  args: ShieldFromIdentityArgs,
): Promise<WalletWriteResult<Credits>> {
  return call(
    () => NativeDashSdk.shieldFromIdentityWithWaitResult(
        managerId,
        args,
      ) as Promise<WalletWriteResult<Credits>>,
  );
}

// ---------------------------------------------------------------------------
// DashPay sync
// ---------------------------------------------------------------------------

/**
 * Starts the recurring DashPay sync: contact requests and profiles of every
 * loaded wallet. Neither SDK starts it by itself, and until it runs (or
 * {@link dashPaySyncNow} does) the cached profiles and contact lists are not
 * refreshed. Starting it twice is a no-op. `startDashPaySync()` in both SDKs.
 *
 * `dashPaySyncing` events come from a separate once-a-second read of the
 * syncing flag. iOS reads it from {@link openManager} on. On Android this call
 * starts that read, as does {@link loadWallets} when it restores at least one
 * stored wallet; nothing else starts it, and {@link stopDashPaySync} does not
 * stop it.
 */
export function startDashPaySync(managerId: ManagerId): Promise<void> {
  return call(() => NativeDashSdk.startDashPaySync(managerId));
}

/** Stops the recurring DashPay sync. A pass already running ends by itself. `stopDashPaySync()` in both SDKs. */
export function stopDashPaySync(managerId: ManagerId): Promise<void> {
  return call(() => NativeDashSdk.stopDashPaySync(managerId));
}

/**
 * Sets the seconds between DashPay sync passes, from the next pass on.
 * iOS: `setDashPaySyncInterval(seconds:)`. Android: `setDashPaySyncInterval(seconds)`.
 */
export function setDashPaySyncInterval(managerId: ManagerId, seconds: UInt64String): Promise<void> {
  return call(() => NativeDashSdk.setDashPaySyncInterval(managerId, seconds));
}

/**
 * Runs one DashPay sync pass now and resolves when it ends. When a pass was
 * already running, none is started and every field of the summary is zero.
 * `dashPaySyncNow()` in both SDKs.
 *
 * On Android it does not start the read of the syncing flag, so its pass
 * sends no `dashPaySyncing` event until {@link startDashPaySync} has been
 * called or {@link loadWallets} has restored a stored wallet.
 */
export function dashPaySyncNow(managerId: ManagerId): Promise<DashPaySyncSummary> {
  return call(() => NativeDashSdk.dashPaySyncNow(managerId));
}

// ---------------------------------------------------------------------------
// Contacts
// ---------------------------------------------------------------------------

/**
 * Sends a public `contactRequest` from one of the wallet's identities. Needs
 * the sender's and the recipient's classical DashPay keys. An identity created
 * at protocol version 16 has none until it adds them
 * (`prepareClassicalDashPayKeys`, then `updateIdentity`). Resolves with whether
 * this call sent the request the contact now has, and why one it sent carries no
 * shielded address, which `args.shieldedAddress` can ask for.
 * iOS: `ManagedPlatformWallet.sendContactRequest(senderIdentityId:recipientIdentityId:intent:shieldedAddress:accountLabel:autoAcceptProof:signer:)`.
 * Android: `dashpay.sendContactRequest(...)` with the manager's signer and
 * mnemonic resolver.
 */
export function sendContactRequest(
  managerId: ManagerId,
  walletId: WalletId,
  args: SendContactRequestArgs,
): Promise<ContactRequestResult> {
  return call(() => NativeDashSdk.sendContactRequest(managerId, walletId, args) as Promise<ContactRequestResult>);
}

/**
 * {@link sendContactRequest}, returning what it returns (whether this call
 * sent the request, and why a request it sent carries no shielded address,
 * unchanged) with the evidence of the send's wait: one step at most,
 * `dashpay_contact_request`.
 *
 * - `outcome` `sent`: the step is `waited`, with what the wait for the
 *   request established.
 * - `outcome` `alreadySent`, for a request this call found on Platform with a
 *   proved read and took over: the step is `absent` with
 *   `earlierResultAdopted`. An earlier send, of this device or another,
 *   published it; this call sent nothing and waited for nothing. Only a
 *   request that is the very one the read found (the same sender, recipient,
 *   account reference and kind, public or private) is reported so. The read
 *   shows a `contactRequest` document of the sender, to the recipient, with
 *   that account reference, on Platform at the read's height; it does not
 *   show which transition created it.
 * - `outcome` `alreadySent`, for a request the wallet tracked as sent already
 *   and no read of this call returned: no steps. This call holds no result of
 *   a wait, and no more: never that nothing was sent, and not that any call
 *   waited for the request, which the wallet may track from a proved read
 *   alone, as one another device sent.
 *
 * A rejection with `delivery: 'maybeSent'` may have published the request: do
 * not send it again before contact requests are synced
 * ({@link syncContactRequests}) or the request is read. While a public
 * request is broadcast with no proof of its outcome, the wallet holds it and
 * refuses every request or acceptance to that recipient (wallet code 76,
 * {@link publicContactRequestUnconfirmed}); the DashPay sync settles it. On
 * Android a panic in the native call rejects with `maybeSent` too
 * (`transactionBroadcastUnconfirmed`, wallet code 20); the iOS library aborts
 * on a panic.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see {@link WalletWriteEvidenceResult}), and a rejection
 * does not by itself mean that nothing was sent (see
 * {@link WalletWriteResult}).
 *
 * iOS: `ManagedPlatformWallet.sendContactRequestWithWaitResult`.
 * Android: `Dashpay.sendContactRequestWithWaitResult`.
 */
export function sendContactRequestWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  args: SendContactRequestArgs,
): Promise<WalletWriteResult<ContactRequestResult>> {
  return call(
    () => NativeDashSdk.sendContactRequestWithWaitResult(
        managerId,
        walletId,
        args,
      ) as Promise<WalletWriteResult<ContactRequestResult>>,
  );
}

/**
 * Sends a private contact request, paid from the shielded account `account`.
 * Rejects with wallet code 131 and `notSent` when a public request to the
 * recipient was awaiting its outcome and Platform now proves it: the wallet
 * records that request, and signs and pays for nothing, because the two
 * identities are linked on chain already. Tell the user; a call with `intent`
 * `again` sends a private request as well. Resolves with whether this call paid,
 * and why a request it paid for carries no shielded address, which
 * `args.shieldedAddress` can ask for.
 * iOS: `sendPrivateContactRequest(walletId:resolver:account:senderIdentityId:recipientIdentityId:intent:shieldedAddress:accountLabel:autoAcceptProof:signer:)`.
 * Android: `sendPrivateContactRequest(walletId, senderIdentityId, recipientIdentityId, intent, accountLabel, autoAcceptProof, account, shieldedAddress)`.
 */
export function sendPrivateContactRequest(
  managerId: ManagerId,
  walletId: WalletId,
  args: SendPrivateContactRequestArgs,
): Promise<ContactRequestResult> {
  return call(
    () => NativeDashSdk.sendPrivateContactRequest(managerId, walletId, args) as Promise<ContactRequestResult>,
  );
}

/**
 * {@link sendPrivateContactRequest}, returning what it returns (whether this
 * call paid, and why a request it paid for carries no shielded address,
 * unchanged) with the evidence of the send's wait. The request is one state
 * transition, a private document create paid from the shielded pool:
 *
 * - `outcome` `sent`: one step, `dashpay_private_contact_request`, `waited`.
 *   This call paid.
 * - `outcome` `alreadySent`, for a public request that a proved read of this
 *   call returned (its read of the sender's public requests) and the call
 *   took over: one step, `dashpay_contact_request`, `absent` with
 *   `earlierResultAdopted`. Nothing was paid. A public request held as
 *   unconfirmed that this call's read finds on Platform, and that answers
 *   this send (as any request answers `first`), is no such result: the send
 *   rejects with wallet code 131 and `notSent` instead, as the plain form
 *   does.
 *   Only the very request the read returned is reported so: the same sender,
 *   recipient, account reference and kind. The read shows a `contactRequest`
 *   document of the sender, to the recipient, with that account reference, on
 *   Platform at the read's height; it does not show which transition created
 *   it.
 * - `outcome` `alreadySent` otherwise: no steps. The wallet tracked the
 *   request as sent, and this call paid for nothing. This call holds no
 *   result of a wait, and no more: never that nothing was sent. A private
 *   request that this call's read of the private store brought in is
 *   answered so too.
 *
 * Where this call paid, which its evidence shows as a step under the write's
 * own name holding a wait, the payment was submitted and its wait came back:
 * the wait proves the notes the payment spent, and `executionProved` says
 * whether a verified receipt showed its transition executed. After that wait
 * the wallet marks the notes spent; they stay reserved until a later shielded
 * sync settles them only where the confirmed activity row did not reach the
 * host or the local spent-state update failed.
 *
 * A rejection with `delivery: 'maybeSent'` (`shieldedSpendUnconfirmed`,
 * wallet code 18) means the payment may be on chain: do not start another
 * write for it, as not seeing it after a shielded sync does not prove that
 * it failed. The wallet saved the transition before broadcasting it and may
 * broadcast the same saved bytes again during a later shielded sync while the
 * spend is still eligible, so the write can still land later; that is not a
 * second payment. Where no panic caused it, the wallet keeps the payment's
 * notes reserved until a shielded sync settles it. On Android a panic in the
 * native call rejects with `shieldedSpendUnconfirmed` and `maybeSent` too; the
 * iOS library aborts on a panic.
 *
 * It signs, pays, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see {@link WalletWriteEvidenceResult}), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `PlatformWalletManager.sendPrivateContactRequestWithWaitResult`.
 * Android: `PlatformWalletManager.sendPrivateContactRequestWithWaitResult`.
 */
export function sendPrivateContactRequestWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  args: SendPrivateContactRequestArgs,
): Promise<WalletWriteResult<ContactRequestResult>> {
  return call(
    () => NativeDashSdk.sendPrivateContactRequestWithWaitResult(
        managerId,
        walletId,
        args,
      ) as Promise<WalletWriteResult<ContactRequestResult>>,
  );
}

/**
 * Fetches incoming public contact requests for every identity of the wallet
 * into its local state; read them with {@link contactLists}.
 * `syncContactRequests()` in both SDKs (iOS on the wallet, Android on `dashpay`).
 */
export function syncContactRequests(managerId: ManagerId, walletId: WalletId): Promise<void> {
  return call(() => NativeDashSdk.syncContactRequests(managerId, walletId));
}

/**
 * Reads DashPay's private contact request store for every identity of the
 * wallet, at most `maxPages` pages (omitted: the SDK's default, to the end).
 * iOS: `ManagedPlatformWallet.syncPrivateContactRequests(maxPages:)`.
 * Android: `dashpay.syncPrivateContactRequests(coreSignerHandle, maxPages)`.
 */
export function syncPrivateContactRequests(
  managerId: ManagerId,
  walletId: WalletId,
  maxPages?: number,
): Promise<PrivateContactSyncReport> {
  return call(() => NativeDashSdk.syncPrivateContactRequests(managerId, walletId, maxPages ?? null));
}

/**
 * The identity's incoming, outgoing and established contact ids, from local
 * state.
 * iOS: `ManagedPlatformWallet.managedIdentity(identityId:)` and its
 * `getIncomingContactRequestIds()`, `getSentContactRequestIds()` and
 * `getEstablishedContactIds()`; rejects for an identity the wallet does not
 * hold. Android: `dashpay.contacts(identityId)`; resolves empty lists for it.
 */
export function contactLists(managerId: ManagerId, walletId: WalletId, identityId: IdentityId): Promise<ContactLists> {
  return call(() => NativeDashSdk.contactLists(managerId, walletId, identityId));
}

/**
 * Accepts the incoming request from `senderIdentityId`, replying the way it
 * came: privately, paid from the shielded account `account`, to a private
 * request; with a `contactRequest` otherwise. When the wallet holds no
 * incoming request from that sender, both SDKs return nothing for the lookup
 * and the module rejects with a `bridge` error (code `null`, not retryable)
 * without calling accept. For an identity the wallet does not hold, iOS
 * rejects with the SDK's `wallet` error and Android with that `bridge` error.
 * Resolves with why a reply this call sent carries no shielded address, which
 * `shieldedAddress` can ask for (omitted: `give`).
 * iOS: `managedIdentity(identityId:).getIncomingContactRequest(senderId:)`, then
 * `acceptContactRequestReplyingInKind(walletId:resolver:account:request:shieldedAddress:signer:)`.
 * Android: `dashpay.incomingContactRequest(ourIdentityId, senderId)`, then
 * `acceptContactRequestReplyingInKind(walletId, request, account, shieldedAddress)`.
 */
export function acceptContactRequest(
  managerId: ManagerId,
  walletId: WalletId,
  ourIdentityId: IdentityId,
  senderIdentityId: IdentityId,
  account: number,
  shieldedAddress?: ShieldedAddressChoice,
): Promise<AcceptedContactRequest> {
  return call(
    () => NativeDashSdk.acceptContactRequest(
      managerId,
      walletId,
      ourIdentityId,
      senderIdentityId,
      account,
      shieldedAddress ?? null,
    ) as Promise<AcceptedContactRequest>,
  );
}

/**
 * How `ourIdentityId` and a contact exchanged private requests, and the
 * shielded address the contact asked to be paid at; `null` when neither
 * request was private.
 * iOS: `ManagedIdentity.privateContact(contactId:)`; rejects for an identity
 * the wallet does not hold.
 * Android: `dashpay.privateContact(ourIdentityId, contactId)`; resolves `null` for it.
 */
export function privateContact(
  managerId: ManagerId,
  walletId: WalletId,
  ourIdentityId: IdentityId,
  contactIdentityId: IdentityId,
): Promise<PrivateContactInfo | null> {
  return call(() => NativeDashSdk.privateContact(managerId, walletId, ourIdentityId, contactIdentityId));
}

/**
 * Reserves the next Core address to pay an established contact at and
 * returns it as text. Each call consumes an address for good; call it only
 * once the user has confirmed the payment.
 * iOS: `ManagedPlatformWallet.reserveDashPayPaymentAddress(fromIdentityId:toContactIdentityId:)`.
 * Android: `dashpay.reservePaymentAddress(fromIdentityId, toContactIdentityId, mnemonicResolverHandle)`.
 */
export function reserveContactPaymentAddress(
  managerId: ManagerId,
  walletId: WalletId,
  fromIdentityId: IdentityId,
  toContactIdentityId: IdentityId,
): Promise<string> {
  return call(
    () => NativeDashSdk.reserveContactPaymentAddress(managerId, walletId, fromIdentityId, toContactIdentityId),
  );
}
