/**
 * Turbo Module spec of the native module `DashSdkSync`: the sync area
 * (`sync.ts`). Codegen generates the Objective-C++ protocol
 * `NativeDashSdkSyncSpec` and the Java base class
 * `org.dashfoundation.dashsdk.reactnative.NativeDashSdkSyncSpec`, which
 * `ios/DashSdkSync.mm` and `DashSdkSyncModule.kt` implement.
 *
 * The rules of `NativeDashSdk.ts` apply: object arguments are
 * `UnsafeObject`, required numbers are nullable (native refuses `null`),
 * results are plain shapes, and every promise rejects with code
 * `NATIVE_ERROR_CODE` and the `DashSdkErrorInfo` fields. Codegen accepts no
 * unions of object types, so `NativeSyncEvent` is one object with a `type`
 * string and every variant's fields optional; `sync.ts` names the variants.
 * A `...WithWaitResult` method resolves with a `WalletWriteResult` of
 * `tokens.ts`, a union codegen cannot declare, so its result is an
 * `UnsafeObject`.
 */
import type { CodegenTypes, TurboModule } from 'react-native';
import { TurboModuleRegistry } from 'react-native';

/** Plain shape of `SpvSubProgress`. */
export type NativeSpvSubProgress = {
  state: string;
  currentHeight: number;
  targetHeight: number;
  percentage: number;
};

/** Plain shape of `SpvSyncProgress`. */
export type NativeSpvSyncProgress = {
  overallState: string;
  overallPercentage: number;
  headers: NativeSpvSubProgress | null;
  filterHeaders: NativeSpvSubProgress | null;
  filters: NativeSpvSubProgress | null;
  masternodes: NativeSpvSubProgress | null;
};

/** Plain shape of `AddressBanInfo`. */
export type NativeAddressBanInfo = {
  address: string;
  banned: boolean;
  banCount: number;
  bannedUntilMs: string | null;
  reason: string | null;
};

/** Plain shape of `PlatformAddressWalletSyncResult`. */
export type NativePlatformAddressWalletSyncResult = {
  walletId: string;
  success: boolean;
  foundCount: number;
  absentCount: number;
  checkpointHeight: string;
  newSyncHeight: string;
  newSyncTimestamp: string;
  lastKnownRecentBlock: string;
  errorMessage: string | null;
};

/** Plain shape of `PlatformAddressSyncEvent`. */
export type NativePlatformAddressSyncEvent = {
  syncUnixSeconds: string;
  passId: string;
  walletResults: Array<NativePlatformAddressWalletSyncResult>;
};

/** Plain shape of `Masternode`. */
export type NativeMasternode = {
  proTxHash: string;
  hasRegistration: boolean;
  registrationHeight: number;
  orderIndex: number;
  typeIndex: number;
  isEvonode: boolean;
  revoked: boolean;
  revocationReason: number;
  status: number;
  txCount: number;
  collateralTxid: string | null;
  collateralVout: number;
  ownerKeyHash: string | null;
  votingKeyHash: string | null;
  serviceAddress: string | null;
  platformHTTPPort: number | null;
  ownerAddress: string | null;
  votingAddress: string | null;
  operatorPublicKey: string | null;
  platformNodeId: string | null;
  payoutAddress: string | null;
  operatorPseudoAddress: string | null;
  platformNodeAddress: string | null;
  operatorInWallet: boolean;
  operatorAccountType: number;
  operatorKeyIndex: number;
  platformInWallet: boolean;
  platformAccountType: number;
  platformKeyIndex: number;
  platformOwnershipChecked: boolean;
  source: string;
  label: string | null;
};

/** Plain shape of `MasternodeWithdrawalKeys`. */
export type NativeMasternodeWithdrawalKeys = {
  ownerKeyIndex: number | null;
  transferKeyInWallet: boolean;
  payoutAddress: string | null;
  canWithdraw: boolean;
  canChooseDestination: boolean;
  preferredSigningKey: string | null;
};

/** Plain shape of `MasternodeLocateMatch`. */
export type NativeMasternodeLocateMatch = {
  proTxHash: string;
  serviceAddress: string | null;
  platformHTTPPort: number | null;
  operatorPublicKey: string;
  votingKeyId: string;
  platformNodeId: string | null;
  isValid: boolean;
  isEvonode: boolean;
  matchedBy: string;
  matchedKeys: Array<string>;
  inWalletId: string | null;
  alreadyTracked: boolean;
};

/** Plain shape of `MasternodeLocateResult`. */
export type NativeMasternodeLocateResult = {
  matches: Array<NativeMasternodeLocateMatch>;
  platformLookup: string;
  platformError: string | null;
};

/** Plain shape of `MasternodeCapabilities`. */
export type NativeMasternodeCapabilities = {
  canWithdraw: boolean;
  canVote: boolean;
  canUpdateService: boolean;
  identifiesPlatformNode: boolean;
};

/**
 * Plain shape of `SyncEvent`: `type` names the variant and only that
 * variant's fields are set.
 */
export type NativeSyncEvent = {
  type: string;
  managerId: string;
  overallState?: string;
  overallPercentage?: number;
  headers?: NativeSpvSubProgress | null;
  filterHeaders?: NativeSpvSubProgress | null;
  filters?: NativeSpvSubProgress | null;
  masternodes?: NativeSpvSubProgress | null;
  unixSeconds?: string | null;
  walletId?: string;
  success?: boolean;
  foundCount?: number;
  absentCount?: number;
  checkpointHeight?: string;
  newSyncHeight?: string;
  newSyncTimestamp?: string;
  lastKnownRecentBlock?: string;
  errorMessage?: string | null;
  syncUnixSeconds?: string;
  walletCount?: number;
  passId?: string;
};

export interface Spec extends TurboModule {
  /** This module's event stream; native emits a `NativeSyncEvent` per event. */
  readonly onEvent: CodegenTypes.EventEmitter<NativeSyncEvent>;

  // Core SPV
  startSpv(managerId: string, config: CodegenTypes.UnsafeObject): Promise<void>;
  stopSpv(managerId: string): Promise<void>;
  isSpvRunning(managerId: string): Promise<boolean>;
  spvSyncProgress(managerId: string): Promise<NativeSpvSyncProgress>;
  spvTipUnixSeconds(managerId: string): Promise<string | null>;
  clearSpvStorage(managerId: string): Promise<void>;
  rescanSpvFilters(managerId: string, walletId: string, fromHeight: number | null): Promise<void>;
  resyncWallet(managerId: string, walletId: string): Promise<void>;
  addressBanInfo(managerId: string): Promise<Array<NativeAddressBanInfo>>;

  // Platform address sync
  startPlatformAddressSync(managerId: string): Promise<void>;
  stopPlatformAddressSync(managerId: string): Promise<void>;
  isPlatformAddressSyncRunning(managerId: string): Promise<boolean>;
  isPlatformAddressSyncing(managerId: string): Promise<boolean>;
  syncPlatformAddressNow(managerId: string): Promise<string>;
  resetPlatformAddressSyncState(managerId: string): Promise<void>;
  lastPlatformAddressSyncUnixSeconds(managerId: string): Promise<string>;
  lastPlatformAddressSyncEvent(managerId: string): Promise<NativePlatformAddressSyncEvent | null>;

  // State transition watch
  isStateTransitionWatchRunning(managerId: string): Promise<boolean>;
  isStateTransitionWatchStreaming(managerId: string): Promise<boolean>;
  // `enabled` is nullable only so native can refuse what is not a boolean,
  // as it does for required numbers.
  setStreamPlatformAddresses(managerId: string, enabled: boolean | null): Promise<void>;
  streamsPlatformAddresses(managerId: string): Promise<boolean>;

  // DashPay sync status
  isDashPaySyncRunning(managerId: string): Promise<boolean>;
  isDashPaySyncing(managerId: string): Promise<boolean>;
  dashPayLastSyncUnixSeconds(managerId: string): Promise<string>;

  // Shielded sync status
  isShieldedSyncRunning(managerId: string): Promise<boolean>;
  isShieldedSyncing(managerId: string): Promise<boolean>;
  lastShieldedSyncUnixSeconds(managerId: string): Promise<string>;

  // Masternodes
  masternodes(managerId: string, walletId: string): Promise<Array<NativeMasternode>>;
  masternodeWithdrawalKeys(
    managerId: string,
    walletId: string,
    proTxHash: string,
    ownerKeyIndexHint: number | null,
  ): Promise<NativeMasternodeWithdrawalKeys>;
  masternodeWithdraw(
    managerId: string,
    walletId: string,
    proTxHash: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<string>;
  masternodeWithdrawWithWaitResult(
    managerId: string,
    walletId: string,
    proTxHash: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
  masternodeProTxHashes(managerId: string, votingKeyId: string): Promise<Array<string>>;

  // Tracked masternodes. `query` and `key` can be a private key: native
  // never logs, stores or repeats them (see `sync.ts`).
  trackedMasternodesAreDurable(managerId: string): Promise<boolean>;
  // `searchPlatform` is nullable only so native can refuse what is not a
  // boolean, as it does for required numbers.
  locateMasternode(
    managerId: string,
    query: string,
    searchPlatform: boolean | null,
  ): Promise<NativeMasternodeLocateResult>;
  trackMasternode(managerId: string, proTxHash: string, label: string | null): Promise<NativeMasternode>;
  untrackMasternode(managerId: string, proTxHash: string): Promise<boolean>;
  setTrackedMasternodeLabel(managerId: string, proTxHash: string, label: string | null): Promise<void>;
  trackedMasternodes(managerId: string): Promise<Array<NativeMasternode>>;
  refreshTrackedMasternode(managerId: string, proTxHash: string): Promise<NativeMasternode>;
  verifyMasternodeKey(managerId: string, proTxHash: string, role: string, key: string): Promise<string>;
  trackedMasternodeWithdraw(managerId: string, args: CodegenTypes.UnsafeObject): Promise<string>;
  trackedMasternodeWithdrawWithWaitResult(
    managerId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
  masternodeCapabilities(roles: Array<string>): Promise<NativeMasternodeCapabilities>;
}

export default TurboModuleRegistry.getEnforcing<Spec>('DashSdkSync');
