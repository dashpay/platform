/**
 * Turbo Module spec of the native module `DashSdkPlatform`: the platform area
 * (`platform.ts`): Platform's system queries, blocks and transition status,
 * event subscriptions, the SDK's settings and status, and the diagnostics of
 * the local stores and of the wallets in memory. Codegen generates the Objective-C++ protocol
 * `NativeDashSdkPlatformSpec` and the Java base class
 * `org.dashfoundation.dashsdk.reactnative.NativeDashSdkPlatformSpec`, which
 * `ios/DashSdkPlatform.mm` and `DashSdkPlatformModule.kt` implement.
 *
 * The rules of `NativeDashSdk.ts` apply: object arguments are
 * `UnsafeObject`, required numbers are nullable (native refuses `null`),
 * results are plain shapes, and every promise rejects with code
 * `NATIVE_ERROR_CODE` and the `DashSdkErrorInfo` fields.
 *
 * A result the SDKs return as untyped JSON (Swift `[String: Any]` or
 * `[[String: Any]]`, Kotlin a JSON string) is JSON text here, a `string`:
 * iOS writes the Swift SDK's answer back as JSON, Android passes the Kotlin
 * SDK's text on unchanged. Neither parses it into React Native values, which
 * would turn 64-bit numbers into doubles.
 */
import type { CodegenTypes, TurboModule } from 'react-native';
import { TurboModuleRegistry } from 'react-native';

/** Plain shape of `ProtocolVersionInfo`. */
export type NativeProtocolVersionInfo = {
  verifiedVersion: number | null;
  effectiveVersion: number;
  maximumSupportedVersion: number;
  newerProtocolAvailable: boolean;
  zeroPriceIsFree: boolean | null;
};

/** Plain shape of `PlatformBlockTransaction`. */
export type NativePlatformBlockTransaction = {
  hash: string;
  code: number;
  executed: boolean;
  gasUsed: string;
  resultData: string;
  type: string;
  ownerId: string | null;
};

/** Plain shape of `PlatformBlock`. */
export type NativePlatformBlock = {
  height: string;
  hash: string;
  timeMs: string;
  coreChainLockedHeight: number;
  appHash: string;
  proposerProTxHash: string;
  transactions: Array<NativePlatformBlockTransaction>;
};

/** Plain shape of `PlatformBlocks`. */
export type NativePlatformBlocks = {
  proved: boolean;
  blocks: Array<NativePlatformBlock>;
};

/** Plain shape of `OwnerTransactionsInBlock`. */
export type NativeOwnerTransactionsInBlock = {
  proved: boolean;
  height: string;
  transactions: Array<NativePlatformBlockTransaction>;
};

/** Plain shape of `NodeReportedTransitionError`. */
export type NativeNodeReportedTransitionError = {
  code: number;
  message: string;
  consensusError: string | null;
};

/** Plain shape of `NodeTransitionStatus`: `status` is `committed`, `pending` or `unknown`. */
export type NativeNodeTransitionStatus = {
  proved: boolean;
  status: string;
  height: string | null;
  error: NativeNodeReportedTransitionError | null;
  nodeHeight: string | null;
};

/**
 * Plain shape of `TransitionStatusByHash`: `status` is `inBlock`,
 * `committedNotProved`, `committedRefuted`, `pending` or `unknown`.
 */
export type NativeTransitionStatusByHash = {
  proved: boolean;
  status: string;
  blockHeight: string | null;
  blockHash: string | null;
  blockTimeMs: string | null;
  transaction: NativePlatformBlockTransaction | null;
  height: string | null;
  error: NativeNodeReportedTransitionError | null;
  nodeHeight: string | null;
};

/** Plain shape of `SdkStatus`. */
export type NativeSdkStatus = {
  version: string;
  network: string;
  mode: string;
  quorumSource: string | null;
  quorumCount: number;
};

/** Plain shape of `KeychainItem`. */
export type NativeKeychainItem = {
  service: string;
  account: string;
  createdAtMs: string | null;
  modifiedAtMs: string | null;
  accessibleLevel: string | null;
  synchronizable: boolean;
  label: string | null;
  itemDescription: string | null;
  comment: string | null;
  creator: string | null;
  genericMetadata: string | null;
  genericDataBytes: number;
};

/** Plain shape of `DataStatistics`. */
export type NativeDataStatistics = {
  identities: string;
  documents: string;
  contracts: string;
  tokenBalances: string;
};

/** Plain shape of `StorageCount`. */
export type NativeStorageCount = {
  model: string;
  count: string;
};

/** Plain shape of `InMemoryWalletSummary`. */
export type NativeInMemoryWalletSummary = {
  identitiesCount: number;
  watchedCount: number;
  lastScannedIndex: number;
  trackedAssetLocksCount: number;
};

/** Plain shape of `InMemoryIdentityState`. */
export type NativeInMemoryIdentityState = {
  identityId: string;
  index: number;
  watched: boolean;
  status: string;
};

/** Plain shape of `PlatformAddressSyncConfigSnapshot`. */
export type NativePlatformAddressSyncConfigSnapshot = {
  intervalSeconds: string;
  watchListSize: number;
  lastEventUnixSeconds: string;
};

/** Plain shape of `IdentitySyncConfigSnapshot`. */
export type NativeIdentitySyncConfigSnapshot = {
  intervalSeconds: string;
  queueDepth: number;
};

/** Plain shape of `CoreWalletStateSnapshot`. */
export type NativeCoreWalletStateSnapshot = {
  syncedHeight: number;
  lastProcessedHeight: number;
};

/** Plain shape of `IdentityWalletStateSnapshot`. */
export type NativeIdentityWalletStateSnapshot = {
  lastScannedIndex: number;
  scanPending: boolean;
};

/** Plain shape of `PlatformAddressProviderStateSnapshot`. */
export type NativePlatformAddressProviderStateSnapshot = {
  initialized: boolean;
  accountsWatched: number;
  foundCount: number;
  knownBalancesCount: number;
  watermarkHeight: number;
};

/** Plain shape of `TrackedAssetLockSnapshot`. */
export type NativeTrackedAssetLockSnapshot = {
  outpointTxid: string;
  outpointVout: number;
  lockType: number;
  status: number;
  registrationIndex: number;
  instantLockPresent: boolean;
  chainLockHeight: number;
  identityRecipient: string | null;
  identityRecipientUnassigned: boolean;
};

/** Plain shape of `WalletIdentityRow`. */
export type NativeWalletIdentityRow = {
  registrationIndex: number;
  identityId: string;
};

/**
 * One event of an event subscription (`EventSubscription` in `platform.ts`),
 * for the `subscriptionId` JavaScript gave `subscribeToEvents`. `type` is
 * `stateTransition`, `checkpoint`, `interrupted` or `resumed`, as the SDK
 * gave it, or `ended`, the last event of a subscription that opened; only
 * the fields of its type are set. Codegen accepts no unions of object types,
 * so the variants share this one shape and `platform.ts` names them.
 */
export type NativeSubscriptionEvent = {
  type: string;
  subscriptionId: string;
  /**
   * The SDK's resume height, read right after this event was read (for
   * `ended`, once more after the subscription ended).
   */
  resumeHeight: string;
  blockHeight?: string;
  blockTimeMs?: string;
  protocolVersion?: number;
  stateTransitionHash?: string;
  stateTransitionBytes?: string;
  matchedFilters?: Array<number>;
  matchedBatchPositions?: Array<number>;
  /** `ended` only: `removed`, `managerClosed` or `failed`. */
  reason?: string;
  /**
   * `ended` with `failed` only: a `DashSdkErrorInfo` (`types.ts`), built by
   * the shared error code of each platform. Untyped here, as in
   * `NativeDashSdkShielded.ts`, so a field the shared error shape gains
   * reaches it without a change to this spec.
   */
  error?: CodegenTypes.UnsafeObject | null;
};

export interface Spec extends TurboModule {
  /**
   * The events of every open event subscription of this module, each naming
   * its `subscriptionId`. Not fanned in to `addListener`: `platform.ts`
   * gives each subscription's events to its own listener.
   */
  readonly onEvent: CodegenTypes.EventEmitter<NativeSubscriptionEvent>;

  // Protocol and version
  getProtocolVersionUpgradeState(managerId: string): Promise<string | null>;
  getProtocolVersionUpgradeVoteStatus(
    managerId: string,
    startProTxHash: string | null,
    count: number | null,
  ): Promise<string | null>;
  protocolVersionInfo(managerId: string): Promise<NativeProtocolVersionInfo>;

  // Epochs and blocks
  getEpochsInfo(managerId: string, args: CodegenTypes.UnsafeObject): Promise<string | null>;
  getCurrentEpoch(managerId: string): Promise<string | null>;
  getFinalizedEpochInfos(managerId: string, args: CodegenTypes.UnsafeObject): Promise<string>;
  getEvonodesProposedEpochBlocksByIds(
    managerId: string,
    epoch: number | null,
    ids: Array<string>,
  ): Promise<string | null>;
  getEvonodesProposedEpochBlocksByRange(
    managerId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<string | null>;
  getBlocks(managerId: string, startHeight: string, count: number | null): Promise<NativePlatformBlocks>;
  getOwnerTransactionsInBlock(
    managerId: string,
    height: string,
    ownerId: string,
  ): Promise<NativeOwnerTransactionsInBlock>;

  // System
  getStatus(managerId: string): Promise<string>;
  getTotalCreditsInPlatform(managerId: string): Promise<string | null>;
  getCurrentQuorumsInfo(managerId: string): Promise<string | null>;
  getPrefundedSpecializedBalance(managerId: string, id: string): Promise<string | null>;
  getRecentStateTransitionStatus(managerId: string, transitionHash: string): Promise<NativeNodeTransitionStatus>;
  getStateTransitionStatusByHash(managerId: string, transitionHash: string): Promise<NativeTransitionStatusByHash>;

  // The SDK
  getSdkStatus(managerId: string): Promise<NativeSdkStatus>;
  quorumSource(managerId: string): Promise<string>;
  setQuorumMode(managerId: string, mode: string): Promise<void>;
  sdkVersion(): Promise<string>;
  hasShielded(): Promise<boolean>;

  // Keychain and keystore
  keychainService(): Promise<string>;
  listKeychainItems(service: string): Promise<Array<NativeKeychainItem>>;
  listWalletStorageEntryNames(managerId: string): Promise<Array<string>>;

  // Local data
  getDataStatistics(managerId: string): Promise<NativeDataStatistics>;
  countDataCategory(managerId: string, category: string): Promise<string>;
  clearDataCategory(managerId: string, category: string): Promise<void>;
  clearAllData(managerId: string): Promise<void>;
  storageCounts(managerId: string): Promise<Array<NativeStorageCount>>;

  // Wallets in memory
  inMemorySummary(managerId: string, walletId: string): Promise<NativeInMemoryWalletSummary>;
  inMemoryIdentityIds(managerId: string, walletId: string): Promise<Array<string>>;
  inMemoryWatchedIdentityIds(managerId: string, walletId: string): Promise<Array<string>>;
  inMemoryIdentityStates(managerId: string, walletId: string): Promise<Array<NativeInMemoryIdentityState>>;
  listWalletIdsAtomic(managerId: string): Promise<Array<string>>;
  platformAddressSyncConfigSnapshot(managerId: string): Promise<NativePlatformAddressSyncConfigSnapshot | null>;
  identitySyncConfigSnapshot(managerId: string): Promise<NativeIdentitySyncConfigSnapshot | null>;
  coreWalletState(managerId: string, walletId: string): Promise<NativeCoreWalletStateSnapshot | null>;
  identityWalletState(managerId: string, walletId: string): Promise<NativeIdentityWalletStateSnapshot | null>;
  platformAddressProviderState(
    managerId: string,
    walletId: string,
  ): Promise<NativePlatformAddressProviderStateSnapshot | null>;
  trackedAssetLocksInMemory(managerId: string, walletId: string): Promise<Array<NativeTrackedAssetLockSnapshot>>;
  instantSendLockTxids(managerId: string, walletId: string): Promise<Array<string>>;
  identityManagerOutOfWalletIds(managerId: string, walletId: string): Promise<Array<string>>;
  identityManagerWalletIdentities(managerId: string, walletId: string): Promise<Array<NativeWalletIdentityRow>>;

  // Event subscriptions. `subscribeToEvents` resolves the resume height once
  // the subscription is open; its events then arrive on `onEvent`, one at a
  // time: native reads the next one only after JavaScript has acknowledged
  // the one before (`acknowledgeSubscriptionEvent`). The last two are the
  // subscription object's plumbing, not exported functions: an unknown id
  // is ignored.
  subscribeToEvents(
    managerId: string,
    subscriptionId: string,
    filters: Array<CodegenTypes.UnsafeObject>,
    options: CodegenTypes.UnsafeObject,
  ): Promise<string>;
  acknowledgeSubscriptionEvent(subscriptionId: string): void;
  cancelSubscription(subscriptionId: string): void;
}

export default TurboModuleRegistry.getEnforcing<Spec>('DashSdkPlatform');
