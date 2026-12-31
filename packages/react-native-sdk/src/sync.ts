/**
 * Sync: Core SPV sync and Platform sync status: starting and stopping the
 * sync loops, their progress and its events (the Sync tab of the reference
 * apps), the state transition watch that wakes them, the DAPI address ban
 * list, the masternodes a wallet owns, and the masternodes a user follows
 * without a wallet that owns them (tracked masternodes).
 *
 * The calls go over the native module `DashSdkSync`
 * (`NativeDashSdkSync.ts`). The calls that start, stop and run the shielded
 * and DashPay syncs (`startShieldedSync`, `syncShieldedNow`,
 * `startDashPaySync`, `dashPaySyncNow`, ...) stay in `core.ts`; this file
 * adds their status reads.
 *
 * Events. `DashSdkSync` sends the {@link SyncEvent}s to {@link addListener}
 * for a manager from the first call of this file that names that manager
 * (any call: {@link isSpvRunning} is enough), until the manager closes. A
 * manager this file was never called for sends none: its SPV client and its
 * Platform address sync can only be started from here, so a host that starts
 * them through this package gets their events. As with the other events, a
 * subscription replays nothing: read the current state with
 * {@link spvSyncProgress}, {@link spvTipUnixSeconds} or
 * {@link lastPlatformAddressSyncUnixSeconds}.
 *
 * Core block heights are numbers (the SDKs hold them in 32 bits); Platform
 * heights, timestamps and credits are decimal strings.
 */
import NativeDashSdkSync from './NativeDashSdkSync';
import { call } from './internal/call';
import { registerEmitter } from './internal/events';
import { withSearchesStopped } from './internal/post-quantum-discovery';
import type { WalletWriteResult } from './tokens';
import type {
  Credits,
  Hex,
  ManagerId,
  Txid,
  UInt64String,
  WalletId,
} from './types';

registerEmitter((handler) => NativeDashSdkSync.onEvent(handler));

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

/**
 * Options for {@link startSpv}: `PlatformSpvStartConfig` on iOS, the
 * arguments of `startSpv` on Android. The manager's network is used, and on a
 * devnet the name the manager was opened with.
 *
 * On iOS a string here that contains a NUL character is refused with a
 * `bridge` error: the Swift SDK passes these to Rust as C strings, which end
 * at the first NUL.
 */
export interface StartSpvConfig {
  /**
   * The folder the SPV client stores headers, filters and its state in.
   * Required by both SDKs; the SPV client creates what is missing in it. The
   * reference apps use `<Documents>/SPV/<network>` on iOS and
   * `<filesDir>/spv/<network>` on Android.
   */
  dataDir: string;
  /**
   * `host:port` peers to connect to. Empty: the network's own seeds. A devnet
   * has none, so there the active masternodes its quorum service lists are
   * used, and the call rejects with a `bridge` error when it lists none, or
   * when {@link stopSpv} is called while they are looked up.
   */
  peers: string[];
  /**
   * Whether to connect to `peers` only. Both reference apps pass `true`
   * exactly when `peers` is not empty. `true` with no peers connects to
   * nothing, on a devnet too.
   */
  restrictToConfiguredPeers: boolean;
  /** The user agent the client announces. Omitted: the SDK's own. */
  userAgent?: string;
  /** The Core block height to start syncing from. Omitted: the SDK's default, 0. */
  startFromHeight?: number;
}

/**
 * A phase of the SPV sync, as `dash-spv` names it.
 *
 * - `waitForEvents`: idle, or not started (also what both SDKs report for a
 *   state value they do not know).
 * - `waitingForConnections`: waiting for peers.
 * - `syncing`, `synced`, `error`.
 */
export type SpvSyncState = 'waitForEvents' | 'waitingForConnections' | 'syncing' | 'synced' | 'error';

/** The progress of one part of the SPV sync. */
export interface SpvSubProgress {
  state: SpvSyncState;
  /** The Core block height reached. */
  currentHeight: number;
  /** The Core block height to reach. */
  targetHeight: number;
  /** From 0 to 1. */
  percentage: number;
}

/**
 * The SPV sync's progress. A part is `null` until the SPV client reports it,
 * and all four are `null` while the client is not running.
 */
export interface SpvSyncProgress {
  overallState: SpvSyncState;
  /** From 0 to 1. */
  overallPercentage: number;
  headers: SpvSubProgress | null;
  filterHeaders: SpvSubProgress | null;
  filters: SpvSubProgress | null;
  masternodes: SpvSubProgress | null;
}

/** The ban state of one DAPI address. */
export interface AddressBanInfo {
  /** The DAPI node's URI. */
  address: string;
  /** Whether the address is banned now. */
  banned: boolean;
  /** How many times the address has been banned. */
  banCount: number;
  /** When the ban ends, in milliseconds since the Unix epoch; `null` when there is no ban window. */
  bannedUntilMs: UInt64String | null;
  /** Why it was last banned; `null` when no reason was recorded. */
  reason: string | null;
}

/** One wallet's result in a Platform address sync pass. */
export interface PlatformAddressWalletSyncResult {
  walletId: WalletId;
  success: boolean;
  /** Addresses found with a balance. */
  foundCount: number;
  /** Addresses found absent. */
  absentCount: number;
  /** Platform block height of the checkpoint the pass started from. */
  checkpointHeight: UInt64String;
  /** Platform block height the wallet is synced to after the pass. */
  newSyncHeight: UInt64String;
  /** Block time of `newSyncHeight`, in seconds since the Unix epoch. */
  newSyncTimestamp: UInt64String;
  /** The most recent Platform block with a change the pass saw. */
  lastKnownRecentBlock: UInt64String;
  /** Why the wallet's pass failed, when `success` is false. */
  errorMessage: string | null;
}

/** The last Platform address sync pass, as {@link lastPlatformAddressSyncEvent} returns it. */
export interface PlatformAddressSyncEvent {
  /** When the pass ended, in seconds since the Unix epoch. */
  syncUnixSeconds: UInt64String;
  /** The pass's id, as its events carry it (see {@link SyncEvent}). */
  passId: UInt64String;
  walletResults: PlatformAddressWalletSyncResult[];
}

/**
 * Where a {@link Masternode} record comes from: a wallet's provider
 * transactions ({@link masternodes}) or the tracked masternodes
 * ({@link trackedMasternodes}).
 */
export type MasternodeSource = 'wallet' | 'tracked';

/**
 * One masternode, as Rust aggregates it from a wallet's provider
 * transactions or keeps it for a tracked masternode (`PlatformMasternode` in
 * both SDKs). `proTxHash` and the
 * key hashes keep their stored byte order: `proTxHash` is the wire order
 * the voting and withdrawal calls take, and its display (explorer) order,
 * like the masternode's identity id, is the bytes reversed.
 * `collateralTxid` is in display order, as every txid (see {@link Txid}).
 */
export interface Masternode {
  /** 32 bytes, wire order: the registration txid. */
  proTxHash: Hex;
  hasRegistration: boolean;
  registrationHeight: number;
  /** Registration order across both types. */
  orderIndex: number;
  /** 1-based position within its type: "Evonode N" or "Masternode N". */
  typeIndex: number;
  isEvonode: boolean;
  revoked: boolean;
  revocationReason: number;
  /** 0 active, 1 inactive, 2 retired, 3 unknown (no current masternode list). */
  status: number;
  txCount: number;
  collateralTxid: Txid | null;
  collateralVout: number;
  ownerKeyHash: Hex | null;
  votingKeyHash: Hex | null;
  serviceAddress: string | null;
  /** Evonodes only: the Platform HTTP (DAPI) port. */
  platformHTTPPort: number | null;
  ownerAddress: string | null;
  votingAddress: string | null;
  /** 48 bytes: the operator's BLS public key. */
  operatorPublicKey: Hex | null;
  /** 20 bytes, evonodes only. */
  platformNodeId: Hex | null;
  payoutAddress: string | null;
  operatorPseudoAddress: string | null;
  platformNodeAddress: string | null;
  operatorInWallet: boolean;
  operatorAccountType: number;
  operatorKeyIndex: number;
  platformInWallet: boolean;
  platformAccountType: number;
  platformKeyIndex: number;
  /** Whether `platformInWallet` was checked in this read; when false it is not known. */
  platformOwnershipChecked: boolean;
  source: MasternodeSource;
  /** A tracked masternode's label; `null` for the wallet's own. */
  label: string | null;
}

/** The withdrawal keys a wallet holds for a masternode, from {@link masternodeWithdrawalKeys}. */
export interface MasternodeWithdrawalKeys {
  /** The owner key's index when the wallet holds it, `null` otherwise. */
  ownerKeyIndex: number | null;
  /** Whether the wallet holds the payout address key, so the destination may be chosen. */
  transferKeyInWallet: boolean;
  /** The registered payout address, or `null` when it cannot be encoded. */
  payoutAddress: string | null;
  /** Whether a key the wallet holds can sign a withdrawal: the SDK's `canWithdraw`. */
  canWithdraw: boolean;
  /**
   * Whether the destination may differ from the payout address: the SDK's
   * `canChooseDestination`.
   */
  canChooseDestination: boolean;
  /**
   * The key the SDK says a claim should sign with (`preferredSigningKey`):
   * `transfer` when the wallet holds it, else `owner`; `null` when the
   * wallet holds neither.
   */
  preferredSigningKey: MasternodeWithdrawalSigningKey | null;
}

/**
 * Which key signs a masternode withdrawal.
 *
 * - `owner`: the owner key; Platform pays the registered payout address.
 * - `transfer`: the payout address key; any destination.
 */
export type MasternodeWithdrawalSigningKey = 'owner' | 'transfer';

/** Arguments of {@link masternodeWithdraw}. */
export interface MasternodeWithdrawArgs {
  /** The credits to withdraw. */
  amount: Credits;
  signingKey: MasternodeWithdrawalSigningKey;
  /**
   * A Core address of the wallet's network. Only with `transfer`; omitted:
   * the registered payout address. The SDK refuses it with `owner`. One that
   * contains a NUL character is refused with a `bridge` error, as the Swift
   * SDK passes it to Rust as a C string, which ends at the first NUL.
   */
  destinationAddress?: string;
  /** The owner key index the host already knows; the SDK checks it before using it. */
  ownerKeyIndexHint?: number;
}

/**
 * A private key's job on a masternode (`MasternodeKeyRole` in both SDKs).
 *
 * - `owner`: secp256k1; signs ProUpRegTx and is the owner key of the
 *   masternode's Platform identity, so it can sign a withdrawal.
 * - `voting`: secp256k1; governance and contested-resource votes.
 * - `operator`: BLS12-381; signs ProUpServTx.
 * - `platformNode`: ed25519; the Tenderdash node key of an evonode. It
 *   signs nothing a wallet does.
 * - `ownerPayout`: the secp256k1 key of the owner payout address: the
 *   transfer key of the Platform identity, which withdraws owner rewards.
 * - `operatorPayout`: the secp256k1 key of the operator payout address.
 */
export type MasternodeKeyRole =
  | 'owner'
  | 'voting'
  | 'operator'
  | 'platformNode'
  | 'ownerPayout'
  | 'operatorPayout';

/** How {@link locateMasternode} found a masternode; `key` is a private key (see `matchedKeys`). */
export type MasternodeLocatorMatchKind = 'proTxHash' | 'serviceAddress' | 'key';

/**
 * What became of the Platform step of {@link locateMasternode}.
 *
 * - `notNeeded`: the text held no secp256k1 key, so Platform had nothing to add.
 * - `notRequested`: a secp256k1 key was given and `searchPlatform` was off.
 * - `done`: it ran to completion.
 * - `unavailable`: it was tried and failed. The local matches stand, and
 *   the owner and payout roles were not checked;
 *   {@link MasternodeLocateResult.platformError} says why. Both SDKs also
 *   report a value they do not know as this.
 */
export type MasternodePlatformLookup = 'notNeeded' | 'notRequested' | 'done' | 'unavailable';

/**
 * One masternode a locator text names: what the masternode list knows of it
 * and how it was matched (`MasternodeLocateMatch` in both SDKs). Every field
 * is Rust's.
 */
export interface MasternodeLocateMatch {
  /** 32 bytes, wire order, as {@link Masternode.proTxHash}. */
  proTxHash: Hex;
  /** `ip:port` of the Core P2P endpoint; `null` for an entry reachable over Tor or I2P only. */
  serviceAddress: string | null;
  /** Evonodes only: the Platform HTTP (DAPI) port. */
  platformHTTPPort: number | null;
  /** 48 bytes: the operator's BLS public key, as the list serializes it. */
  operatorPublicKey: Hex;
  /** 20 bytes: HASH160 of the voting public key. */
  votingKeyId: Hex;
  /** 20 bytes, evonodes only: the Tenderdash node id. */
  platformNodeId: Hex | null;
  /** `false` when the masternode is PoSe-banned. */
  isValid: boolean;
  isEvonode: boolean;
  matchedBy: MasternodeLocatorMatchKind;
  /**
   * The roles the given key fills on this masternode, in the order of
   * {@link MasternodeKeyRole}; empty unless `matchedBy` is `key`. Usually
   * one; a key used as both owner and voting key gives two.
   */
  matchedKeys: MasternodeKeyRole[];
  /** The loaded wallet this masternode is already one of, or `null`. */
  inWalletId: WalletId | null;
  /** Whether it was tracked already when the search ran. */
  alreadyTracked: boolean;
}

/** What {@link locateMasternode} found. */
export interface MasternodeLocateResult {
  /** In the list's order, one per proTxHash. Empty: nothing on the list answers the text. */
  matches: MasternodeLocateMatch[];
  platformLookup: MasternodePlatformLookup;
  /** The reason when `platformLookup` is `unavailable`, else `null`. */
  platformError: string | null;
}

/**
 * The result of {@link verifyMasternodeKey}. `unverifiable` means the
 * reference for the role is not known (for example the owner key hash of a
 * masternode no loaded wallet owns, before its registration details were
 * fetched): it is not a pass. Both SDKs also report a value they do not know
 * as `unverifiable`.
 */
export type MasternodeKeyVerification = 'matches' | 'doesNotMatch' | 'unverifiable';

/**
 * What a host can do with a masternode given the key roles it holds for it,
 * from {@link masternodeCapabilities}. Rust decides each one.
 */
export interface MasternodeCapabilities {
  /** Withdraw the claimable balance of the masternode's Platform identity. */
  canWithdraw: boolean;
  /** Cast governance and contested-resource votes. */
  canVote: boolean;
  /** Sign ProUpServTx. */
  canUpdateService: boolean;
  /** Prove which Tenderdash node this is; no wallet action uses it. */
  identifiesPlatformNode: boolean;
}

/** Arguments of {@link trackedMasternodeWithdraw}. */
export interface TrackedMasternodeWithdrawArgs {
  /** The tracked masternode: 32 bytes, wire order, as {@link Masternode.proTxHash}. */
  proTxHash: Hex;
  /** The credits to withdraw. */
  amountCredits: Credits;
  /**
   * Whose key `key` is. `owner`: Platform pays the registered payout
   * address. `ownerPayout`: `destinationAddress`, or the payout address
   * without one. Rust refuses every other role.
   */
  role: MasternodeKeyRole;
  /**
   * The private key as the user holds it: WIF or 64 hex characters. A
   * secret used for this one call: never log or store it, and drop every
   * reference to it when the call returns (see
   * {@link trackedMasternodeWithdraw}).
   */
  key: string;
  /**
   * A Core address of the manager's network. Only with `ownerPayout`;
   * omitted: the registered payout address. Rust refuses it with `owner`.
   * On iOS one that contains a NUL character is refused with a `bridge`
   * error, as {@link MasternodeWithdrawArgs.destinationAddress} is.
   */
  destinationAddress?: string;
}

/**
 * An event of `DashSdkSync`, delivered to {@link addListener} (see this
 * file's header for when a manager's events start).
 *
 * - `spvProgress`: the SPV sync's progress changed. iOS: the Swift SDK's
 *   `spvProgress`, which it reads once a second from `openManager` on.
 *   Android: the Kotlin SDK's `spvProgress`, which it reads once a second
 *   from the first {@link startSpv} on, and which it sets to the empty
 *   progress when SPV stops.
 * - `spvTip`: the block time of the SPV client's header tip changed;
 *   `unixSeconds` is `null` when there is none. Read with the progress. On
 *   Android the Kotlin SDK updates its tip only while SPV runs and keeps the
 *   last one when SPV stops, so no `null` follows a stop there: read
 *   {@link spvTipUnixSeconds} after {@link stopSpv}, which gives `null`.
 * - `platformAddressSyncWalletResult`: one wallet's result of a Platform
 *   address sync pass, sent before the pass's `platformAddressSyncCompleted`.
 * - `platformAddressSyncCompleted`: a Platform address sync pass over every
 *   wallet ended. On iOS a pass that ends after
 *   {@link stopPlatformAddressSync} or {@link resetPlatformAddressSyncState}
 *   returned sends neither event, as the Swift SDK drops it; on Android it
 *   does.
 *
 * Both Platform address events carry `passId`, the id of the pass they
 * belong to. Rust numbers a manager's passes from 1 in the order they start
 * (the recurring sync's and {@link syncPlatformAddressNow}'s alike) and
 * never reuses one, a reset included. After
 * {@link resetPlatformAddressSyncState}, an event whose id is below the one
 * {@link syncPlatformAddressNow} resolved comes from a pass that began
 * before the reset: drop it.
 */
export type SyncEvent =
  | ({ type: 'spvProgress'; managerId: ManagerId } & SpvSyncProgress)
  | { type: 'spvTip'; managerId: ManagerId; unixSeconds: UInt64String | null }
  | ({
      type: 'platformAddressSyncWalletResult';
      managerId: ManagerId;
      passId: UInt64String;
    } & PlatformAddressWalletSyncResult)
  | {
      type: 'platformAddressSyncCompleted';
      managerId: ManagerId;
      passId: UInt64String;
      syncUnixSeconds: UInt64String;
      walletCount: number;
    };

declare module './types' {
  interface DashSdkAreaEvents {
    sync: SyncEvent;
  }
}

// ---------------------------------------------------------------------------
// Core SPV
// ---------------------------------------------------------------------------

/**
 * Starts the SPV client, which syncs Core block headers, compact filters and
 * the masternode list. Resolves once the client is built, which can take
 * many seconds the first time a store is opened. Progress arrives as
 * `spvProgress` events and from {@link spvSyncProgress}. Neither SDK starts
 * SPV by itself. On iOS a start while another start or a stop is still
 * running is refused.
 *
 * iOS: `PlatformWalletManager.startSpv(config: PlatformSpvStartConfig(...))`,
 * with the manager's network. Android:
 * `PlatformWalletManager.startSpv(dataDir, peers, userAgent, restrictToConfiguredPeers[, startFromHeight])`.
 */
export function startSpv(managerId: ManagerId, config: StartSpvConfig): Promise<void> {
  return call(() => NativeDashSdkSync.startSpv(managerId, config));
}

/**
 * Stops the SPV client; nothing happens when it is not running. Can take
 * about half a minute while the client finishes its current step.
 * iOS: `await PlatformWalletManager.stopSpv()`, off the main thread.
 * Android: `stopSpv()`.
 */
export function stopSpv(managerId: ManagerId): Promise<void> {
  return call(() => NativeDashSdkSync.stopSpv(managerId));
}

/**
 * Whether the SPV client is running or starting. `false` once its sync has
 * failed, until it is stopped and started again.
 * `isSpvRunning()` in both SDKs.
 */
export function isSpvRunning(managerId: ManagerId): Promise<boolean> {
  return call(() => NativeDashSdkSync.isSpvRunning(managerId));
}

/**
 * The SPV sync's progress now, read from the client.
 * iOS: `PlatformWalletManager.syncProgress()`. Android: `spvSyncProgress()`.
 */
export function spvSyncProgress(managerId: ManagerId): Promise<SpvSyncProgress> {
  return call(() => NativeDashSdkSync.spvSyncProgress(managerId) as Promise<SpvSyncProgress>);
}

/**
 * The block time of the SPV client's header tip, in seconds since the Unix
 * epoch, or `null` when the client is not running or has no header yet. A
 * time that stops moving while SPV runs means Core is not producing blocks.
 *
 * iOS: `PlatformWalletManager.currentSpvTipBlockTime()`, `null` for `nil`.
 * Android: `spvTipUnixSeconds()`, `null` for its 0, which the Kotlin SDK
 * documents as "not running / no headers".
 */
export function spvTipUnixSeconds(managerId: ManagerId): Promise<UInt64String | null> {
  return call(() => NativeDashSdkSync.spvTipUnixSeconds(managerId));
}

/**
 * Deletes everything the SPV client stored: headers, filters and its state.
 * Stop SPV first (both reference apps offer it only while SPV is stopped).
 * iOS refuses it while a start or a stop is running.
 *
 * The wallets keep their scan heights: the next `startSpv` syncs headers,
 * filter headers and the masternode list again, from the checkpoint at or
 * below its `startFromHeight`, or without one below the lowest birth height
 * of the manager's wallets, never lower on mainnet than the height HD
 * wallets began at (on testnet, genesis for 0), and scans no filter again
 * (`rescanSpvFilters` does). Headers download fast, so `spvSyncProgress` can
 * read the tip again a few seconds after the start.
 *
 * iOS: `PlatformWalletManager.clearSpvStorage()`, which the Swift SDK only
 * has as a blocking call on the main actor: the app's main thread waits
 * until the store is deleted (and a running client stopped), as it does in
 * SwiftExampleApp. Android: `clearSpvStorage()`, which the Kotlin SDK runs
 * on an I/O thread.
 */
export function clearSpvStorage(managerId: ManagerId): Promise<void> {
  return call(() => NativeDashSdkSync.clearSpvStorage(managerId));
}

/**
 * Rewinds the wallet's compact-filter scan to `fromHeight`, so filters from
 * there are downloaded and matched again (for addresses added after those
 * blocks were first scanned). It does not scan itself: a running SPV client
 * acts on it at its next step, a stopped one when it starts. A height at or
 * above the wallet's current scan height changes nothing. The rewind is kept
 * in memory only: after the app ends before the scan used it, ask again
 * ({@link resyncWallet} rewinds it durably, to the wallet's birth height).
 * The reference apps rewind every wallet of the network, one call each.
 *
 * iOS: `PlatformWalletManager.spvRescanFilters(walletId:fromHeight:)`.
 * Android: `rescanSpvFilters(walletId, fromHeight)`.
 */
export function rescanSpvFilters(managerId: ManagerId, walletId: WalletId, fromHeight: number): Promise<void> {
  return call(() => NativeDashSdkSync.rescanSpvFilters(managerId, walletId, fromHeight));
}

/**
 * Restarts sync for the wallet: its Core filters from the wallet's birth
 * height, its Platform address balances with a full scan, and the shielded
 * pools from their first note. For a wallet whose synced data is wrong or
 * stuck.
 *
 * Deletes nothing, and the host deletes no stored row either: history, keys,
 * contacts and unresolved payments stay, and the scans correct what is held
 * as they read it again. The shielded pools are scanned once per network, so
 * that scan restarts for the manager's other wallets too; a shielded note can
 * be spent again once the scan reaches it.
 *
 * Starts no recurring sync: a running one starts over on its next pass.
 *
 * iOS: `PlatformWalletManager.resyncWallet(walletId:)`.
 * Android: `resyncWallet(walletId)`.
 */
export function resyncWallet(managerId: ManagerId, walletId: WalletId): Promise<void> {
  return call(() => NativeDashSdkSync.resyncWallet(managerId, walletId));
}

/**
 * The ban state of every DAPI address the SDK knows. An empty list means no
 * address is banned, or the address list is not known yet.
 *
 * iOS: `PlatformWalletManager.addressBanInfo()` (`bannedUntil` in
 * milliseconds). Android: `addressBanInfo()`, its JSON array, with
 * `bannedUntilMs` 0 as `null` and no JSON as an empty list, as the Swift SDK
 * gives them.
 */
export function addressBanInfo(managerId: ManagerId): Promise<AddressBanInfo[]> {
  return call(() => NativeDashSdkSync.addressBanInfo(managerId));
}

// ---------------------------------------------------------------------------
// Platform address sync
// ---------------------------------------------------------------------------

/**
 * Starts the recurring Platform address (balance) sync of every wallet, with
 * the SDK's interval. Each pass sends `platformAddressSyncWalletResult` and
 * `platformAddressSyncCompleted` events.
 * `startPlatformAddressSync()` in both SDKs.
 */
export function startPlatformAddressSync(managerId: ManagerId): Promise<void> {
  return call(() => NativeDashSdkSync.startPlatformAddressSync(managerId));
}

/**
 * Stops the recurring Platform address sync.
 * `stopPlatformAddressSync()` in both SDKs.
 */
export function stopPlatformAddressSync(managerId: ManagerId): Promise<void> {
  return call(() => NativeDashSdkSync.stopPlatformAddressSync(managerId));
}

/**
 * Whether the recurring Platform address sync is running (between passes
 * too). `isPlatformAddressSyncRunning()` in both SDKs.
 */
export function isPlatformAddressSyncRunning(managerId: ManagerId): Promise<boolean> {
  return call(() => NativeDashSdkSync.isPlatformAddressSyncRunning(managerId));
}

/**
 * Whether a Platform address sync pass is running now, from the recurring
 * sync or {@link syncPlatformAddressNow}.
 * `isPlatformAddressSyncing()` in both SDKs.
 */
export function isPlatformAddressSyncing(managerId: ManagerId): Promise<boolean> {
  return call(() => NativeDashSdkSync.isPlatformAddressSyncing(managerId));
}

/**
 * Runs one Platform address sync pass over every wallet now and resolves
 * with its id when it ends: the `passId` its events carry. It neither starts
 * nor stops the recurring sync. When a pass is already running it returns
 * without running another and resolves `"0"`. A wallet whose pass failed
 * does not reject the call: its result event says so.
 * `syncPlatformAddressNow()` in both SDKs.
 */
export function syncPlatformAddressNow(managerId: ManagerId): Promise<UInt64String> {
  return call(() => NativeDashSdkSync.syncPlatformAddressNow(managerId));
}

/**
 * Resets the Platform address sync, so the next pass syncs every wallet from
 * the start: stops the recurring sync and leaves it stopped, and drops each
 * wallet's balances and the sync's position held in memory. It changes no
 * stored balance row: both SDKs leave that to the host, and this package
 * never writes the SDKs' stores. So a balance read from the stored rows shows
 * the old value until the next pass rewrites it.
 *
 * Every `discoverPostQuantumAddresses` of the manager called before this
 * settles is ended first, so none writes a balance back after the reset. When
 * one does not end within half a minute the call rejects, and with several
 * wallets the earlier ones may already have been reset. A host that clears
 * its own rows calls this again until it succeeds, and clears them only then.
 * `resetPlatformAddressSyncState()` in both SDKs.
 */
export function resetPlatformAddressSyncState(managerId: ManagerId): Promise<void> {
  return withSearchesStopped(
    managerId,
    () => call(() => NativeDashSdkSync.resetPlatformAddressSyncState(managerId)),
  );
}

/**
 * When the last Platform address sync pass of this manager ended, in seconds
 * since the Unix epoch; `"0"` when none has.
 * `lastPlatformAddressSyncUnixSeconds()` in both SDKs.
 */
export function lastPlatformAddressSyncUnixSeconds(managerId: ManagerId): Promise<UInt64String> {
  return call(() => NativeDashSdkSync.lastPlatformAddressSyncUnixSeconds(managerId));
}

/**
 * The last Platform address sync pass with each wallet's result, or `null`
 * before the first one (and after {@link resetPlatformAddressSyncState}).
 * `lastPlatformAddressSyncEvent` in both SDKs (a `StateFlow` on Android,
 * read for its current value).
 */
export function lastPlatformAddressSyncEvent(managerId: ManagerId): Promise<PlatformAddressSyncEvent | null> {
  return call(() => NativeDashSdkSync.lastPlatformAddressSyncEvent(managerId));
}

// ---------------------------------------------------------------------------
// State transition watch
// ---------------------------------------------------------------------------
//
// The manager's own event subscription (protocol version 16), which Rust
// runs to wake the Platform address and DashPay syncs on a matching
// transition, so their timers are only a backstop while it streams. Rust
// decides what it subscribes to and when it runs; these read and set it.

/**
 * Whether the state transition watch's thread runs. The Platform address
 * and DashPay syncs start it when their loops start.
 * `isStateTransitionWatchRunning()` in both SDKs.
 */
export function isStateTransitionWatchRunning(managerId: ManagerId): Promise<boolean> {
  return call(() => NativeDashSdkSync.isStateTransitionWatchRunning(managerId));
}

/**
 * Whether a working stream covers at least one running sync, whose timer is
 * then only a backstop. `isStateTransitionWatchStreaming()` in both SDKs.
 */
export function isStateTransitionWatchStreaming(managerId: ManagerId): Promise<boolean> {
  return call(() => NativeDashSdkSync.isStateTransitionWatchStreaming(managerId));
}

/**
 * Streams the wallets' Platform addresses too, so the Platform address sync
 * runs on a match and polls only as a backstop; `false` stops it. Off by
 * default on every new manager, so a host that keeps the choice sets it
 * again on each manager it opens.
 *
 * **What it reveals:** the subscription names every address a wallet has
 * derived, used or not, in one request to each node it streams from, for as
 * long as it runs, so those nodes learn which addresses belong together.
 * The Platform address sync on its own reads balances in chunks of the
 * address tree that hide each address among others, and names an address
 * only when it spends from it. Turn this on only where faster balance
 * updates are worth that.
 *
 * A transition that failed is never streamed, though it can still change an
 * address's balance (a failed spend still pays its fee); the backstop pass
 * shows it.
 *
 * iOS: `PlatformWalletManager.setStreamPlatformAddresses(_:)`.
 * Android: `PlatformWalletManager.setStreamPlatformAddresses(enabled)`.
 */
export function setStreamPlatformAddresses(managerId: ManagerId, enabled: boolean): Promise<void> {
  return call(() => NativeDashSdkSync.setStreamPlatformAddresses(managerId, enabled));
}

/**
 * Whether the wallets' Platform addresses are streamed; see
 * {@link setStreamPlatformAddresses}. `streamsPlatformAddresses()` in both
 * SDKs.
 */
export function streamsPlatformAddresses(managerId: ManagerId): Promise<boolean> {
  return call(() => NativeDashSdkSync.streamsPlatformAddresses(managerId));
}

// ---------------------------------------------------------------------------
// DashPay sync status
// ---------------------------------------------------------------------------

/**
 * Whether the recurring DashPay sync ({@link startDashPaySync}) is running.
 * `isDashPaySyncRunning()` in both SDKs.
 */
export function isDashPaySyncRunning(managerId: ManagerId): Promise<boolean> {
  return call(() => NativeDashSdkSync.isDashPaySyncRunning(managerId));
}

/**
 * Whether a DashPay sync pass is running now. `dashPaySyncing` events
 * report the same flag. `isDashPaySyncing()` in both SDKs.
 */
export function isDashPaySyncing(managerId: ManagerId): Promise<boolean> {
  return call(() => NativeDashSdkSync.isDashPaySyncing(managerId));
}

/**
 * When the last DashPay sync pass ended, in seconds since the Unix epoch;
 * `"0"` when none has. `dashPayLastSyncUnixSeconds()` in both SDKs.
 */
export function dashPayLastSyncUnixSeconds(managerId: ManagerId): Promise<UInt64String> {
  return call(() => NativeDashSdkSync.dashPayLastSyncUnixSeconds(managerId));
}

// ---------------------------------------------------------------------------
// Shielded sync status
// ---------------------------------------------------------------------------

/**
 * Whether the recurring shielded sync ({@link startShieldedSync}) is running
 * (between passes too). `isShieldedSyncRunning()` in both SDKs.
 */
export function isShieldedSyncRunning(managerId: ManagerId): Promise<boolean> {
  return call(() => NativeDashSdkSync.isShieldedSyncRunning(managerId));
}

/**
 * Whether a shielded sync pass is running now: what a "syncing" indicator
 * shows. `isShieldedSyncing()` in both SDKs.
 */
export function isShieldedSyncing(managerId: ManagerId): Promise<boolean> {
  return call(() => NativeDashSdkSync.isShieldedSyncing(managerId));
}

/**
 * When the last shielded sync pass ended, in seconds since the Unix epoch;
 * `"0"` when none has.
 * `lastShieldedSyncUnixSeconds()` in both SDKs.
 */
export function lastShieldedSyncUnixSeconds(managerId: ManagerId): Promise<UInt64String> {
  return call(() => NativeDashSdkSync.lastShieldedSyncUnixSeconds(managerId));
}

// ---------------------------------------------------------------------------
// Masternodes
// ---------------------------------------------------------------------------

/**
 * The wallet's masternodes, as Rust aggregates them from its provider
 * transactions, in the SDK's order. Empty when the wallet has none, and also
 * when the wallet's provider records are not loaded yet (for example before
 * SPV has run): neither SDK tells the two apart. A failed read: iOS returns
 * an empty list, Android rejects.
 *
 * iOS: `PlatformWalletManager.masternodes(for:)`.
 * Android: `PlatformWalletManager.masternodes(walletId)`.
 */
export function masternodes(managerId: ManagerId, walletId: WalletId): Promise<Masternode[]> {
  return call(() => NativeDashSdkSync.masternodes(managerId, walletId) as Promise<Masternode[]>);
}

/**
 * Which withdrawal keys the wallet holds for the masternode `proTxHash`
 * (32 bytes, wire order, as {@link masternodes} gives it), its payout
 * address, and the SDK's own reading of them: whether a claim is possible,
 * whether its destination may be chosen, and which key it should sign with.
 * Local; no network and no seed. `ownerKeyIndexHint` is an owner
 * key index the host already knows, which the SDK checks before using it;
 * omitted when not known.
 *
 * iOS: `PlatformWalletManager.masternodeWithdrawalKeys(walletId:proTxHash:ownerKeyIndexHint:)`.
 * Android: `PlatformWalletManager.masternodeWithdrawalKeys(walletId, proTxHash, ownerKeyIndexHint)`.
 */
export function masternodeWithdrawalKeys(
  managerId: ManagerId,
  walletId: WalletId,
  proTxHash: Hex,
  ownerKeyIndexHint?: number,
): Promise<MasternodeWithdrawalKeys> {
  return call(() => NativeDashSdkSync.masternodeWithdrawalKeys(
    managerId,
    walletId,
    proTxHash,
    ownerKeyIndexHint ?? null,
  ) as Promise<MasternodeWithdrawalKeys>);
}

/**
 * Withdraws credits from the masternode's Platform identity to Core, signed
 * with a key of the wallet, and returns the identity's remaining balance.
 * This pays: a rejection whose `delivery` is `maybeSent` (wallet error
 * `masternodeWithdrawalUnconfirmed`) may have executed. Do not withdraw
 * again until the identity's balance has been read again.
 *
 * iOS: `PlatformWalletManager.masternodeWithdraw(walletId:proTxHash:amountCredits:signingKey:destinationAddress:ownerKeyIndexHint:)`,
 * with the Keychain-backed mnemonic resolver.
 * Android: `PlatformWalletManager.masternodeWithdraw(walletId, proTxHash, amountCredits, signingKey, destinationAddress, ownerKeyIndexHint)`,
 * with the manager's mnemonic resolver.
 */
export function masternodeWithdraw(
  managerId: ManagerId,
  walletId: WalletId,
  proTxHash: Hex,
  args: MasternodeWithdrawArgs,
): Promise<Credits> {
  return call(() => NativeDashSdkSync.masternodeWithdraw(managerId, walletId, proTxHash, args));
}

/**
 * {@link masternodeWithdraw}, returning the remaining balance with the
 * evidence of the withdrawal's wait: one `waited` step,
 * `identity_credit_withdrawal`. A masternode withdrawal succeeds only with
 * a result of its wait; without one it rejects as the plain form does
 * (`maybeSent`).
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see `WalletWriteEvidenceResult`), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `PlatformWalletManager.masternodeWithdrawWithWaitResult`. Android:
 * `PlatformWalletManager.masternodeWithdrawWithWaitResult`.
 */
export function masternodeWithdrawWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  proTxHash: Hex,
  args: MasternodeWithdrawArgs,
): Promise<WalletWriteResult<Credits>> {
  return call(
    () => NativeDashSdkSync.masternodeWithdrawWithWaitResult(
        managerId,
        walletId,
        proTxHash,
        args,
      ) as Promise<WalletWriteResult<Credits>>,
  );
}

/**
 * The proTxHashes (32 bytes each, wire order) of the masternodes on the
 * accepted local masternode list that vote with `votingKeyId` (20 bytes,
 * HASH160 of the voting public key). An empty array means no match.
 * Rejects if the list is unavailable or fails SPV's freshness checks,
 * including excessive list lag or an out-of-range tip time. Local only.
 *
 * iOS: `PlatformWalletManager.masternodeProTxHashes(votingKeyId:)`.
 * Android: `PlatformWalletManager.masternodeProTxHashes(votingKeyId)`.
 */
export function masternodeProTxHashes(managerId: ManagerId, votingKeyId: Hex): Promise<Hex[]> {
  return call(() => NativeDashSdkSync.masternodeProTxHashes(managerId, votingKeyId));
}

// ---------------------------------------------------------------------------
// Tracked masternodes
// ---------------------------------------------------------------------------
//
// A tracked masternode is one the user follows without a wallet that owns
// it. Rust reads the locator text, keeps the set, and decides what a key is
// and what it may sign; these calls copy values.
//
// Secrets. `locateMasternode`'s `query` can be a private key, and
// `verifyMasternodeKey` and `trackedMasternodeWithdraw` take one. Neither
// native module logs such a text, puts it in an error message, caches it or
// stores it, and no SDK below does: an owner or payout key is used for the
// one call it is passed to. What happens to the copies:
//
// - JavaScript: a string cannot be zeroed. Keep it in memory only for the
//   one call (never in navigation state, a store, a log or the clipboard)
//   and drop every reference when the call returns.
// - Android: the text crosses React Native as a `java.lang.String`, which
//   cannot be zeroed either. The Kotlin SDK copies it to UTF-8 bytes and
//   zeroes that copy before the call returns, and the JNI layer reads those
//   bytes into a buffer it zeroes after the one C call. The wallet function
//   behind it makes one more copy of the text for the call and does not zero
//   it.
// - iOS: the text crosses React Native as an `NSString` and reaches the
//   wallet function as a C string. The Swift SDK zeroes nothing, and the
//   wallet function's own copy is not zeroed either.
//
// On iOS a text that contains a NUL character is refused with a `bridge`
// error before the SDK call, as the Swift SDK passes it to Rust as a C
// string, which ends at the first NUL; on Android the SDK refuses a key or a
// locator text with one. A refusal never repeats the text.

/**
 * Whether tracked masternodes are still tracked after the app restarts, with
 * the persistence the manager was built on. When `false`, tracking works but
 * ends with the process.
 *
 * The stored set is read back by `loadWallets` (`core.ts`), with or without
 * a stored wallet. Call it on a newly opened manager before tracking,
 * renaming, refreshing or untracking anything: each change stores the whole
 * set the manager holds in place of the stored one.
 *
 * `trackedMasternodesAreDurable` of `PlatformWalletManager` in both SDKs.
 */
export function trackedMasternodesAreDurable(managerId: ManagerId): Promise<boolean> {
  return call(() => NativeDashSdkSync.trackedMasternodesAreDurable(managerId));
}

/**
 * Finds the masternodes `query` names: an IP (`1.2.3.4`, `1.2.3.4:9999`, a
 * DAPI URL), a proTxHash (hex in display order, as explorers print it) or a
 * private key (owner, voting or payout key in WIF or hex, operator BLS key
 * in hex, Tenderdash node key in dashmate's base64 or in hex). For a key
 * each match says which roles it fills. Rust reads the text.
 *
 * `searchPlatform` also asks Platform for the owner and payout roles of a
 * secp256k1 key, potentially over several queries (the results are paged).
 * **That shows a node which key hash the user holds**, so pass `true` only
 * when the user asked for it.
 * `platformLookup` of the result reports that step; the local matches stand
 * either way.
 *
 * `query` may be a private key: hold it like one (see the secrets note
 * above).
 *
 * Rejects with Rust's reason when the text cannot be read (empty, none of
 * the forms, a WIF of another network, a node key whose halves do not
 * match, wallet code 2) or SPV cannot supply a current masternode list
 * (wallet code 46).
 *
 * iOS: `PlatformWalletManager.locateMasternode(_:searchPlatform:)`.
 * Android: `PlatformWalletManager.locateMasternode(query, searchPlatform)`.
 */
export function locateMasternode(
  managerId: ManagerId,
  query: string,
  searchPlatform: boolean,
): Promise<MasternodeLocateResult> {
  return call(() => NativeDashSdkSync.locateMasternode(
    managerId,
    query,
    searchPlatform,
  ) as Promise<MasternodeLocateResult>);
}

/**
 * Tracks the masternode `proTxHash` (32 bytes, wire order, as
 * {@link MasternodeLocateMatch.proTxHash} gives it) independently of any
 * wallet, with an optional label (omitted, `null` or blank: none), and
 * returns its new record (`source` `tracked`). Without a current masternode
 * list, the initial status is unknown and no list entry is saved.
 * {@link refreshTrackedMasternode} learns Platform and registration details.
 * Tracking is local and rejects an already tracked masternode.
 *
 * iOS: `PlatformWalletManager.trackMasternode(proTxHash:label:)`.
 * Android: `PlatformWalletManager.trackMasternode(proTxHash, label)`.
 */
export function trackMasternode(
  managerId: ManagerId,
  proTxHash: Hex,
  label?: string | null,
): Promise<Masternode> {
  return call(() => NativeDashSdkSync.trackMasternode(managerId, proTxHash, label ?? null) as Promise<Masternode>);
}

/**
 * Stops tracking the masternode `proTxHash` (wire order). Resolves whether
 * a record existed. The masternode itself is not changed.
 *
 * iOS: `PlatformWalletManager.untrackMasternode(proTxHash:)`.
 * Android: `PlatformWalletManager.untrackMasternode(proTxHash)`.
 */
export function untrackMasternode(managerId: ManagerId, proTxHash: Hex): Promise<boolean> {
  return call(() => NativeDashSdkSync.untrackMasternode(managerId, proTxHash));
}

/**
 * Renames the tracked masternode `proTxHash` (wire order); `null` or a
 * blank label clears it.
 *
 * iOS: `PlatformWalletManager.setTrackedMasternodeLabel(proTxHash:label:)`.
 * Android: `PlatformWalletManager.setTrackedMasternodeLabel(proTxHash, label)`.
 */
export function setTrackedMasternodeLabel(
  managerId: ManagerId,
  proTxHash: Hex,
  label: string | null,
): Promise<void> {
  return call(() => NativeDashSdkSync.setTrackedMasternodeLabel(managerId, proTxHash, label));
}

/**
 * Every tracked masternode (`source` `tracked`) in tracking order, with the
 * same record shape as {@link masternodes}. Status is unknown when SPV
 * cannot supply a current list. A failed read of the stored records rejects
 * on both platforms. No network request.
 *
 * iOS: `PlatformWalletManager.trackedMasternodes()`.
 * Android: `PlatformWalletManager.trackedMasternodes()`.
 */
export function trackedMasternodes(managerId: ManagerId): Promise<Masternode[]> {
  return call(() => NativeDashSdkSync.trackedMasternodes(managerId) as Promise<Masternode[]>);
}

/**
 * Refreshes everything the wallet layer can learn about the tracked
 * masternode `proTxHash` (wire order) and returns its record: its list
 * entry, its Platform owner and operator identities (the owner and payout
 * key hashes) and, once, its registration transaction (registration height,
 * collateral). Asks the network. What a step learned is kept even when a
 * later step fails and the call rejects: read {@link trackedMasternodes}
 * again then.
 *
 * iOS: `PlatformWalletManager.refreshTrackedMasternode(proTxHash:)`.
 * Android: `PlatformWalletManager.refreshTrackedMasternode(proTxHash)`.
 */
export function refreshTrackedMasternode(managerId: ManagerId, proTxHash: Hex): Promise<Masternode> {
  return call(() => NativeDashSdkSync.refreshTrackedMasternode(managerId, proTxHash) as Promise<Masternode>);
}

/**
 * Checks `key` (a private key as the user holds it) against the `role` key
 * of the masternode `proTxHash` (wire order). Local; no network, and nothing
 * is sent or stored.
 *
 * The reference is the masternode's list entry (voting, operator, platform
 * node) merged with the owning wallet's record (owner, payout) when the
 * masternode is one of a loaded wallet's. `unverifiable` means the reference
 * for the role is not known: it is not a pass. Without a current masternode
 * list, voting, operator and platform node are `unverifiable` for every
 * masternode.
 *
 * Rejects with Rust's reason when `key` is not a key of the role's curve or
 * is a WIF of another network (wallet code 2); when the masternode list, the
 * loaded wallets and the tracked masternodes all lack the masternode (wallet
 * code 98); and, for a masternode neither a wallet nor the tracked
 * masternodes know, when SPV cannot supply a current list (wallet code 46).
 *
 * `key` is a secret: see the secrets note above.
 *
 * iOS: `PlatformWalletManager.verifyMasternodeKey(proTxHash:role:key:)`.
 * Android: `PlatformWalletManager.verifyMasternodeKey(proTxHash, role, key)`.
 */
export function verifyMasternodeKey(
  managerId: ManagerId,
  proTxHash: Hex,
  role: MasternodeKeyRole,
  key: string,
): Promise<MasternodeKeyVerification> {
  return call(() => NativeDashSdkSync.verifyMasternodeKey(
    managerId,
    proTxHash,
    role,
    key,
  ) as Promise<MasternodeKeyVerification>);
}

/**
 * Withdraws credits from the Platform identity of the tracked masternode
 * `args.proTxHash` to Core, signed with a private key the user supplies for
 * this one call, and returns the identity's remaining balance.
 *
 * - `role` `owner`: Platform pays the registered payout address;
 *   `destinationAddress` must be left out (Rust refuses one).
 * - `role` `ownerPayout`: `destinationAddress` is paid, or the payout
 *   address without one.
 *
 * Rust refuses every other role, and an owner-key withdrawal of a masternode
 * whose owner key hash is not known yet ({@link refreshTrackedMasternode}
 * learns it).
 *
 * **This pays. Only after a rejection whose `delivery` is `notSent` may a
 * withdrawal be submitted again without a check: nothing left the wallet.**
 * Once the withdrawal may have reached a node, any outcome short of
 * the proved balance rejects with wallet code 42
 * (`masternodeWithdrawalUnconfirmed`): the withdrawal may have executed.
 * After that error, after a rejection whose `delivery` is `maybeSent`, and
 * after one that carries no `delivery` at all, do not withdraw again before
 * checking whether the withdrawal went through. The claimable balance alone
 * does not prove it, since other activity on the identity changes it too.
 *
 * A key that is not the role's key of this masternode is refused before
 * anything is sent: `notSent`, with `retryable` `false`. Repeating the same
 * call is no use; a new attempt with the right key can be made at once. Text
 * that is not a key at all, or a WIF of
 * another network, is refused before anything is sent too, but without a
 * `delivery`: call {@link verifyMasternodeKey} first, which rejects for such
 * a text and sends nothing.
 *
 * `args.key` is a secret, used for this call and kept nowhere: see the
 * secrets note above.
 *
 * iOS: `PlatformWalletManager.trackedMasternodeWithdraw(proTxHash:amountCredits:role:key:destinationAddress:)`.
 * Android: `PlatformWalletManager.trackedMasternodeWithdraw(proTxHash, amountCredits, role, key, destinationAddress)`.
 */
export function trackedMasternodeWithdraw(
  managerId: ManagerId,
  args: TrackedMasternodeWithdrawArgs,
): Promise<Credits> {
  return call(() => NativeDashSdkSync.trackedMasternodeWithdraw(managerId, args));
}

/**
 * {@link trackedMasternodeWithdraw}, returning the remaining balance with the
 * evidence of the withdrawal's wait: one `waited` step,
 * `identity_credit_withdrawal`. `args.key` is a secret, as for the plain
 * form.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see `WalletWriteEvidenceResult`), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `PlatformWalletManager.trackedMasternodeWithdrawWithWaitResult`.
 * Android: `PlatformWalletManager.trackedMasternodeWithdrawWithWaitResult`.
 */
export function trackedMasternodeWithdrawWithWaitResult(
  managerId: ManagerId,
  args: TrackedMasternodeWithdrawArgs,
): Promise<WalletWriteResult<Credits>> {
  return call(
    () => NativeDashSdkSync.trackedMasternodeWithdrawWithWaitResult(
        managerId,
        args,
      ) as Promise<WalletWriteResult<Credits>>,
  );
}

/**
 * What a host that holds the keys of `roles` can do with a masternode, as
 * Rust decides it. Local: no manager and no network. Ask Rust with this
 * call; do not derive a capability from a role.
 *
 * iOS: `MasternodeCapabilities(holding:)`.
 * Android: `MasternodeCapabilities.holding(roles)`.
 */
export function masternodeCapabilities(roles: MasternodeKeyRole[]): Promise<MasternodeCapabilities> {
  return call(() => NativeDashSdkSync.masternodeCapabilities(roles) as Promise<MasternodeCapabilities>);
}
