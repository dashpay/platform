/**
 * Platform: Platform queries, blocks, state transitions, diagnostics and
 * settings (the Settings tab of the reference apps).
 *
 * This area's calls go here, over the native module `DashSdkPlatform`
 * (`NativeDashSdkPlatform.ts`), with its public types; `index.ts` re-exports this
 * file. See "Package layout" in the README for the checklist of a new call.
 *
 * - System queries on the manager's SDK: protocol version upgrades, epochs,
 *   evonode blocks, blocks and their state transitions, transition status,
 *   total credits, quorums, prefunded balances, the Platform status.
 * - The SDK: its status, its quorum source and mode, its version.
 * - Diagnostics of what the SDK keeps on the device: the Keychain items
 *   (iOS) or the wallet storage entries (Android), the counts of the stored
 *   rows, the data statistics and, on Android, clearing stored data.
 * - The wallets in memory: what the Rust wallet manager holds now, as the
 *   reference apps' wallet memory explorer shows it.
 *
 * Every call here reads, except `setQuorumMode`, `clearDataCategory` and
 * `clearAllData`. None signs or broadcasts.
 *
 * **JSON text.** A result the SDKs do not type (the Swift SDK parses the
 * native JSON into `[String: Any]` or `[[String: Any]]`, the Kotlin SDK
 * returns the JSON text) resolves as JSON text, a `string`, never parsed
 * here: parsing would turn 64-bit numbers such as credits into doubles. On
 * iOS it is the Swift SDK's answer written back as JSON with sorted keys; on
 * Android the Kotlin SDK's text, unchanged. Each call's doc comment says what
 * the JSON holds; it is each SDK's own, so the two can differ.
 */
import NativePlatform from './NativeDashSdkPlatform';
import { call } from './internal/call';
import type { Hex, IdentityId, ManagerId, UInt64String, WalletId } from './types';

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

/**
 * The protocol version the SDK has verified and uses (Swift
 * `ProtocolVersionInfo`): cached by the SDK after a proved read, advisory,
 * not a permission.
 */
export interface ProtocolVersionInfo {
  /** The version a proof and quorum signature confirmed; `null` before any. */
  verifiedVersion: number | null;
  /** The version the SDK builds and checks transitions with. */
  effectiveVersion: number;
  /** The newest version this build of the SDK supports. */
  maximumSupportedVersion: number;
  /** Whether the network runs a version newer than this build supports. */
  newerProtocolAvailable: boolean;
}

/** Arguments of {@link getEpochsInfo} and {@link getFinalizedEpochInfos}. */
export interface EpochsInfoArgs {
  /**
   * The first epoch. Omitted: the SDK's own start, epoch 0 when ascending
   * (not the current epoch: use {@link getCurrentEpoch}).
   */
  startEpoch?: number;
  /** How many epochs. Omitted: the SDK's default (100 on iOS, the native default on Android). */
  count?: number;
  /** Oldest first. Required: the Swift SDK takes no default. */
  ascending: boolean;
}

/** Arguments of {@link getEvonodesProposedEpochBlocksByRange}. */
export interface EvonodesProposedEpochBlocksByRangeArgs {
  epoch: number;
  /** How many evonodes. Omitted: the SDK's default (100 on iOS, the native default on Android). */
  limit?: number;
  /** A pro-tx-hash, hex: start after this evonode. */
  startAfter?: string;
  /**
   * iOS only, and required there: the Swift method takes it (and does not
   * pass it on to the native query). Android: the Kotlin method has no such
   * parameter, so a value given is refused as a `bridge` error.
   */
  orderAscending?: boolean;
  /**
   * Android only: a pro-tx-hash, hex, to start at (Kotlin `startAt`). iOS:
   * the Swift method has no such parameter, so a value given is refused as a
   * `bridge` error.
   */
  startAt?: string;
}

/** A state transition a block holds, with the result of its execution (`PlatformBlockTransaction`). */
export interface PlatformBlockTransaction {
  /** The SHA-256 of the serialized transition, hex: the hash Tenderdash knows it by. */
  hash: Hex;
  /** 0 if it executed, otherwise the code of the error it paid for. */
  code: number;
  /** Whether the transition executed, as the SDK reads `code`. */
  executed: boolean;
  /** Signed 64-bit, as a decimal string. */
  gasUsed: string;
  /** The data of its execution result, hex. */
  resultData: Hex;
  /** The transition type, e.g. `IdentityCreditTransfer`. */
  type: string;
  /** The identity the transition reports as its own, base58; `null` when it has none. */
  ownerId: string | null;
}

/** A block of the Platform chain with every state transition it holds, in block order (`PlatformBlock`). */
export interface PlatformBlock {
  height: UInt64String;
  /** The block hash, hex. */
  hash: Hex;
  /** The block time, in milliseconds since the Unix epoch. */
  timeMs: UInt64String;
  coreChainLockedHeight: number;
  /** Platform's state root after this block, hex. */
  appHash: Hex;
  /** The masternode that proposed the block, hex as the block carries it. */
  proposerProTxHash: Hex;
  transactions: PlatformBlockTransaction[];
}

/**
 * Consecutive blocks from a start height (`PlatformBlocks` /
 * `PlatformBlockList`). When `proved`, each block is the one a validator
 * quorum committed at its height. There can be fewer blocks than asked for,
 * and nothing proves a block left off the end does not exist.
 */
export interface PlatformBlocks {
  proved: boolean;
  blocks: PlatformBlock[];
}

/**
 * The state transitions one identity owns in one block. When `proved`, each
 * one is in that block with that result and is the owner's, but the list is
 * not proved complete: a node can leave some out.
 */
export interface OwnerTransactionsInBlock {
  proved: boolean;
  height: UInt64String;
  transactions: PlatformBlockTransaction[];
}

/** The error a node reports for a committed transition, unproved. */
export interface NodeReportedTransitionError {
  code: number;
  message: string;
  /** The consensus error the node attached, as text; `null` when none decoded. */
  consensusError: string | null;
}

/**
 * One node's view of a transition (`NodeTransitionStatus`). Always unproved:
 * never decide anything about funds on it.
 */
export interface NodeTransitionStatus {
  /** Always `false`. */
  proved: boolean;
  status: 'committed' | 'pending' | 'unknown';
  /** The height of the block the node says holds it, when committed. */
  height: UInt64String | null;
  /** The error the node reports it failed with, when committed and failed. */
  error: NodeReportedTransitionError | null;
  /** The node's latest block height when it answered. */
  nodeHeight: UInt64String | null;
}

/**
 * A transition's status from its hash (`TransitionStatusByHash`), proved
 * where the network can prove it. Only `inBlock` is proved.
 *
 * - `inBlock`: proved, the block a validator quorum committed at
 *   `blockHeight` holds it.
 * - `committedNotProved`: the node says committed at `height`, and no proved
 *   block came back for it.
 * - `committedRefuted`: the node says committed at `height`, and the proved
 *   block there does not hold it.
 * - `pending`: the node says it is in its mempool.
 * - `unknown`: the node knows nothing of it.
 */
export interface TransitionStatusByHash {
  proved: boolean;
  status: 'inBlock' | 'committedNotProved' | 'committedRefuted' | 'pending' | 'unknown';
  /** `inBlock` only. */
  blockHeight: UInt64String | null;
  /** `inBlock` only, hex. */
  blockHash: Hex | null;
  /** `inBlock` only, milliseconds since the Unix epoch. */
  blockTimeMs: UInt64String | null;
  /** `inBlock` only: the transition with its result. */
  transaction: PlatformBlockTransaction | null;
  /** The height the node named (`committedNotProved`, `committedRefuted`). */
  height: UInt64String | null;
  /** `committedNotProved` only: the error the node reports, unproved. */
  error: NodeReportedTransitionError | null;
  /** The node's latest block height when it answered (every status but `inBlock`). */
  nodeHeight: UInt64String | null;
}

/** The SDK's own status (Swift `SDKStatus`). */
export interface SdkStatus {
  version: string;
  network: string;
  /**
   * The context provider the SDK was built with: `trusted`, `spv`,
   * `adaptive`, or `custom` for one the native SDK did not build. It stays so
   * after native code replaces the provider.
   */
  mode: string;
  /**
   * The source the SDK's current provider asks first for quorum keys,
   * `trusted` or `spv`; `null` for a provider that does not say.
   */
  quorumSource: string | null;
  /** Quorums in the cache of the trusted provider the SDK was built with; `0` without one. */
  quorumCount: number;
}

/**
 * Which quorum-key source proof verification asks first (`QuorumSource`).
 * `custom`: the SDK's context provider does not say.
 */
export type QuorumSource = 'trusted' | 'spv' | 'custom';

/**
 * Where an adaptive SDK takes quorum keys from (`QuorumMode`).
 *
 * - `auto`: SPV first while it is synced, the trusted quorum service for any
 *   key SPV cannot serve and whenever SPV is not synced. Only as strong as
 *   the trusted service.
 * - `spv`: SPV only; proofs fail whenever SPV is not synced.
 * - `trusted`: the trusted quorum service only.
 */
export type QuorumMode = 'auto' | 'spv' | 'trusted';

/**
 * The metadata of one Keychain item the SDK stored (Swift
 * `KeychainItemSummary`), never its value.
 */
export interface KeychainItem {
  /** The `kSecAttrService` the item is filed under. */
  service: string;
  /** The `kSecAttrAccount`: the key's name, e.g. `privkey_<hex>_<index>`. */
  account: string;
  /** `kSecAttrCreationDate`, in milliseconds since the Unix epoch. */
  createdAtMs: UInt64String | null;
  /** `kSecAttrModificationDate`, in milliseconds since the Unix epoch. */
  modifiedAtMs: UInt64String | null;
  /** The `kSecAttrAccessible` code, unchanged (e.g. `dk`). */
  accessibleLevel: string | null;
  /** Whether the item syncs through iCloud. */
  synchronizable: boolean;
  label: string | null;
  itemDescription: string | null;
  comment: string | null;
  /** `kSecAttrCreator` as four characters, or hex. */
  creator: string | null;
  /** The `kSecAttrGeneric` metadata the SDK stored, pretty-printed; not the secret. */
  genericMetadata: string | null;
  /** The byte count of `kSecAttrGeneric`; `0` without one. */
  genericDataBytes: number;
}

/** Counts of four kinds of stored rows (Swift `DataManager.getDataStatistics()`). */
export interface DataStatistics {
  identities: UInt64String;
  documents: UInt64String;
  contracts: UInt64String;
  tokenBalances: UInt64String;
}

/**
 * A category of the Kotlin SDK's `DataManager.Category`: the stored rows
 * {@link countDataCategory}, {@link clearDataCategory} and
 * {@link clearAllData} act on. Android only.
 */
export type DataCategory =
  | 'wallets'
  | 'transactions'
  | 'identities'
  | 'dpns'
  | 'dashpay'
  | 'contracts'
  | 'tokens'
  | 'platformAddresses'
  | 'shielded'
  | 'assetLocks';

/** How many rows one stored model holds, on every network. */
export interface StorageCount {
  /**
   * The model's name in its SDK: the SwiftData model type on iOS
   * (`PersistentIdentity`), the Room table on Android (`identities`).
   */
  model: string;
  count: UInt64String;
}

/**
 * A wallet's in-memory summary (Swift `InMemoryWalletSummary`, Kotlin
 * `InMemorySummary`).
 */
export interface InMemoryWalletSummary {
  /** Signing-capable identities the wallet manages. */
  identitiesCount: number;
  /** Read-only, observed identities. */
  watchedCount: number;
  /** One past the highest registered identity index: where the gap-limit scan resumes. */
  lastScannedIndex: number;
  /** Asset locks the wallet tracks. */
  trackedAssetLocksCount: number;
}

/** One identity the wallet holds in memory (Kotlin `IdentityState`). */
export interface InMemoryIdentityState {
  identityId: IdentityId;
  /** Its registration index in the wallet. */
  index: number;
  /** Whether it is a watched (read-only) identity. */
  watched: boolean;
  status: 'unknown' | 'pendingCreation' | 'active' | 'failedCreation' | 'notFound';
}

/** The manager's Platform address sync settings (Swift `PlatformAddressSyncConfigSnapshot`). */
export interface PlatformAddressSyncConfigSnapshot {
  intervalSeconds: UInt64String;
  watchListSize: number;
  /** When the last sync event happened, in seconds since the Unix epoch; `"0"` before any. */
  lastEventUnixSeconds: UInt64String;
}

/** The manager's identity sync settings (Swift `IdentitySyncConfigSnapshot`). */
export interface IdentitySyncConfigSnapshot {
  intervalSeconds: UInt64String;
  queueDepth: number;
}

/** A wallet's Core chain position (Swift `CoreWalletStateSnapshot`). */
export interface CoreWalletStateSnapshot {
  syncedHeight: number;
  lastProcessedHeight: number;
}

/** A wallet's identity scan position (Swift `IdentityWalletStateSnapshot`). */
export interface IdentityWalletStateSnapshot {
  lastScannedIndex: number;
  scanPending: boolean;
}

/** A wallet's Platform address provider (Swift `PlatformAddressProviderStateSnapshot`). */
export interface PlatformAddressProviderStateSnapshot {
  initialized: boolean;
  accountsWatched: number;
  foundCount: number;
  knownBalancesCount: number;
  watermarkHeight: number;
}

/** An asset lock the wallet tracks (Swift `TrackedAssetLockSnapshot`). The codes are the SDK's. */
export interface TrackedAssetLockSnapshot {
  /** The transaction id, 32 bytes as the SDK holds them, hex. */
  outpointTxid: Hex;
  outpointVout: number;
  lockType: number;
  status: number;
  registrationIndex: number;
  instantLockPresent: boolean;
  chainLockHeight: number;
  /** The identity an unbound identity top-up was built or assigned to pay; `null` when none is recorded. */
  identityRecipient: IdentityId | null;
  /** An unbound identity top-up at a live status that records no identity. */
  identityRecipientUnassigned: boolean;
}

/** One identity of a wallet's identity manager (Swift `WalletIdentityRow`). */
export interface WalletIdentityRow {
  registrationIndex: number;
  identityId: IdentityId;
}

// ---------------------------------------------------------------------------
// Protocol and version
// ---------------------------------------------------------------------------

/**
 * The current protocol version upgrade window's tallies, as JSON text.
 *
 * iOS: `SDK.getProtocolVersionUpgradeState()`, an object
 * `{"upgrades": [...]}` (the Swift SDK wraps the native array). Android:
 * `Sdk.system.protocolVersionUpgradeState()`, the native JSON unchanged,
 * `null` when it returns none.
 */
export function getProtocolVersionUpgradeState(managerId: ManagerId): Promise<string | null> {
  return call(() => NativePlatform.getProtocolVersionUpgradeState(managerId));
}

/**
 * The protocol version each evonode votes for, a page at a time, as JSON
 * text: an array, one entry per evonode. `startProTxHash` (hex) and `count`
 * may be `null` for the SDK's own start and page size.
 *
 * iOS: `SDK.getProtocolVersionUpgradeVoteStatus(startProTxHash:count:)`.
 * Android: `Sdk.system.protocolVersionUpgradeVoteStatus(startProTxHash, count)`,
 * `null` when it returns none.
 */
export function getProtocolVersionUpgradeVoteStatus(
  managerId: ManagerId,
  startProTxHash: string | null,
  count: number | null,
): Promise<string | null> {
  return call(() => NativePlatform.getProtocolVersionUpgradeVoteStatus(managerId, startProTxHash, count));
}

/**
 * The protocol version the SDK has cached from a proved read. Makes no
 * request.
 *
 * iOS: `SDK.protocolVersionInfo()`. Android: not available, as the Kotlin SDK
 * has no `protocolVersionInfo`: the call rejects with a `bridge` error.
 */
export function protocolVersionInfo(managerId: ManagerId): Promise<ProtocolVersionInfo> {
  return call(() => NativePlatform.protocolVersionInfo(managerId) as Promise<ProtocolVersionInfo>);
}

// ---------------------------------------------------------------------------
// Epochs and blocks
// ---------------------------------------------------------------------------

/**
 * Epochs, a page at a time, as JSON text: an array of objects with `index`,
 * `first_block_time`, `first_block_height`, `first_core_block_height`,
 * `fee_multiplier_permille` and `protocol_version`.
 *
 * iOS: `SDK.getEpochsInfo(startEpoch:count:ascending:)`. Android:
 * `Sdk.system.epochsInfo(startEpoch, count, ascending)`, `null` when it
 * returns none.
 */
export function getEpochsInfo(managerId: ManagerId, args: EpochsInfoArgs): Promise<string | null> {
  return call(() => NativePlatform.getEpochsInfo(managerId, args));
}

/**
 * The current (newest started) epoch, read with proofs, as JSON text: one
 * object with the keys of a {@link getEpochsInfo} entry.
 *
 * iOS: `SDK.getCurrentEpoch()`, which throws when Platform has no epoch yet.
 * Android: `Sdk.system.currentEpoch()`, `null` when Platform has no epoch yet.
 */
export function getCurrentEpoch(managerId: ManagerId): Promise<string | null> {
  return call(() => NativePlatform.getCurrentEpoch(managerId));
}

/**
 * Finalized epochs, as JSON text. The Swift SDK reads them as
 * {@link getEpochsInfo} does, so the text is the same array.
 *
 * iOS: `SDK.getFinalizedEpochInfos(startEpoch:count:ascending:)`. Android: not
 * available, as the Kotlin SDK has no finalized epoch query: once the
 * arguments are read, the call rejects with a `bridge` error.
 */
export function getFinalizedEpochInfos(managerId: ManagerId, args: EpochsInfoArgs): Promise<string> {
  return call(() => NativePlatform.getFinalizedEpochInfos(managerId, args));
}

/**
 * How many blocks the evonodes `ids` (pro-tx-hashes, hex) proposed in
 * `epoch`, as JSON text: an array, one entry per evonode.
 *
 * iOS: `SDK.getEvonodesProposedEpochBlocksByIds(epoch:ids:)`. Android:
 * `Sdk.evonodes.proposedEpochBlocksByIds(epoch, idsJson)`, with `ids` written
 * as a JSON array; `null` when it returns none.
 */
export function getEvonodesProposedEpochBlocksByIds(
  managerId: ManagerId,
  epoch: number,
  ids: string[],
): Promise<string | null> {
  return call(() => NativePlatform.getEvonodesProposedEpochBlocksByIds(managerId, epoch, ids));
}

/**
 * How many blocks each evonode proposed in an epoch, a page at a time, as
 * JSON text: an array, one entry per evonode. The two SDKs take different
 * paging fields: see {@link EvonodesProposedEpochBlocksByRangeArgs}.
 *
 * iOS: `SDK.getEvonodesProposedEpochBlocksByRange(epoch:limit:startAfter:orderAscending:)`.
 * Android: `Sdk.evonodes.proposedEpochBlocksByRange(epoch, limit, startAfter, startAt)`,
 * `null` when it returns none.
 */
export function getEvonodesProposedEpochBlocksByRange(
  managerId: ManagerId,
  args: EvonodesProposedEpochBlocksByRangeArgs,
): Promise<string | null> {
  return call(() => NativePlatform.getEvonodesProposedEpochBlocksByRange(managerId, args));
}

/**
 * Up to `count` consecutive blocks from `startHeight` (a decimal string),
 * each with every state transition it holds and its result (protocol
 * version 15). The node serves a count from 1 to 10 and refuses any other.
 *
 * iOS: `SDK.getBlocks(startHeight:count:)`. Android:
 * `Sdk.blocks.getBlocks(startHeight, count)`.
 */
export function getBlocks(managerId: ManagerId, startHeight: UInt64String, count: number): Promise<PlatformBlocks> {
  return call(() => NativePlatform.getBlocks(managerId, startHeight, count) as Promise<PlatformBlocks>);
}

/**
 * The state transitions the identity `ownerId` (base58, as the SDKs take it)
 * owns in the block at `height` (a decimal string), protocol version 15.
 * Proved per transition, not proved complete: {@link getBlocks} gives the
 * block's whole list.
 *
 * iOS: `SDK.getOwnerTransactionsInBlock(height:ownerId:)`. Android:
 * `Sdk.blocks.getOwnerTransactionsInBlock(height, ownerId)`.
 */
export function getOwnerTransactionsInBlock(
  managerId: ManagerId,
  height: UInt64String,
  ownerId: string,
): Promise<OwnerTransactionsInBlock> {
  return call(
    () => NativePlatform.getOwnerTransactionsInBlock(managerId, height, ownerId) as Promise<OwnerTransactionsInBlock>,
  );
}

// ---------------------------------------------------------------------------
// System
// ---------------------------------------------------------------------------

/**
 * The status of the node that answers, as JSON text: an object with its
 * versions, chain, node and time.
 *
 * iOS: `SDK.getStatus()`, the asynchronous overload returning
 * `[String: Any]`. Android: not available, as the Kotlin SDK has no Platform
 * status query: the call rejects with a `bridge` error.
 */
export function getStatus(managerId: ManagerId): Promise<string> {
  return call(() => NativePlatform.getStatus(managerId));
}

/**
 * The credits in Platform, as a decimal string.
 *
 * iOS: `SDK.getTotalCreditsInPlatform()`. Android:
 * `Sdk.system.totalCreditsInPlatform()`, `null` when it returns none.
 */
export function getTotalCreditsInPlatform(managerId: ManagerId): Promise<UInt64String | null> {
  return call(() => NativePlatform.getTotalCreditsInPlatform(managerId));
}

/**
 * The validator quorums Platform uses now, as JSON text.
 *
 * iOS: `SDK.getCurrentQuorumsInfo()`. Android:
 * `Sdk.system.currentQuorumsInfo()`, `null` when it returns none.
 */
export function getCurrentQuorumsInfo(managerId: ManagerId): Promise<string | null> {
  return call(() => NativePlatform.getCurrentQuorumsInfo(managerId));
}

/**
 * The balance of a prefunded specialized account, `id` in base58. The two
 * SDKs give it in different forms.
 *
 * iOS: `SDK.getPrefundedSpecializedBalance(id:)`, the credits as a decimal
 * string. Android: `Sdk.system.prefundedSpecializedBalance(id)`, the native
 * JSON text unchanged (`{"balance": <credits>}`), `null` when there is none.
 */
export function getPrefundedSpecializedBalance(managerId: ManagerId, id: string): Promise<string | null> {
  return call(() => NativePlatform.getPrefundedSpecializedBalance(managerId, id));
}

/**
 * What one node says of the transition with this hash (64 hex characters),
 * without waiting. Unproved.
 *
 * Privacy: the hash goes to the SDK's nodes, so asking links the caller to
 * that transition in front of them. Use it for public transitions only, not
 * for shielded or private document transitions.
 *
 * iOS: `SDK.getRecentStateTransitionStatus(transitionHash:)`. Android:
 * `Sdk.blocks.getRecentStateTransitionStatus(transitionHash)`.
 */
export function getRecentStateTransitionStatus(
  managerId: ManagerId,
  transitionHash: string,
): Promise<NodeTransitionStatus> {
  return call(
    () => NativePlatform.getRecentStateTransitionStatus(managerId, transitionHash) as Promise<NodeTransitionStatus>,
  );
}

/**
 * The status of the transition with this hash (64 hex characters), proved by
 * its block when the node says it is committed and that block holds it.
 * Same privacy note as {@link getRecentStateTransitionStatus}.
 *
 * iOS: `SDK.getStateTransitionStatusByHash(transitionHash:)`. Android:
 * `Sdk.blocks.getStateTransitionStatusByHash(transitionHash)`.
 */
export function getStateTransitionStatusByHash(
  managerId: ManagerId,
  transitionHash: string,
): Promise<TransitionStatusByHash> {
  return call(
    () => NativePlatform.getStateTransitionStatusByHash(managerId, transitionHash) as Promise<TransitionStatusByHash>,
  );
}

// ---------------------------------------------------------------------------
// The SDK
// ---------------------------------------------------------------------------

/**
 * The manager's SDK: its version, network, context provider and cached
 * quorums. Makes no request.
 *
 * iOS: `SDK.getStatus()`, the synchronous overload returning `SDKStatus`.
 * Android: not available, as the Kotlin SDK has no SDK status: the call
 * rejects with a `bridge` error.
 */
export function getSdkStatus(managerId: ManagerId): Promise<SdkStatus> {
  return call(() => NativePlatform.getSdkStatus(managerId) as Promise<SdkStatus>);
}

/**
 * The quorum-key source the manager's SDK asks first to verify proofs. For
 * an adaptive SDK in `auto` it follows SPV readiness, and a key SPV cannot
 * serve still comes from the trusted service while this says `spv`.
 *
 * iOS: `SDK.quorumSource`. Android: `Sdk.quorumSource()`.
 */
export function quorumSource(managerId: ManagerId): Promise<QuorumSource> {
  return call(() => NativePlatform.quorumSource(managerId) as Promise<QuorumSource>);
}

/**
 * Sets where the manager's SDK takes quorum keys from, without rebuilding
 * it. Only an adaptive SDK has a mode; any other refuses.
 *
 * iOS: `SDK.setQuorumMode(_:)`. Android: `Sdk.setQuorumMode(mode)`.
 */
export function setQuorumMode(managerId: ManagerId, mode: QuorumMode): Promise<void> {
  return call(() => NativePlatform.setQuorumMode(managerId, mode));
}

/**
 * The native SDK's version string. Needs no manager.
 *
 * iOS: not available, as the Swift SDK has no `version()` (its
 * {@link getSdkStatus} carries a version): the call rejects with a `bridge`
 * error. Android: `Sdk.version()`.
 */
export function sdkVersion(): Promise<string> {
  return call(() => NativePlatform.sdkVersion());
}

/**
 * Whether the native library was built with the shielded pool. Needs no
 * manager.
 *
 * iOS: not available, as the Swift SDK has no `hasShielded()`: the call
 * rejects with a `bridge` error. Android: `Sdk.hasShielded()`.
 */
export function hasShielded(): Promise<boolean> {
  return call(() => NativePlatform.hasShielded());
}

// ---------------------------------------------------------------------------
// Keychain and keystore
// ---------------------------------------------------------------------------

/**
 * The Keychain service the Swift SDK files every item under, to pass to
 * {@link listKeychainItems}.
 *
 * iOS: `WalletStorage.keychainService`. Android: not available, as the
 * Kotlin SDK has no Keychain: the call rejects with a `bridge` error.
 */
export function keychainService(): Promise<string> {
  return call(() => NativePlatform.keychainService());
}

/**
 * The metadata of every Keychain item filed under `service`, sorted by
 * account; never a stored value. Empty when there are none, or when the
 * Keychain refuses (the SDK does not say which).
 *
 * iOS: `KeychainInspector().listItems(service:)`. Android: not available, as
 * the Kotlin SDK has no `KeychainInspector` (see
 * {@link listWalletStorageEntryNames}): once the argument is read, the call
 * rejects with a `bridge` error.
 */
export function listKeychainItems(service: string): Promise<KeychainItem[]> {
  return call(() => NativePlatform.listKeychainItems(service) as Promise<KeychainItem[]>);
}

/**
 * The names of every entry of the Kotlin SDK's wallet storage, sorted; never
 * a value. The names hold wallet and identity ids.
 *
 * iOS: not available, as the Swift SDK has no `listEntryNames` (see
 * {@link listKeychainItems}): the call rejects with a `bridge` error.
 * Android: `WalletStorage.listEntryNames()`, on the manager's storage.
 */
export function listWalletStorageEntryNames(managerId: ManagerId): Promise<string[]> {
  return call(() => NativePlatform.listWalletStorageEntryNames(managerId));
}

// ---------------------------------------------------------------------------
// Local data
// ---------------------------------------------------------------------------

/**
 * How many identities, documents, contracts and token balances the SDK has
 * stored, on every network.
 *
 * iOS: `DataManager(modelContext:).getDataStatistics()`, over the manager's
 * store. Android: not available, as the Kotlin SDK has no
 * `getDataStatistics` (see {@link countDataCategory}): the call rejects with
 * a `bridge` error.
 */
export function getDataStatistics(managerId: ManagerId): Promise<DataStatistics> {
  return call(() => NativePlatform.getDataStatistics(managerId) as Promise<DataStatistics>);
}

/**
 * How many stored rows `category` holds, the sum over its tables, as a
 * decimal string.
 *
 * iOS: not available, as the Swift SDK's `DataManager` has no count per
 * category (see {@link getDataStatistics}): once the arguments are read, the
 * call rejects with a `bridge` error. Android:
 * `DataManager(database, walletStorage).count(category)`, its current value.
 */
export function countDataCategory(managerId: ManagerId, category: DataCategory): Promise<UInt64String> {
  return call(() => NativePlatform.countDataCategory(managerId, category));
}

/**
 * Deletes the stored rows of `category`, on every network, in one
 * transaction; data on the network is unaffected. Clearing `identities`
 * also deletes the imported masternode voting keys from secure storage
 * first. Cannot be undone: the host confirms it with the user first.
 *
 * iOS: not available, as the Swift SDK has no public clear (the Swift app's
 * clear buttons do nothing either): once the arguments are read, the call
 * rejects with a `bridge` error. Android:
 * `DataManager(database, walletStorage).clear(category)`.
 */
export function clearDataCategory(managerId: ManagerId, category: DataCategory): Promise<void> {
  return call(() => NativePlatform.clearDataCategory(managerId, category));
}

/**
 * Deletes every stored row of every category, as {@link clearDataCategory}
 * does for each. Cannot be undone: the host confirms it with the user
 * first.
 *
 * iOS: not available, as the Swift SDK has no public clear: the call
 * rejects with a `bridge` error. Android:
 * `DataManager(database, walletStorage).clearAll()`.
 */
export function clearAllData(managerId: ManagerId): Promise<void> {
  return call(() => NativePlatform.clearAllData(managerId));
}

/**
 * How many rows each stored model holds, on every network, in the SDK's
 * order.
 *
 * iOS: `ModelContext.fetchCount` of each of `DashModelContainer.modelTypes`,
 * over the manager's store. Android: each count of
 * `DashDatabase.storageCountsDao()`, its current value.
 */
export function storageCounts(managerId: ManagerId): Promise<StorageCount[]> {
  return call(() => NativePlatform.storageCounts(managerId) as Promise<StorageCount[]>);
}

// ---------------------------------------------------------------------------
// Wallets in memory
// ---------------------------------------------------------------------------

/**
 * The counts and positions the loaded wallet `walletId` holds in memory now.
 *
 * iOS: `ManagedPlatformWallet.inMemorySummary()`. Android:
 * `ManagedPlatformWallet.inMemorySummary()`.
 */
export function inMemorySummary(managerId: ManagerId, walletId: WalletId): Promise<InMemoryWalletSummary> {
  return call(() => NativePlatform.inMemorySummary(managerId, walletId) as Promise<InMemoryWalletSummary>);
}

/**
 * The identities the loaded wallet manages in memory (signing-capable, not
 * watched). Can differ from the stored ones while the wallet loads.
 *
 * iOS: `ManagedPlatformWallet.inMemoryIdentityIds()`. Android:
 * `ManagedPlatformWallet.inMemoryIdentityIds()`.
 */
export function inMemoryIdentityIds(managerId: ManagerId, walletId: WalletId): Promise<IdentityId[]> {
  return call(() => NativePlatform.inMemoryIdentityIds(managerId, walletId));
}

/**
 * The watched (read-only) identities the loaded wallet holds in memory.
 *
 * iOS: `ManagedPlatformWallet.inMemoryWatchedIdentityIds()`. Android:
 * `ManagedPlatformWallet.inMemoryWatchedIdentityIds()`.
 */
export function inMemoryWatchedIdentityIds(managerId: ManagerId, walletId: WalletId): Promise<IdentityId[]> {
  return call(() => NativePlatform.inMemoryWatchedIdentityIds(managerId, walletId));
}

/**
 * Every identity the loaded wallet holds in memory, managed then watched,
 * with its index and status.
 *
 * iOS: not available, as the Swift SDK has no `inMemoryIdentityStates`: the
 * call rejects with a `bridge` error. Android:
 * `ManagedPlatformWallet.inMemoryIdentityStates()`.
 */
export function inMemoryIdentityStates(managerId: ManagerId, walletId: WalletId): Promise<InMemoryIdentityState[]> {
  return call(
    () => NativePlatform.inMemoryIdentityStates(managerId, walletId) as Promise<InMemoryIdentityState[]>,
  );
}

/**
 * Every wallet id registered in the Rust manager now, read in one step.
 *
 * iOS: `PlatformWalletManager.listWalletIdsAtomic()`. Android: not
 * available, as the Kotlin SDK has no `listWalletIdsAtomic`: the call
 * rejects with a `bridge` error.
 */
export function listWalletIdsAtomic(managerId: ManagerId): Promise<WalletId[]> {
  return call(() => NativePlatform.listWalletIdsAtomic(managerId));
}

/**
 * The manager's Platform address sync settings; `null` when the SDK reads
 * none.
 *
 * iOS: `PlatformWalletManager.platformAddressSyncConfigSnapshot()`. Android:
 * not available, as the Kotlin SDK has no `platformAddressSyncConfigSnapshot`:
 * the call rejects with a `bridge` error.
 */
export function platformAddressSyncConfigSnapshot(
  managerId: ManagerId,
): Promise<PlatformAddressSyncConfigSnapshot | null> {
  return call(() => NativePlatform.platformAddressSyncConfigSnapshot(managerId));
}

/**
 * The manager's identity sync settings; `null` when the SDK reads none.
 *
 * iOS: `PlatformWalletManager.identitySyncConfigSnapshot()`. Android: not
 * available, as the Kotlin SDK has no `identitySyncConfigSnapshot`: the call
 * rejects with a `bridge` error.
 */
export function identitySyncConfigSnapshot(managerId: ManagerId): Promise<IdentitySyncConfigSnapshot | null> {
  return call(() => NativePlatform.identitySyncConfigSnapshot(managerId));
}

/**
 * The wallet's Core chain position in memory; `null` when the SDK reads
 * none.
 *
 * iOS: `PlatformWalletManager.coreWalletState(for:)`. Android: not
 * available, as the Kotlin SDK has no `coreWalletState`: once the arguments
 * are read, the call rejects with a `bridge` error.
 */
export function coreWalletState(managerId: ManagerId, walletId: WalletId): Promise<CoreWalletStateSnapshot | null> {
  return call(() => NativePlatform.coreWalletState(managerId, walletId));
}

/**
 * The wallet's identity scan position in memory; `null` when the SDK reads
 * none.
 *
 * iOS: `PlatformWalletManager.identityWalletState(for:)`. Android: not
 * available, as the Kotlin SDK has no `identityWalletState`: once the
 * arguments are read, the call rejects with a `bridge` error.
 */
export function identityWalletState(
  managerId: ManagerId,
  walletId: WalletId,
): Promise<IdentityWalletStateSnapshot | null> {
  return call(() => NativePlatform.identityWalletState(managerId, walletId));
}

/**
 * The wallet's Platform address provider in memory; `null` when the SDK
 * reads none.
 *
 * iOS: `PlatformWalletManager.platformAddressProviderState(for:)`. Android:
 * not available, as the Kotlin SDK has no `platformAddressProviderState`:
 * once the arguments are read, the call rejects with a `bridge` error.
 */
export function platformAddressProviderState(
  managerId: ManagerId,
  walletId: WalletId,
): Promise<PlatformAddressProviderStateSnapshot | null> {
  return call(() => NativePlatform.platformAddressProviderState(managerId, walletId));
}

/**
 * The asset locks the wallet tracks in memory now, for the wallet memory
 * explorer. Not the stored, resumable asset locks a host funds an identity
 * from: those are the identities area's `trackedAssetLocks`.
 *
 * iOS: `PlatformWalletManager.trackedAssetLocks(for:)`. Android: not
 * available, as the Kotlin SDK has no in-memory `trackedAssetLocks`
 * snapshot: once the arguments are read, the call rejects with a `bridge`
 * error.
 */
export function trackedAssetLocksInMemory(
  managerId: ManagerId,
  walletId: WalletId,
): Promise<TrackedAssetLockSnapshot[]> {
  return call(
    () => NativePlatform.trackedAssetLocksInMemory(managerId, walletId) as Promise<TrackedAssetLockSnapshot[]>,
  );
}

/**
 * The transaction ids the wallet holds an InstantSend lock for, 32 bytes as
 * the SDK holds them, hex.
 *
 * iOS: `PlatformWalletManager.instantSendLockTxids(for:)`. Android: not
 * available, as the Kotlin SDK has no `instantSendLockTxids`: once the
 * arguments are read, the call rejects with a `bridge` error.
 */
export function instantSendLockTxids(managerId: ManagerId, walletId: WalletId): Promise<Hex[]> {
  return call(() => NativePlatform.instantSendLockTxids(managerId, walletId));
}

/**
 * The identities the wallet's identity manager holds that are not the
 * wallet's own.
 *
 * iOS: `PlatformWalletManager.identityManagerOutOfWalletIds(for:)`. Android:
 * not available, as the Kotlin SDK has no `identityManagerOutOfWalletIds`:
 * once the arguments are read, the call rejects with a `bridge` error.
 */
export function identityManagerOutOfWalletIds(managerId: ManagerId, walletId: WalletId): Promise<IdentityId[]> {
  return call(() => NativePlatform.identityManagerOutOfWalletIds(managerId, walletId));
}

/**
 * The wallet's own identities in its identity manager, by registration
 * index.
 *
 * iOS: `PlatformWalletManager.identityManagerWalletIdentities(for:)`.
 * Android: not available, as the Kotlin SDK has no
 * `identityManagerWalletIdentities`: once the arguments are read, the call
 * rejects with a `bridge` error.
 */
export function identityManagerWalletIdentities(
  managerId: ManagerId,
  walletId: WalletId,
): Promise<WalletIdentityRow[]> {
  return call(() => NativePlatform.identityManagerWalletIdentities(managerId, walletId));
}
