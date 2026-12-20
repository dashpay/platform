/**
 * Turbo Module spec of the native module `DashSdkPlatform`: the platform area
 * (`platform.ts`): Platform's system queries, blocks and transition status,
 * the SDK's settings and status, and the diagnostics of the local stores and
 * of the wallets in memory. Codegen generates the Objective-C++ protocol
 * `NativeDashSdkPlatformSpec` and the Java base class
 * `org.dashfoundation.dashsdk.reactnative.NativeDashSdkPlatformSpec`, which
 * `ios/DashSdkPlatform.mm` and `DashSdkPlatformModule.kt` implement.
 *
 * The rules of `NativeDashSdk.ts` apply: object arguments are
 * `UnsafeObject`, required numbers are nullable (native refuses `null`),
 * results are plain shapes, and every promise rejects with code
 * `NATIVE_ERROR_CODE` and the `DashSdkErrorInfo` fields.
 *
 * A result the SDKs return as untyped JSON (Swift `[String: Any]`, Kotlin a
 * JSON string) is `UnsafeMixed` here: native resolves it parsed, as plain
 * objects, arrays, strings, numbers, booleans and `null`; `platform.ts`
 * types it `JsonValue`.
 */
import type { CodegenTypes, TurboModule } from 'react-native';
import { TurboModuleRegistry } from 'react-native';

/** Plain shape of `ProtocolVersionInfo`. */
export type NativeProtocolVersionInfo = {
  verifiedVersion: number | null;
  effectiveVersion: number;
  maximumSupportedVersion: number;
  newerProtocolAvailable: boolean;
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

export interface Spec extends TurboModule {
  // Protocol and version
  getProtocolVersionUpgradeState(managerId: string): Promise<CodegenTypes.UnsafeMixed>;
  getProtocolVersionUpgradeVoteStatus(
    managerId: string,
    startProTxHash: string | null,
    count: number | null,
  ): Promise<CodegenTypes.UnsafeMixed>;
  protocolVersionInfo(managerId: string): Promise<NativeProtocolVersionInfo>;

  // Epochs and blocks
  getEpochsInfo(managerId: string, args: CodegenTypes.UnsafeObject): Promise<CodegenTypes.UnsafeMixed>;
  getCurrentEpoch(managerId: string): Promise<CodegenTypes.UnsafeMixed>;
  getFinalizedEpochInfos(managerId: string, args: CodegenTypes.UnsafeObject): Promise<CodegenTypes.UnsafeMixed>;
  getEvonodesProposedEpochBlocksByIds(
    managerId: string,
    epoch: number | null,
    ids: Array<string>,
  ): Promise<CodegenTypes.UnsafeMixed>;
  getEvonodesProposedEpochBlocksByRange(
    managerId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeMixed>;
  getBlocks(managerId: string, startHeight: string, count: number | null): Promise<NativePlatformBlocks>;
  getOwnerTransactionsInBlock(
    managerId: string,
    height: string,
    ownerId: string,
  ): Promise<NativeOwnerTransactionsInBlock>;

  // System
  getStatus(managerId: string): Promise<CodegenTypes.UnsafeMixed>;
  getTotalCreditsInPlatform(managerId: string): Promise<string | null>;
  getCurrentQuorumsInfo(managerId: string): Promise<CodegenTypes.UnsafeMixed>;
  getPrefundedSpecializedBalance(managerId: string, id: string): Promise<CodegenTypes.UnsafeMixed>;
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
  trackedAssetLocks(managerId: string, walletId: string): Promise<Array<NativeTrackedAssetLockSnapshot>>;
  instantSendLockTxids(managerId: string, walletId: string): Promise<Array<string>>;
  identityManagerOutOfWalletIds(managerId: string, walletId: string): Promise<Array<string>>;
  identityManagerWalletIdentities(managerId: string, walletId: string): Promise<Array<NativeWalletIdentityRow>>;
}

export default TurboModuleRegistry.getEnforcing<Spec>('DashSdkPlatform');
