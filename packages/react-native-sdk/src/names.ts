/**
 * Names: DPNS names only. Registration, an identity's names and the
 * contested names it is in, the background DPNS sync, giving a name up, the
 * username marketplace, and the DPNS queries. The first two name calls,
 * `resolveName` and `searchNames`, stay in `core.ts`. Contest detail and
 * masternode voting are another module's (`DashSdkVoting`).
 *
 * On iOS a text argument that reaches Rust as a C string (a name, a prefix,
 * a base58 id) is refused when it holds a NUL character (a `bridge` error):
 * the C string would end there, naming something other than what was passed.
 *
 * Every call goes over the native module `DashSdkNames`
 * (`NativeDashSdkNames.ts`); `index.ts` re-exports this file. See "Package
 * layout" in the README for the checklist of a new call.
 *
 * Identifier encodings: the wallet calls take and return hex, as the rest of
 * the package. The query calls (`dpnsGetUsernames`, `dpnsResolve`,
 * `dpnsSearch`, the contested-name queries) take and return identity ids in
 * base58, the string form both SDKs take and give for them (it is the form
 * Rust reads and writes in their JSON); see {@link Base58IdentityId}.
 */
import NativeDashSdkNames from './NativeDashSdkNames';
import { call } from './internal/call';
import type { WalletWriteResult } from './tokens';
import type { Credits, Hex, IdentityId, ManagerId, UInt64String, WalletId } from './types';

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

/** A 32-byte identity id in base58, the string form the DPNS queries of both SDKs take and return. */
export type Base58IdentityId = string;

/** What one DPNS marketplace sync pass over every registered wallet did. */
export interface DpnsSyncSummary {
  /** Wallets whose marketplace sync succeeded in the pass. */
  success: number;
  /** Wallets whose marketplace sync failed; the others still ran. */
  errors: number;
  /**
   * Unix seconds the pass completed. When a pass was already running, none
   * is started and every field is zero (check {@link isDpnsSyncing}).
   */
  syncUnixSeconds: UInt64String;
}

/**
 * Whether a name can be registered, as each SDK reports it. The Swift SDK
 * returns the `available` flag only, so on iOS every other field is `null`.
 * The Kotlin SDK returns Rust's whole answer: on Android `valid` and
 * `message` are always set, and `isContested` and `normalizedLabel` are set
 * for a valid name.
 */
export interface DpnsAvailability {
  /** Rust's `available` flag. */
  available: boolean;
  /** Whether the label has a valid format. `null` on iOS. */
  valid: boolean | null;
  /** Whether registering it starts or joins a masternode vote contest. `null` on iOS and for an invalid label. */
  isContested: boolean | null;
  /** The homograph-safe form Platform stores (`alice` is `a11ce`). `null` on iOS and for an invalid label. */
  normalizedLabel: string | null;
  /** Rust's text for the answer, for display only. `null` on iOS. */
  message: string | null;
}

/** Where a name tracked by the marketplace stands relative to the wallet identity that owned it. */
export type DpnsNameSaleStatus = 'owned' | 'sold' | 'transferred';

/**
 * One DPNS name the SDK stored for an identity it still owns (iOS
 * `PersistentDPNSName`, Android `DpnsNameEntity`). The marketplace fields are
 * meaningful only while `documentId` is set: `null` there means the wallet
 * does not track the name's marketplace state, not that it is unlisted.
 */
export interface StoredDpnsName {
  /** The label as registered, for example `Alice`. */
  label: string;
  /** The homograph-safe form, for example `a11ce`. */
  normalizedLabel: string;
  /** The parent domain, `dash`. */
  parentDomainName: string;
  normalizedParentDomainName: string;
  /** Unix milliseconds when the wallet first saw the name owned by the identity; `"0"` when unknown. */
  acquiredAt: UInt64String;
  /** The DPNS `domain` document id, `null` while no marketplace state is stored. */
  documentId: Hex | null;
  /** The listed price, `null` when the name is not listed or has no marketplace state. */
  priceCredits: Credits | null;
  /** `null` while no marketplace state is stored, and for a stored value this version does not know. */
  saleStatus: DpnsNameSaleStatus | null;
  /** The buyer or recipient of a name that left, as stored; `null` otherwise. */
  counterpartyId: IdentityId | null;
}

/** The contested names an identity is a contender for, after a sync. */
export interface ContestedDpnsNames {
  /** The labels of the contests still open; resolved contests drop out. */
  labels: string[];
  /** What the sync reported (Swift `syncContestedDpnsNames`, Kotlin `refreshedCount`). */
  refreshedCount: number;
}

/** How a name can be given up, as the network's rules allow for it now. */
export interface DpnsNameGiveUpChoices {
  /** The name's `domain` document; pass it to {@link giveUpDpnsName} as `expectedDocumentId`. */
  documentId: Hex;
  /** The name can be deleted: it becomes free and anybody can register it. */
  canDelete: boolean;
  /** The name can be tombstoned: retired for good, nobody can register it again. */
  canTombstone: boolean;
}

/** How a name is given up. */
export type DpnsNameGiveUpMethod = 'delete' | 'tombstone';

/** Arguments of {@link giveUpDpnsName}. */
export interface GiveUpDpnsNameArgs {
  /** The identity that owns the name. */
  ownerIdentityId: IdentityId;
  /** The label or full name. */
  name: string;
  /** The `documentId` {@link dpnsNameGiveUpChoices} returned. Rust refuses when the name's document is another one. */
  expectedDocumentId: Hex;
  method: DpnsNameGiveUpMethod;
}

/** A name given up. */
export interface DpnsNameGivenUp {
  documentId: Hex;
  method: DpnsNameGiveUpMethod;
  /** The tombstone document, for `tombstone`; `null` for `delete`. */
  tombstoneId: Hex | null;
}

/**
 * A DPNS name read from Platform with its marketplace state.
 *
 * The three document times are Unix milliseconds. Where the document carries
 * none, Rust reports 0: iOS returns `null` then (the Swift SDK reads 0 as
 * absent), Android returns `"0"` (the Kotlin SDK keeps the value as it came).
 */
export interface DpnsMarketplaceName {
  /** The DPNS `domain` document id, stable across transfers and purchases. */
  documentId: Hex;
  /** The identity that owns, and may sell, the name. */
  ownerId: IdentityId;
  /** The identity the name resolves to. */
  recordsIdentityId: IdentityId | null;
  label: string;
  normalizedLabel: string;
  /** The listed price; `null` when the name is not for sale, which differs from a price of `"0"`. */
  priceCredits: Credits | null;
  createdAtMs: UInt64String | null;
  updatedAtMs: UInt64String | null;
  transferredAtMs: UInt64String | null;
}

/**
 * One name the wallet's marketplace bookkeeping tracks for one of its
 * identities (no network read). Times as in {@link DpnsMarketplaceName}.
 */
export interface DpnsNameState {
  documentId: Hex;
  /** The wallet identity the row is for: the owner while `owned`, the previous owner otherwise. */
  walletIdentityId: IdentityId;
  label: string;
  normalizedLabel: string;
  /** The last known price; `null` when not listed. */
  priceCredits: Credits | null;
  status: DpnsNameSaleStatus;
  /** The buyer (`sold`) or recipient (`transferred`); `null` while `owned`. */
  counterpartyId: IdentityId | null;
  createdAtMs: UInt64String | null;
  updatedAtMs: UInt64String | null;
  transferredAtMs: UInt64String | null;
  /** Unix milliseconds of the sync pass or confirmed transition that wrote the row. */
  lastSyncedAtMs: UInt64String;
}

/** What happened to a name. */
export type DpnsNameHistoryKind = 'registered' | 'priceSet' | 'purchased' | 'transferred';

/** One event of a name's history. Fields a kind does not have are `null`. */
export interface DpnsNameHistoryEvent {
  kind: DpnsNameHistoryKind;
  /** Unix milliseconds. */
  atMs: UInt64String;
  blockHeight: UInt64String | null;
  /** The price set (`priceSet`) or paid (`purchased`). */
  priceCredits: Credits | null;
  /** The seller (`purchased`) or sender (`transferred`). */
  fromId: IdentityId | null;
  /** The buyer (`purchased`) or recipient (`transferred`). */
  toId: IdentityId | null;
}

/** A name a marketplace sync found newly owned by a wallet identity. */
export interface DpnsNameAdded {
  identityId: IdentityId;
  label: string;
}

/** A name a marketplace sync found gone from a wallet identity. */
export interface DpnsNameDeparted {
  identityId: IdentityId;
  label: string;
  documentId: Hex | null;
  /** How it left, when known. */
  status: DpnsNameSaleStatus | null;
  /** The buyer or recipient, when known. */
  counterpartyId: IdentityId | null;
}

/** A tracked name whose price changed. */
export interface DpnsPriceChange {
  documentId: Hex;
  label: string;
  previousPriceCredits: Credits | null;
  currentPriceCredits: Credits | null;
}

/** What one marketplace sync of a wallet found. */
export interface DpnsMarketplaceSyncSummary {
  /** Names tracked after the pass. */
  tracked: number;
  added: DpnsNameAdded[];
  departed: DpnsNameDeparted[];
  pricesChanged: DpnsPriceChange[];
  /** Unix milliseconds of the pass. */
  syncUnixMs: UInt64String;
}

/** A registered DPNS name, from the DPNS queries. */
export interface DpnsUsername {
  /** The label as registered. */
  label: string;
  normalizedLabel: string;
  /** The label with its domain: `Alice.dash`. */
  fullName: string;
  ownerId: Base58IdentityId;
  /** The identity the name resolves to, when the document records one. */
  recordsIdentityId: Base58IdentityId | null;
}

/** The block that finalized a contest. */
export interface DpnsContestBlockInfo {
  height: UInt64String;
  coreHeight: number;
  /** Unix milliseconds. */
  timeMs: UInt64String;
}

/** One contender of a contest. */
export interface DpnsContender {
  identifier: Base58IdentityId;
  /** Rust's debug text of the contender's votes, kept as Rust gives it. */
  votes: string;
  /** The contender's tally, when Rust read it. */
  voteCount: number | null;
}

/** The vote state of a contested name. */
export interface DpnsContestedVoteState {
  /**
   * Once the contest ended: the winner's id, `"LOCKED"` when the name was
   * locked, or `null` when it ended with no winner. `null` too while the
   * contest runs; `blockInfo` tells the two apart.
   */
  winner: string | null;
  /** The block that finalized the contest; `null` while it runs. */
  blockInfo: DpnsContestBlockInfo | null;
  contenders: DpnsContender[];
  abstainVotes: number | null;
  lockVotes: number | null;
}

/** A masternode that voted for a contestant. */
export interface DpnsContestedVoter {
  voterId: Base58IdentityId;
}

// ---------------------------------------------------------------------------
// Background DPNS sync
// ---------------------------------------------------------------------------

/**
 * Starts the recurring DPNS marketplace sync of every loaded wallet, with the
 * SDK's interval (see {@link setDpnsSyncInterval}). Neither SDK starts it by
 * itself. Starting it twice is a no-op. `startDpnsSync()` in both SDKs.
 */
export function startDpnsSync(managerId: ManagerId): Promise<void> {
  return call(() => NativeDashSdkNames.startDpnsSync(managerId));
}

/** Stops the recurring DPNS sync; a pass already running ends by itself. `stopDpnsSync()` in both SDKs. */
export function stopDpnsSync(managerId: ManagerId): Promise<void> {
  return call(() => NativeDashSdkNames.stopDpnsSync(managerId));
}

/** Whether the recurring DPNS sync is running. `isDpnsSyncRunning()` in both SDKs. */
export function isDpnsSyncRunning(managerId: ManagerId): Promise<boolean> {
  return call(() => NativeDashSdkNames.isDpnsSyncRunning(managerId));
}

/** Whether a DPNS sync pass is in flight now. `isDpnsSyncing()` in both SDKs. */
export function isDpnsSyncing(managerId: ManagerId): Promise<boolean> {
  return call(() => NativeDashSdkNames.isDpnsSyncing(managerId));
}

/**
 * Sets the seconds between DPNS sync passes, from the next pass on. The
 * Kotlin SDK refuses `"0"` itself (a `bridge` error); on iOS Rust raises it
 * to 1. iOS: `setDpnsSyncInterval(seconds:)`. Android: `setDpnsSyncInterval(seconds)`.
 */
export function setDpnsSyncInterval(managerId: ManagerId, seconds: UInt64String): Promise<void> {
  return call(() => NativeDashSdkNames.setDpnsSyncInterval(managerId, seconds));
}

/** Runs one DPNS sync pass over every loaded wallet now and resolves when it ends. `dpnsSyncNow()` in both SDKs. */
export function dpnsSyncNow(managerId: ManagerId): Promise<DpnsSyncSummary> {
  return call(() => NativeDashSdkNames.dpnsSyncNow(managerId));
}

/**
 * Unix seconds of the last completed DPNS sync pass, `"0"` when none has
 * completed. One value per manager. `dpnsLastSyncUnixSeconds()` in both SDKs.
 */
export function dpnsLastSyncUnixSeconds(managerId: ManagerId): Promise<UInt64String> {
  return call(() => NativeDashSdkNames.dpnsLastSyncUnixSeconds(managerId));
}

// ---------------------------------------------------------------------------
// Registration
// ---------------------------------------------------------------------------

/**
 * Whether `name` can be registered, read from the network. See
 * {@link DpnsAvailability} for what each platform reports.
 * iOS: `SDK.dpnsCheckAvailability(name:)`. Android: `Sdk.dpns.checkAvailability(label)`.
 */
export function dpnsCheckAvailability(managerId: ManagerId, name: string): Promise<DpnsAvailability> {
  return call(() => NativeDashSdkNames.dpnsCheckAvailability(managerId, name) as Promise<DpnsAvailability>);
}

/**
 * The fund, in credits, registering `name` pays now to join its contest, or
 * `null` when the name joins no contest. Pass it to {@link registerDpnsName}
 * as `maxContestFund` to pay no more than the figure shown; the contest can
 * grow before the registration is signed.
 *
 * iOS: `SDK.dpnsContestFundToJoin(name:)`. Android: `Sdk.dpns.contestFundToJoin(name)`.
 */
export function dpnsContestFundToJoin(managerId: ManagerId, name: string): Promise<Credits | null> {
  return call(() => NativeDashSdkNames.dpnsContestFundToJoin(managerId, name));
}

/**
 * Registers `name` for one of the wallet's identities (preorder, then the
 * domain document) and returns the full name, for example `alice.dash`. A
 * contested name starts or joins a masternode vote contest instead of being
 * owned at once.
 *
 * `maxContestFund` is the most the identity pays into the contest a
 * contested name joins; omitted, the SDK states the current fund, read just
 * before signing. A name that joins no contest ignores it. `"0"` is refused
 * (a `bridge` error): both SDKs pass 0 to Rust for no cap, so it would pay
 * the current fund rather than nothing.
 *
 * iOS: `ManagedPlatformWallet.registerDpnsName(identityId:name:signer:maxContestFund:)`
 * with the manager's `KeychainSigner`. Android:
 * `identityRegistration.registerDpnsName(walletHandle, identityId, label, signerHandle, maxContestFund)`.
 */
export function registerDpnsName(
  managerId: ManagerId,
  walletId: WalletId,
  identityId: IdentityId,
  name: string,
  maxContestFund?: Credits,
): Promise<string> {
  return call(
    () => NativeDashSdkNames.registerDpnsName(managerId, walletId, identityId, name, maxContestFund ?? null),
  );
}

/**
 * {@link registerDpnsName}, returning the full name with the evidence of the
 * registration's waits. A registration sends up to three transitions, and
 * its evidence lists them in the order they were sent:
 * `dpns_expiring_preorder_delete`, only when a pending preorder about to
 * expire was deleted first; `dpns_preorder`; and `dpns_domain`. Find a step
 * by its name, never by its position.
 *
 * The preorder step is `absent` with `earlierResultAdopted` when a pending
 * preorder an earlier registration left was revealed again: this call sent
 * no preorder and waited for none. Every other step is `waited`.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see `WalletWriteEvidenceResult`), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `ManagedPlatformWallet.registerDpnsNameWithWaitResult`. Android:
 * `identityRegistration.registerDpnsNameWithWaitResult`.
 */
export function registerDpnsNameWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  identityId: IdentityId,
  name: string,
  maxContestFund?: Credits,
): Promise<WalletWriteResult<string>> {
  return call(
    () => NativeDashSdkNames.registerDpnsNameWithWaitResult(
        managerId,
        walletId,
        identityId,
        name,
        maxContestFund ?? null,
      ) as Promise<WalletWriteResult<string>>,
  );
}

// ---------------------------------------------------------------------------
// An identity's names
// ---------------------------------------------------------------------------

/**
 * The DPNS names the SDK has stored for an identity that still owns them, in
 * no particular order; empty when none are stored. A local read: the SDK
 * stores names when it registers one that joins no contest, refreshes the
 * identity or syncs the marketplace, and with {@link syncDpnsNames}. A
 * contested name is listed once the identity has won it and its names are
 * synced; until then {@link contestedDpnsNames} lists it. Both stores are
 * shared by the managers of every network; each SDK's query returns only the
 * rows of the manager's network.
 * iOS: the identity's `PersistentDPNSName` rows (`PersistentDPNSName.predicate(identityId:network:)`).
 * Android: `DashDatabase.dpnsNameDao().observeByIdentity(identityId, networkRaw)`, its current value.
 */
export function identityDpnsNames(managerId: ManagerId, identityId: IdentityId): Promise<StoredDpnsName[]> {
  return call(() => NativeDashSdkNames.identityDpnsNames(managerId, identityId) as Promise<StoredDpnsName[]>);
}

/**
 * Reads the names an identity of the wallet owns from Platform into the
 * wallet's state and its store, and returns how many were new. Read them
 * with {@link identityDpnsNames}.
 *
 * iOS: `ManagedPlatformWallet.syncDpnsNames(identityId:)`.
 * Android: `ManagedPlatformWallet.syncDpnsNames(identityId)`.
 */
export function syncDpnsNames(managerId: ManagerId, walletId: WalletId, identityId: IdentityId): Promise<number> {
  return call(() => NativeDashSdkNames.syncDpnsNames(managerId, walletId, identityId));
}

/**
 * Syncs the contests an identity of the wallet is a contender in from
 * Platform, then returns the labels of those still open. Android keeps
 * them in memory only, so after a restart sync again.
 *
 * iOS: `ManagedPlatformWallet.syncContestedDpnsNames(identityId:)`, then
 * `managedIdentity(identityId:).getContestedDpnsNames()`. Android:
 * `identityRegistration.contestedDpnsNames(walletHandle, identityId)`.
 */
export function contestedDpnsNames(
  managerId: ManagerId,
  walletId: WalletId,
  identityId: IdentityId,
): Promise<ContestedDpnsNames> {
  return call(() => NativeDashSdkNames.contestedDpnsNames(managerId, walletId, identityId));
}

// ---------------------------------------------------------------------------
// Giving a name up
// ---------------------------------------------------------------------------

/**
 * How the network allows a name of `ownerIdentityId` to be given up now (a
 * contested name can only be tombstoned, for example). Before protocol
 * version 15 the SDK rejects: no name can be given up there.
 * iOS: `ManagedPlatformWallet.dpnsNameGiveUpChoices(ownerIdentityId:name:)`.
 * Android: `dpnsMarketplace.giveUpChoices(walletHandle, ownerIdentityId, name)`.
 */
export function dpnsNameGiveUpChoices(
  managerId: ManagerId,
  walletId: WalletId,
  ownerIdentityId: IdentityId,
  name: string,
): Promise<DpnsNameGiveUpChoices> {
  return call(() => NativeDashSdkNames.dpnsNameGiveUpChoices(managerId, walletId, ownerIdentityId, name));
}

/**
 * Gives a name up, by deleting it (anybody can register it again) or by
 * tombstoning it (nobody can, ever). Neither can be undone. Rust reads the
 * name again before signing and refuses when it changed. A rejection with
 * `delivery: 'maybeSent'` means it may still take effect: do not send it
 * again.
 * iOS: `ManagedPlatformWallet.giveUpDpnsName(ownerIdentityId:name:expectedDocumentId:method:signer:)`.
 * Android: `dpnsMarketplace.giveUpName(walletHandle, ownerIdentityId, name, expectedDocumentId, method, signerHandle)`.
 */
export function giveUpDpnsName(
  managerId: ManagerId,
  walletId: WalletId,
  args: GiveUpDpnsNameArgs,
): Promise<DpnsNameGivenUp> {
  return call(() => NativeDashSdkNames.giveUpDpnsName(managerId, walletId, args) as Promise<DpnsNameGivenUp>);
}

/**
 * {@link giveUpDpnsName}, returning what was given up with the evidence of
 * the write's wait: one step, always `waited`, `dpns_name_delete` for
 * `method: 'delete'` and `dpns_name_tombstone` for `'tombstone'`.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see `WalletWriteEvidenceResult`), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `ManagedPlatformWallet.giveUpDpnsNameWithWaitResult`. Android:
 * `dpnsMarketplace.giveUpNameWithWaitResult`.
 */
export function giveUpDpnsNameWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  args: GiveUpDpnsNameArgs,
): Promise<WalletWriteResult<DpnsNameGivenUp>> {
  return call(
    () => NativeDashSdkNames.giveUpDpnsNameWithWaitResult(
        managerId,
        walletId,
        args,
      ) as Promise<WalletWriteResult<DpnsNameGivenUp>>,
  );
}

/**
 * Whether giving up `givenUpName` should clear the host's main-name choice
 * `mainName` (`null` when it has none): Rust compares the two as Platform
 * does. The main name is the host's own setting; neither SDK stores it for
 * the host.
 *
 * iOS: `ManagedPlatformWallet.giveUpClearsMainName(mainName:givenUpName:)`,
 * which needs no wallet; the manager id must still name an open manager.
 * Android: `dpnsMarketplace.giveUpClearsMainName(mainName, givenUpName)`; the
 * manager id names the manager whose marketplace object is used. Both call
 * Rust's `give_up_clears_main_dpns_name`.
 */
export function dpnsGiveUpClearsMainName(
  managerId: ManagerId,
  mainName: string | null,
  givenUpName: string,
): Promise<boolean> {
  return call(() => NativeDashSdkNames.dpnsGiveUpClearsMainName(managerId, mainName, givenUpName));
}

// ---------------------------------------------------------------------------
// Marketplace
// ---------------------------------------------------------------------------

/**
 * The names the wallet's marketplace bookkeeping tracks, for one identity or
 * (omitted) for all of the wallet's, names that left included. A local
 * read; {@link syncDpnsMarketplace} refreshes it.
 * iOS: `ManagedPlatformWallet.myDpnsMarketplaceNames(identityId:)`.
 * Android: `dpnsMarketplace.myNames(walletHandle, identityId)`.
 */
export function myDpnsMarketplaceNames(
  managerId: ManagerId,
  walletId: WalletId,
  identityId?: IdentityId,
): Promise<DpnsNameState[]> {
  return call(
    () => NativeDashSdkNames.myDpnsMarketplaceNames(managerId, walletId, identityId ?? null) as Promise<
      DpnsNameState[]
    >,
  );
}

/**
 * Names on Platform starting with `prefix` (empty browses all), with their
 * marketplace state. `limit` omitted or `0` takes the SDK's default page
 * size; `startAfter` is the `documentId` of the last name of the previous
 * page.
 * iOS: `ManagedPlatformWallet.searchDpnsMarketplace(prefix:limit:startAfter:)`.
 * Android: `dpnsMarketplace.search(walletHandle, prefix, limit, startAfter)`.
 */
export function searchDpnsMarketplace(
  managerId: ManagerId,
  walletId: WalletId,
  prefix: string,
  limit?: number,
  startAfter?: Hex,
): Promise<DpnsMarketplaceName[]> {
  return call(
    () => NativeDashSdkNames.searchDpnsMarketplace(managerId, walletId, prefix, limit ?? null, startAfter ?? null),
  );
}

/**
 * One name's marketplace state read from Platform, or `null` when the name is
 * not registered.
 * iOS: `ManagedPlatformWallet.dpnsMarketplaceNameState(name:)`.
 * Android: `dpnsMarketplace.nameState(walletHandle, name)`.
 */
export function dpnsMarketplaceNameState(
  managerId: ManagerId,
  walletId: WalletId,
  name: string,
): Promise<DpnsMarketplaceName | null> {
  return call(() => NativeDashSdkNames.dpnsMarketplaceNameState(managerId, walletId, name));
}

/**
 * A name's history (registration, prices, purchases, transfers), read from
 * Platform.
 * iOS: `ManagedPlatformWallet.dpnsNameHistory(name:)`.
 * Android: `dpnsMarketplace.history(walletHandle, name)`.
 */
export function dpnsNameHistory(
  managerId: ManagerId,
  walletId: WalletId,
  name: string,
): Promise<DpnsNameHistoryEvent[]> {
  return call(
    () => NativeDashSdkNames.dpnsNameHistory(managerId, walletId, name) as Promise<DpnsNameHistoryEvent[]>,
  );
}

/**
 * Lists a name of `ownerIdentityId` for sale at `priceCredits`, or changes its
 * price, and returns its state after the change. A rejection with
 * `delivery: 'maybeSent'` means the change may still take effect.
 * iOS: `ManagedPlatformWallet.setDpnsNamePrice(ownerIdentityId:name:priceCredits:signer:)`.
 * Android: `dpnsMarketplace.setPrice(walletHandle, ownerIdentityId, name, priceCredits, signerHandle)`.
 */
export function setDpnsNamePrice(
  managerId: ManagerId,
  walletId: WalletId,
  ownerIdentityId: IdentityId,
  name: string,
  priceCredits: Credits,
): Promise<DpnsMarketplaceName> {
  return call(
    () => NativeDashSdkNames.setDpnsNamePrice(managerId, walletId, ownerIdentityId, name, priceCredits),
  );
}

/**
 * {@link setDpnsNamePrice}, returning the name's state with the evidence of
 * the write's wait: one `waited` step, `document_set_price` (a name is a
 * document).
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see `WalletWriteEvidenceResult`), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `ManagedPlatformWallet.setDpnsNamePriceWithWaitResult`. Android:
 * `dpnsMarketplace.setPriceWithWaitResult`.
 */
export function setDpnsNamePriceWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  ownerIdentityId: IdentityId,
  name: string,
  priceCredits: Credits,
): Promise<WalletWriteResult<DpnsMarketplaceName>> {
  return call(
    () => NativeDashSdkNames.setDpnsNamePriceWithWaitResult(
        managerId,
        walletId,
        ownerIdentityId,
        name,
        priceCredits,
      ) as Promise<WalletWriteResult<DpnsMarketplaceName>>,
  );
}

/**
 * Takes a name of `ownerIdentityId` off sale, keeping it, and returns its
 * state.
 * iOS: `ManagedPlatformWallet.delistDpnsName(ownerIdentityId:name:signer:)`.
 * Android: `dpnsMarketplace.delist(walletHandle, ownerIdentityId, name, signerHandle)`.
 */
export function delistDpnsName(
  managerId: ManagerId,
  walletId: WalletId,
  ownerIdentityId: IdentityId,
  name: string,
): Promise<DpnsMarketplaceName> {
  return call(() => NativeDashSdkNames.delistDpnsName(managerId, walletId, ownerIdentityId, name));
}

/**
 * {@link delistDpnsName}, returning the name's state with the evidence of
 * the write's wait: one `waited` step, `document_transfer` (a delist is a
 * transfer to the owner itself).
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see `WalletWriteEvidenceResult`), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `ManagedPlatformWallet.delistDpnsNameWithWaitResult`. Android:
 * `dpnsMarketplace.delistWithWaitResult`.
 */
export function delistDpnsNameWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  ownerIdentityId: IdentityId,
  name: string,
): Promise<WalletWriteResult<DpnsMarketplaceName>> {
  return call(
    () => NativeDashSdkNames.delistDpnsNameWithWaitResult(
        managerId,
        walletId,
        ownerIdentityId,
        name,
      ) as Promise<WalletWriteResult<DpnsMarketplaceName>>,
  );
}

/**
 * Gives a name of `ownerIdentityId` to `recipientIdentityId`, with no payment,
 * and returns its state. It cannot be taken back.
 * iOS: `ManagedPlatformWallet.transferDpnsName(ownerIdentityId:name:recipientId:signer:)`.
 * Android: `dpnsMarketplace.transfer(walletHandle, ownerIdentityId, name, recipientIdentityId, signerHandle)`.
 */
export function transferDpnsName(
  managerId: ManagerId,
  walletId: WalletId,
  ownerIdentityId: IdentityId,
  name: string,
  recipientIdentityId: IdentityId,
): Promise<DpnsMarketplaceName> {
  return call(
    () => NativeDashSdkNames.transferDpnsName(managerId, walletId, ownerIdentityId, name, recipientIdentityId),
  );
}

/**
 * {@link transferDpnsName}, returning the name's state with the evidence of
 * the write's wait: one `waited` step, `document_transfer`.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see `WalletWriteEvidenceResult`), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `ManagedPlatformWallet.transferDpnsNameWithWaitResult`. Android:
 * `dpnsMarketplace.transferWithWaitResult`.
 */
export function transferDpnsNameWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  ownerIdentityId: IdentityId,
  name: string,
  recipientIdentityId: IdentityId,
): Promise<WalletWriteResult<DpnsMarketplaceName>> {
  return call(
    () => NativeDashSdkNames.transferDpnsNameWithWaitResult(
        managerId,
        walletId,
        ownerIdentityId,
        name,
        recipientIdentityId,
      ) as Promise<WalletWriteResult<DpnsMarketplaceName>>,
  );
}

/**
 * Buys a listed name for `purchaserIdentityId` at `expectedPriceCredits` and
 * returns its state. If the seller changed the price, the purchase fails
 * without executing.
 * iOS: `ManagedPlatformWallet.purchaseDpnsName(purchaserIdentityId:name:expectedPriceCredits:signer:)`.
 * Android: `dpnsMarketplace.purchase(walletHandle, purchaserIdentityId, name, expectedPriceCredits, signerHandle)`.
 */
export function purchaseDpnsName(
  managerId: ManagerId,
  walletId: WalletId,
  purchaserIdentityId: IdentityId,
  name: string,
  expectedPriceCredits: Credits,
): Promise<DpnsMarketplaceName> {
  return call(
    () => NativeDashSdkNames.purchaseDpnsName(managerId, walletId, purchaserIdentityId, name, expectedPriceCredits),
  );
}

/**
 * {@link purchaseDpnsName}, returning the name's state with the evidence of
 * the write's wait: one `waited` step, `document_purchase`.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see `WalletWriteEvidenceResult`), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `ManagedPlatformWallet.purchaseDpnsNameWithWaitResult`. Android:
 * `dpnsMarketplace.purchaseWithWaitResult`.
 */
export function purchaseDpnsNameWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  purchaserIdentityId: IdentityId,
  name: string,
  expectedPriceCredits: Credits,
): Promise<WalletWriteResult<DpnsMarketplaceName>> {
  return call(
    () => NativeDashSdkNames.purchaseDpnsNameWithWaitResult(
        managerId,
        walletId,
        purchaserIdentityId,
        name,
        expectedPriceCredits,
      ) as Promise<WalletWriteResult<DpnsMarketplaceName>>,
  );
}

/**
 * Re-reads the wallet's tracked names from Platform and returns what changed
 * (names added, names that left, prices).
 * iOS: `ManagedPlatformWallet.syncDpnsMarketplace()`.
 * Android: `dpnsMarketplace.sync(walletHandle)`.
 */
export function syncDpnsMarketplace(managerId: ManagerId, walletId: WalletId): Promise<DpnsMarketplaceSyncSummary> {
  return call(
    () => NativeDashSdkNames.syncDpnsMarketplace(managerId, walletId) as Promise<DpnsMarketplaceSyncSummary>,
  );
}

// ---------------------------------------------------------------------------
// Queries
// ---------------------------------------------------------------------------

/**
 * The names an identity owns or that point at it, read from Platform.
 * `identityId` is base58. `limit` omitted takes the SDK's default (10).
 * iOS: `SDK.dpnsGetUsername(identityId:limit:)`. Android: `Sdk.dpns.usernames(identityId, limit)`.
 */
export function dpnsGetUsernames(
  managerId: ManagerId,
  identityId: Base58IdentityId,
  limit?: number,
): Promise<DpnsUsername[]> {
  return call(() => NativeDashSdkNames.dpnsGetUsernames(managerId, identityId, limit ?? null));
}

/**
 * The identity `name` resolves to, in base58. Rejects when the name is not
 * registered (an `sdk` error).
 * iOS: `SDK.dpnsResolve(name:)`, whose hex result is returned in base58.
 * Android: `Sdk.dpns.resolve(name)`, the `identityId` of its result.
 */
export function dpnsResolve(managerId: ManagerId, name: string): Promise<Base58IdentityId> {
  return call(() => NativeDashSdkNames.dpnsResolve(managerId, name));
}

/**
 * Registered names starting with `prefix`, read from Platform. `limit`
 * omitted takes the SDK's default (10). Unlike {@link searchNames}, needs no
 * wallet.
 * iOS: `SDK.dpnsSearch(prefix:limit:)`. Android: `Sdk.dpns.search(prefix, limit)`.
 */
export function dpnsSearch(managerId: ManagerId, prefix: string, limit?: number): Promise<DpnsUsername[]> {
  return call(() => NativeDashSdkNames.dpnsSearch(managerId, prefix, limit ?? null));
}

/**
 * The normalized labels that have a contest on record, in ascending order,
 * at most `limit` (`0`: all), after the label `startAfter` when given.
 *
 * iOS: `SDK.dpnsGetAllContestedUsernames(limit:startAfter:)`.
 * Android: `Sdk.dpns.allContestedUsernames(limit, startAfter)`.
 */
export function dpnsGetAllContestedUsernames(
  managerId: ManagerId,
  limit: number,
  startAfter?: string,
): Promise<string[]> {
  return call(() => NativeDashSdkNames.dpnsGetAllContestedUsernames(managerId, limit, startAfter ?? null));
}

/**
 * The vote state of the contest for `name` (a label or full name, any case).
 * `limit` is the most contenders returned, `0` all; omitted, the SDK's
 * default (100).
 *
 * iOS: `SDK.dpnsGetContestedVoteState(name:limit:)`.
 * Android: `Sdk.dpns.contestedVoteState(name, limit)`, its JSON.
 */
export function dpnsGetContestedVoteState(
  managerId: ManagerId,
  name: string,
  limit?: number,
): Promise<DpnsContestedVoteState> {
  return call(() => NativeDashSdkNames.dpnsGetContestedVoteState(managerId, name, limit ?? null));
}

/**
 * The masternodes that voted for `contestantId` (base58) in the live contest
 * for `name`. `limit` omitted or `0` returns every voter. A contest that has
 * ended is refused (its live votes are gone).
 *
 * iOS: `SDK.dpnsGetContestedVotersForIdentity(name:contestantId:limit:)`.
 * Android: `Sdk.dpns.contestedVotersForIdentity(name, contestantId, limit)`, its JSON.
 */
export function dpnsGetContestedVotersForIdentity(
  managerId: ManagerId,
  name: string,
  contestantId: Base58IdentityId,
  limit?: number,
): Promise<DpnsContestedVoter[]> {
  return call(
    () => NativeDashSdkNames.dpnsGetContestedVotersForIdentity(managerId, name, contestantId, limit ?? null),
  );
}
