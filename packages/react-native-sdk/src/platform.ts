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
 * - Event subscriptions (`subscribeToEvents`, protocol version 16): committed
 *   state transitions that match a filter, as they happen. Their types
 *   follow the web SDKs' names, with this package's encodings.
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
import type { DashSdkError } from './errors';
import { call } from './internal/call';
import { openEventSubscription } from './internal/event-subscription';
import type { Hex, IdentityId, ManagerId, Txid, UInt64String, WalletId } from './types';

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
  /**
   * Whether the verified network carries out a purchase at a price of 0, which
   * makes a document or token priced at 0 free to anyone who may buy it, for the
   * fees alone; `null` before any proved read.
   */
  zeroPriceIsFree: boolean | null;
}

/** Arguments of {@link getEpochsInfo} and {@link getFinalizedEpochInfos}. */
export interface EpochsInfoArgs {
  /**
   * The first epoch. Omitted: the SDK's own start, epoch 0 when ascending
   * (not the current epoch: use {@link getCurrentEpoch}).
   */
  startEpoch?: number;
  /** How many epochs. Omitted: the SDK's default page, 100 epochs on both platforms. */
  count?: number;
  /**
   * Whether to read up from `startEpoch`, oldest first, or down from it,
   * newest first. While the SDK verifies with a protocol version below 16,
   * {@link getEpochsInfo} lists what it reads down in rising order too.
   * Required: the Swift SDK takes no default.
   */
  ascending: boolean;
}

/** Arguments of {@link getEvonodesProposedEpochBlocksByRange}. */
export interface EvonodesProposedEpochBlocksByRangeArgs {
  /** The epoch's index; 0 is the first epoch. */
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
  /** The lock's txid in display order (see {@link Txid}). */
  outpointTxid: Txid;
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
 * may be `null` for the SDK's own start and page size (100 entries on both
 * platforms).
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
 * iOS: `SDK.protocolVersionInfo()`. Android: `Sdk.protocolVersionInfo()`.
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
 * The finalized epochs among `count` consecutive epochs, read with a proof,
 * as JSON text. An epoch is finalized once it has ended and Platform has
 * recorded what it paid out, so the running epoch is never listed. Each entry
 * has the keys of a {@link getEpochsInfo} entry, and `total_blocks_in_epoch`,
 * `next_epoch_start_core_block_height`, the fee and reward totals in credits
 * (`total_processing_fees`, `total_distributed_storage_fees`,
 * `total_created_storage_fees`, `core_block_rewards`,
 * `total_distributed_archive_fees`, `total_created_archive_fees`) and
 * `block_proposers` (`pro_tx_hash`, `count`). Newest first needs a
 * `startEpoch`: {@link getCurrentEpoch} gives the running epoch's `index`.
 *
 * iOS: `SDK.getFinalizedEpochInfos(startEpoch:count:ascending:)`. Android:
 * `Sdk.finalizedEpochInfos(startEpoch, count, ascending)`. Both answer `[]`
 * when there are none.
 */
export function getFinalizedEpochInfos(managerId: ManagerId, args: EpochsInfoArgs): Promise<string> {
  return call(() => NativePlatform.getFinalizedEpochInfos(managerId, args));
}

/**
 * How many blocks the evonodes `ids` (pro-tx-hashes, hex) proposed in
 * `epoch`, as JSON text: an array, one entry per evonode. Epoch 0 is the
 * first epoch; {@link getCurrentEpoch} gives the running one's `index`.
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
 * The Platform status, read with proofs, as JSON text: an object with
 * `version` (the newest epoch's protocol version), `network`, `blockHeight`
 * and `coreHeight` (the heights of the latest Platform block of the node that
 * answered), as Rust's
 * `dash_sdk_get_platform_status` writes it.
 *
 * iOS: `SDK.getStatus()`, the asynchronous overload returning
 * `[String: Any]`, written back as text. Android: `Sdk.platformStatus()`,
 * Rust's text unchanged.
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
 * The balance of a prefunded specialized account, `id` in base58: the
 * credits as a decimal string, `null` when there is none.
 *
 * iOS: `SDK.getPrefundedSpecializedBalance(id:)`. Android:
 * `Sdk.system.prefundedSpecializedBalance(id)`, whose
 * `{"balance": <credits>}` text the module reads.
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
 * store. Android: `DataManager(database, walletStorage).getDataStatistics()`.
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
 * iOS: `PlatformWalletManager.listWalletIdsAtomic()`. Android:
 * `PlatformWalletManager.listWalletIdsAtomic()`.
 */
export function listWalletIdsAtomic(managerId: ManagerId): Promise<WalletId[]> {
  return call(() => NativePlatform.listWalletIdsAtomic(managerId));
}

/**
 * The manager's Platform address sync settings; `null` when the SDK reads
 * none.
 *
 * iOS: `PlatformWalletManager.platformAddressSyncConfigSnapshot()`. Android:
 * `PlatformWalletManager.platformAddressSyncConfigSnapshot()`.
 */
export function platformAddressSyncConfigSnapshot(
  managerId: ManagerId,
): Promise<PlatformAddressSyncConfigSnapshot | null> {
  return call(() => NativePlatform.platformAddressSyncConfigSnapshot(managerId));
}

/**
 * The manager's identity sync settings; `null` when the SDK reads none.
 *
 * iOS: `PlatformWalletManager.identitySyncConfigSnapshot()`. Android:
 * `PlatformWalletManager.identitySyncConfigSnapshot()`.
 */
export function identitySyncConfigSnapshot(managerId: ManagerId): Promise<IdentitySyncConfigSnapshot | null> {
  return call(() => NativePlatform.identitySyncConfigSnapshot(managerId));
}

/**
 * The wallet's Core chain position in memory; `null` when the SDK reads
 * none.
 *
 * iOS: `PlatformWalletManager.coreWalletState(for:)`. Android:
 * `PlatformWalletManager.coreWalletState(walletId)`.
 */
export function coreWalletState(managerId: ManagerId, walletId: WalletId): Promise<CoreWalletStateSnapshot | null> {
  return call(() => NativePlatform.coreWalletState(managerId, walletId));
}

/**
 * The wallet's identity scan position in memory; `null` when the SDK reads
 * none.
 *
 * iOS: `PlatformWalletManager.identityWalletState(for:)`. Android:
 * `PlatformWalletManager.identityWalletState(walletId)`.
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
 * `PlatformWalletManager.platformAddressProviderState(walletId)`.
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
 * iOS: `PlatformWalletManager.trackedAssetLocks(for:)`. Android:
 * `PlatformWalletManager.trackedAssetLocksSnapshot(walletId)`. On both, a
 * read that fails rejects with the SDK's error.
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
 * The transaction ids the wallet holds an InstantSend lock for, in display
 * order (see {@link Txid}).
 *
 * iOS: `PlatformWalletManager.instantSendLockTxids(for:)`. Android:
 * `PlatformWalletManager.instantSendLockTxids(walletId)`.
 */
export function instantSendLockTxids(managerId: ManagerId, walletId: WalletId): Promise<Txid[]> {
  return call(() => NativePlatform.instantSendLockTxids(managerId, walletId));
}

/**
 * The identities the wallet's identity manager holds that are not the
 * wallet's own.
 *
 * iOS: `PlatformWalletManager.identityManagerOutOfWalletIds(for:)`. Android:
 * `PlatformWalletManager.identityManagerOutOfWalletIds(walletId)`.
 */
export function identityManagerOutOfWalletIds(managerId: ManagerId, walletId: WalletId): Promise<IdentityId[]> {
  return call(() => NativePlatform.identityManagerOutOfWalletIds(managerId, walletId));
}

/**
 * The wallet's own identities in its identity manager, by registration
 * index.
 *
 * iOS: `PlatformWalletManager.identityManagerWalletIdentities(for:)`.
 * Android:
 * `PlatformWalletManager.identityManagerWalletIdentities(walletId)`.
 */
export function identityManagerWalletIdentities(
  managerId: ManagerId,
  walletId: WalletId,
): Promise<WalletIdentityRow[]> {
  return call(() => NativePlatform.identityManagerWalletIdentities(managerId, walletId));
}

// ---------------------------------------------------------------------------
// Event subscriptions
// ---------------------------------------------------------------------------

/** A document transition's action, as a document filter names it. */
export type DocumentActionName =
  | 'create'
  | 'replace'
  | 'delete'
  | 'transfer'
  | 'updatePrice'
  | 'purchase';

/**
 * One action a document filter matches, narrowed by every constraint it
 * carries (all of them must hold). The names are the web SDKs' own; the
 * clauses are JSON text, as {@link queryDocuments} takes its `where`, not
 * the web SDKs' `[field, operator, value]` arrays, so a 64-bit number in a
 * clause keeps its exact value.
 */
export interface DocumentActionMatch {
  action: DocumentActionName;
  /**
   * `create` and `replace`: clauses on the document data the transition
   * carries, as JSON text: an array of
   * `{"field": <name>, "operator": <op>, "value": <value>}` objects, the
   * form of {@link QueryDocumentsArgs.where}.
   */
  newDocumentWhere?: string;
  /** Clauses on the document as it was before the transition, in the same form. */
  originalDocumentWhere?: string;
  /** `transfer`: the recipient, `purchase`: the buyer, must be one of these identities (base58). */
  ownerIds?: string[];
  /**
   * `updatePrice`: a clause on the new price, as JSON text: one clause
   * without its field, `{"operator": "<=", "value": 100000}`.
   */
  price?: string;
}

/** Document transitions, in batch transitions, on one data contract. */
export interface DocumentEventsFilter {
  /** The data contract, base58. */
  dataContractId: string;
  /** Absent: every document type of the contract. */
  documentTypeName?: string;
  /** Only batches owned (signed) by this identity, base58. */
  batchOwnerId?: string;
  /**
   * Absent: every document transition on the contract, an erase included.
   * A filter that lists actions never delivers an erase.
   */
  actions?: DocumentActionMatch[];
}

/** Which side of a transition a watched address must be on. */
export type AddressRole = 'any' | 'sender' | 'recipient';

/** Transitions that name one of these Platform addresses on the `role` side. */
export interface AddressEventsFilter {
  /** Bech32m Platform addresses (DIP-18): `dash1…`, or `tdash1…` on testnet. */
  addresses: string[];
  /** Absent: the SDK's default, any side. */
  role?: AddressRole;
}

/**
 * One filter of a subscription, told apart by `type`, as the web SDKs have
 * it. A transition is delivered when it matches any filter of the
 * subscription.
 */
export type StateTransitionFilter =
  | ({ type: 'documents' } & DocumentEventsFilter)
  | ({ type: 'addresses' } & AddressEventsFilter);

/**
 * The settings of a subscription. Every field left out keeps the Rust SDK's
 * default for it; this package has no defaults of its own. The names are the
 * web SDKs'; 64-bit values are decimal strings here, as everywhere in this
 * package, where the web SDKs take a `bigint`.
 */
export interface SubscribeToEventsOptions {
  /**
   * The first block height to scan (inclusive): to continue after a restart,
   * the {@link EventSubscription.resumeHeight} saved from the last
   * subscription. Absent: a live start, after the newest block a proved read
   * of the network shows.
   */
  fromBlockHeight?: UInt64String;
  /** Streams read at once, each from its own node as far as the nodes allow. */
  sources?: number;
  /** A stream that sends nothing for this many milliseconds is resumed. */
  idleTimeoutMs?: UInt64String;
  /** The longest wait between reconnects, in milliseconds. */
  maxBackoffMs?: UInt64String;
  /** Failed attempts in a row, on every source, before an `interrupted` event. */
  interruptedAfterFailures?: number;
}

/**
 * A committed state transition that matched. Only transitions that executed
 * are delivered: a failed one never is, even one that was charged a fee
 * (which can still change the balance of an address it names).
 * `matchedFilters` and `matchedBatchPositions` are the node's word and are
 * not proved. Delivery is at least once, so key what is done with a
 * transition by `blockHeight` and `stateTransitionHash`.
 */
export interface StateTransitionSubscriptionEvent {
  type: 'stateTransition';
  /** Height of the block the transition executed in. */
  blockHeight: UInt64String;
  /** The block's time, in milliseconds since the Unix epoch. */
  blockTimeMs: UInt64String;
  /** The protocol version the block executed under. */
  protocolVersion: number;
  /** SHA-256 of the transition as the block holds it (its Tenderdash hash), 32 bytes, computed by the SDK. */
  stateTransitionHash: Hex;
  /**
   * The transition, serialized again by the SDK after decoding it. These are
   * not always the bytes the block holds (a block can hold a transition
   * apart from its signatures), so hashing them need not give
   * `stateTransitionHash`. The web SDKs' field of this name holds the
   * block's bytes.
   */
  stateTransitionBytes: Hex;
  /** Indexes, in the subscription's filters, of the filters the node matched. Not proved. */
  matchedFilters: number[];
  /** For a batch: positions of the document transitions the node matched. Not proved. */
  matchedBatchPositions: number[];
}

/**
 * Every match through `blockHeight` was delivered. Checkpoints only rise. The
 * subscription's {@link EventSubscription.resumeHeight} is then
 * `blockHeight + 1`: save it to continue after a restart.
 */
export interface CheckpointSubscriptionEvent {
  type: 'checkpoint';
  /** The highest fully scanned height. */
  blockHeight: UInt64String;
}

/**
 * No source can stream. Nothing comes until a `resumed` event: read what the
 * subscription watches another way meanwhile, for example with proved
 * queries on a timer. The SDK keeps reconnecting.
 */
export interface InterruptedSubscriptionEvent {
  type: 'interrupted';
}

/** A source streams again after an `interrupted` event; what was committed in between follows. */
export interface ResumedSubscriptionEvent {
  type: 'resumed';
}

/** One event of a subscription, told apart by `type`, as the web SDKs have it. */
export type SubscriptionEvent =
  | StateTransitionSubscriptionEvent
  | CheckpointSubscriptionEvent
  | InterruptedSubscriptionEvent
  | ResumedSubscriptionEvent;

/**
 * How a subscription ended, with its final resume height: save that height
 * and pass it as {@link SubscribeToEventsOptions.fromBlockHeight} to go on.
 *
 * - `removed`: {@link EventSubscription.remove} ended it.
 * - `managerClosed`: its manager closed ({@link closeManager}).
 * - `failed`: an SDK error ended it, `error` as every call of this package
 *   rejects with. The SDK's errors are terminal: open a new subscription
 *   from `resumeHeight`.
 */
export type EventSubscriptionEnd =
  | { kind: 'removed'; resumeHeight: UInt64String }
  | { kind: 'managerClosed'; resumeHeight: UInt64String }
  | { kind: 'failed'; error: DashSdkError; resumeHeight: UInt64String };

/** An open subscription, from {@link subscribeToEvents}. */
export interface EventSubscription {
  /**
   * The height to open the next subscription from: the highest checkpoint
   * + 1, at first the height the subscription started at. It never goes
   * down. While the subscription runs it is the SDK's value as of the last
   * event the listener received; once {@link EventSubscription.ended} has
   * resolved, the final one.
   */
  readonly resumeHeight: UInt64String;
  /**
   * Resolves once the subscription has ended, with how and its final resume
   * height. It never rejects: an SDK error that ended the subscription is
   * the `failed` outcome.
   */
  readonly ended: Promise<EventSubscriptionEnd>;
  /**
   * Cancels the subscription natively and stops delivery at once: the
   * listener is called no more. {@link EventSubscription.ended} then
   * resolves `removed`, or with the end that came first. Calling it again,
   * or after the end, does nothing.
   */
  remove(): void;
}

/**
 * Subscribes to committed state transitions that match any of `filters`
 * (protocol version 16), and calls `listener` with each event, in the order
 * the SDK gives them. Resolves once the subscription is open; rejects, as
 * every call of this package does, when the SDK refuses it: below protocol
 * version 16 the Rust SDK refuses it (`ProtocolVersionNotActive`), and it
 * refuses filters or settings it does not take (how many filters,
 * addresses, actions or clauses, and which combinations, are the Rust SDK's
 * to decide; this package checks none of them).
 *
 * What the events mean is the Rust SDK's: a `checkpoint` at height h says
 * every match through h was delivered; delivery is at least once; a failed
 * transition is never delivered; `interrupted` means no source can stream
 * until `resumed`.
 *
 * Delivery is one event at a time: native reads the next event from the SDK
 * only after `listener` has returned for the one before, so a slow listener
 * slows the read, and at most one event waits in between. So
 * {@link EventSubscription.resumeHeight} never passes an event the listener
 * did not receive. The listener is never called before this call resolves,
 * and never after {@link EventSubscription.remove}; a listener that throws
 * still gets the next event. The end reaches
 * {@link EventSubscription.ended}, never the listener.
 *
 * A subscription ends when it is removed, when its manager closes, on an SDK
 * error, and when React Native tears the module down (a JavaScript reload),
 * which cancels it natively with nothing reported.
 *
 * iOS: `SDK.subscribeToEvents(filters:fromBlockHeight:config:)`, then the
 * `PlatformEventSubscription` read with `for try await`.
 * Android: `Sdk.subscribeToEvents(filters, fromBlockHeight, config)`, then
 * `EventSubscription.events` collected.
 */
export function subscribeToEvents(
  managerId: ManagerId,
  filters: StateTransitionFilter[],
  options: SubscribeToEventsOptions,
  listener: (event: SubscriptionEvent) => void,
): Promise<EventSubscription> {
  return openEventSubscription(managerId, filters, options, listener);
}
