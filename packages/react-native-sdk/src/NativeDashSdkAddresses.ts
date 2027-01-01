/**
 * Turbo Module spec of the native module `DashSdkAddresses`: the Platform
 * address area (`addresses.ts`). Codegen generates the Objective-C++
 * protocol `NativeDashSdkAddressesSpec` and the Java base class
 * `org.dashfoundation.dashsdk.reactnative.NativeDashSdkAddressesSpec`, which
 * `ios/DashSdkAddresses.mm` and `DashSdkAddressesModule.kt` implement.
 *
 * The rules of `NativeDashSdk.ts` apply: object arguments are
 * `UnsafeObject` (their fields are those of the public type named in the
 * function's doc comment in `addresses.ts`), an array of objects is an array
 * of `UnsafeObject`, required numbers and booleans are nullable (native
 * refuses `null`), results are plain shapes, and every promise rejects with
 * code `NATIVE_ERROR_CODE` and the `DashSdkErrorInfo` fields. A tagged
 * union of `addresses.ts` is one object here with a `kind` string and every
 * variant's fields optional.
 * A `...WithWaitResult` method resolves with a `WalletWriteResult` or a
 * `WalletWriteEvidenceResult` of `tokens.ts`, a union codegen cannot
 * declare, so its result is an `UnsafeObject`.
 */
import type { CodegenTypes, TurboModule } from 'react-native';
import { TurboModuleRegistry } from 'react-native';

/** Plain shape of `PlatformAddressRow`. */
export type NativePlatformAddressRow = {
  address: string;
  addressType: number;
  addressHash: string;
  publicKey: string;
  accountIndex: number;
  addressIndex: number;
  derivationPath: string;
  isUsed: boolean;
  balance: string;
  nonce: number;
  firstSeenHeight: number;
  lastSeenHeight: string;
  createdAtMs: string;
  lastUpdatedMs: string;
};

/** Plain shape of `PlatformAddressBalance`. */
export type NativePlatformAddressBalance = {
  addressType: number;
  hash: string;
  credits: string;
};

/** Plain shape of `PlatformAddressMinAmounts`. */
export type NativePlatformAddressMinAmounts = {
  minInput: string;
  minOutput: string;
};

/** Plain shape of `WithdrawalPayout`. */
export type NativeWithdrawalPayout = {
  coreFee: string;
  payout: string;
  minimum: string;
};

/** Plain shape of `PlatformAddressBalanceChange`: `kind` is `set` or `added`. */
export type NativePlatformAddressBalanceChange = {
  kind: string;
  credits: string;
};

/** Plain shape of `PlatformAddressBalanceHistoryEntry`. */
export type NativePlatformAddressBalanceHistoryEntry = {
  blockHeight: string;
  addressType: number;
  hash: string;
  address: string;
  change: NativePlatformAddressBalanceChange;
};

/** Plain shape of `PlatformAddressCreditAddition`. */
export type NativePlatformAddressCreditAddition = {
  blockHeight: string;
  credits: string;
};

/** Plain shape of `PlatformAddressCompactedChange`: `kind` is `setFinal` (with `credits`) or `additions` (with `total` and `entries`). */
export type NativePlatformAddressCompactedChange = {
  kind: string;
  credits?: string;
  total?: string;
  entries?: Array<NativePlatformAddressCreditAddition>;
};

/** Plain shape of `PlatformAddressCompactedHistoryEntry`. */
export type NativePlatformAddressCompactedHistoryEntry = {
  startBlockHeight: string;
  endBlockHeight: string;
  addressType: number;
  hash: string;
  address: string;
  change: NativePlatformAddressCompactedChange;
};

/** Plain shape of `PlatformAddressBalanceHistory`. */
export type NativePlatformAddressBalanceHistory = {
  recent: Array<NativePlatformAddressBalanceHistoryEntry>;
  compacted: Array<NativePlatformAddressCompactedHistoryEntry>;
  provedHeight: string;
};

/** Plain shape of `PlatformAddressUpdatedBalance`. */
export type NativePlatformAddressUpdatedBalance = {
  addressType: number;
  hash: string;
  balance: string;
  nonce: number | null;
  accountIndex: number | null;
  addressIndex: number | null;
};

/** Plain shape of `PlatformWithdrawalPreflight`. */
export type NativePlatformWithdrawalPreflight = {
  canWithdraw: boolean;
  netWithdrawable: string;
  estimatedFee: string;
  reason: string | null;
  inputCount: number | null;
  minWithdrawable: string | null;
  maxWithdrawable: string | null;
};

/** Plain shape of `AssetLockRow`. */
export type NativeAssetLockRow = {
  outPointHex: string;
  transactionBytes: string;
  fundingTypeRaw: number;
  identityIndexRaw: number;
  accountIndexRaw: number;
  amountDuffs: string;
  statusRaw: number;
  proofBytes: string | null;
  recipientPlatformAddressHash: string | null;
  recipientPlatformAddressType: number | null;
  recipientIsExternal: boolean | null;
  operationId: string | null;
  shieldedRecipientRaw43: string | null;
  identityRecipientId: string | null;
  createdAtMs: string;
  updatedAtMs: string;
};

/** Plain shape of `PostQuantumAddress`. */
export type NativePostQuantumAddress = {
  hash: string;
  destination: string;
  bech32m: string;
};

/** Plain shape of `PostQuantumAddressFunds`. */
export type NativePostQuantumAddressFunds = {
  balance: string;
  nonce: number;
  asOfHeight: string;
};

/** Plain shape of `PostQuantumAddressRecord`. */
export type NativePostQuantumAddressRecord = {
  address: NativePostQuantumAddress;
  accountIndex: number;
  keyClass: number;
  keyType: number;
  addressIndex: number;
  funds: NativePostQuantumAddressFunds | null;
  isUsed: boolean;
};

/** Plain shape of `PostQuantumBalance`. */
export type NativePostQuantumBalance = {
  proven: string;
  unprovenAddresses: string;
};

/** Plain shape of `PostQuantumDiscovery`, without `isComplete`, which JavaScript reads from `end`. */
export type NativePostQuantumDiscovery = {
  end: string;
  derived: string;
  passes: number;
  showsEveryCredit: boolean;
};

/** Plain shape of `PlatformAddressInfo`. */
export type NativePlatformAddressInfo = {
  address: string;
  nonce: number;
  balance: string;
};

/** Plain shape of `PlatformAddressInfoEntry`. */
export type NativePlatformAddressInfoEntry = {
  address: string;
  found: boolean;
  nonce: number | null;
  balance: string | null;
};

/** Plain shape of `AddressStoredPublicKey`. */
export type NativeAddressStoredPublicKey = {
  keyType: number;
  data: string;
};

/** Plain shape of `AddressPublicKeyEntry`. */
export type NativeAddressPublicKeyEntry = {
  address: string;
  publicKey: NativeAddressStoredPublicKey | null;
};

/** Plain shape of `AddressTreeElement`. */
export type NativeAddressTreeElement = {
  key: string;
  nonce: number;
  balance: string;
};

/** Plain shape of `AddressLeafBoundary`. */
export type NativeAddressLeafBoundary = {
  key: string;
  hash: string;
  estimatedCount: string;
};

/** Plain shape of `AddressTrunkState`. */
export type NativeAddressTrunkState = {
  checkpointHeight: string;
  elements: Array<NativeAddressTreeElement>;
  leafBoundaries: Array<NativeAddressLeafBoundary>;
};

/** Plain shape of `AddressBranchState`. */
export type NativeAddressBranchState = {
  elements: Array<NativeAddressTreeElement>;
  leafBoundaries: Array<NativeAddressLeafBoundary>;
};

/** Plain shape of `AddressBalanceChange`: `operation` is `set` or `add`. */
export type NativeAddressBalanceChange = {
  address: string;
  operation: string;
  credits: string;
};

/** Plain shape of `AddressBlockBalanceChanges`. */
export type NativeAddressBlockBalanceChanges = {
  blockHeight: string;
  changes: Array<NativeAddressBalanceChange>;
};

/** Plain shape of `AddressCompactedOperation`: `kind` is `set` (with `credits`) or `add` (with `entries`). */
export type NativeAddressCompactedOperation = {
  kind: string;
  credits?: string;
  entries?: Array<NativePlatformAddressCreditAddition>;
};

/** Plain shape of `AddressCompactedChange`. */
export type NativeAddressCompactedChange = {
  address: string;
  operation: NativeAddressCompactedOperation;
};

/** Plain shape of `AddressCompactedBlockRange`. */
export type NativeAddressCompactedBlockRange = {
  startBlockHeight: string;
  endBlockHeight: string;
  changes: Array<NativeAddressCompactedChange>;
};

export interface Spec extends TurboModule {
  // The wallet's Platform addresses
  platformAddresses(managerId: string, walletId: string): Promise<Array<NativePlatformAddressRow>>;
  platformAddressBalances(managerId: string, walletId: string): Promise<Array<NativePlatformAddressBalance>>;
  platformAddressTotalCredits(managerId: string, walletId: string): Promise<string>;
  platformAddressMinAmounts(managerId: string, walletId: string): Promise<NativePlatformAddressMinAmounts>;
  platformAddressBalanceHistory(
    managerId: string,
    walletId: string,
    includeCompacted: boolean | null,
    minProvedHeight: string,
  ): Promise<NativePlatformAddressBalanceHistory>;

  // Transfers between Platform addresses
  transferPlatformCredits(
    managerId: string,
    walletId: string,
    accountIndex: number | null,
    outputs: Array<CodegenTypes.UnsafeObject>,
  ): Promise<Array<NativePlatformAddressUpdatedBalance>>;
  transferPlatformCreditsToDestinations(
    managerId: string,
    walletId: string,
    accountIndex: number | null,
    destinations: Array<CodegenTypes.UnsafeObject>,
  ): Promise<Array<NativePlatformAddressUpdatedBalance>>;

  // Withdrawals to Core
  defaultWithdrawalCoreFeePerByte(): Promise<number>;
  withdrawalPayout(
    managerId: string,
    amountCredits: string,
    coreFeePerByte: number | null,
  ): Promise<NativeWithdrawalPayout>;
  nextCoreReceiveAddress(managerId: string, walletId: string, accountIndex: number | null): Promise<string>;
  preflightPlatformWithdrawal(
    managerId: string,
    walletId: string,
    accountIndex: number | null,
    coreFeePerByte: number | null,
  ): Promise<NativePlatformWithdrawalPreflight>;
  preflightPlatformWithdrawalAmount(
    managerId: string,
    walletId: string,
    accountIndex: number | null,
    amount: string,
    coreFeePerByte: number | null,
  ): Promise<NativePlatformWithdrawalPreflight>;
  preflightPlatformWithdrawalReason(
    managerId: string,
    walletId: string,
    accountIndex: number | null,
    coreFeePerByte: number | null,
  ): Promise<string | null>;
  withdrawPlatformCredits(
    managerId: string,
    walletId: string,
    accountIndex: number | null,
    coreAddress: string,
    coreFeePerByte: number | null,
  ): Promise<Array<NativePlatformAddressUpdatedBalance>>;
  withdrawPlatformCreditsAmount(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<Array<NativePlatformAddressUpdatedBalance>>;

  // Funding from a Core asset lock
  fundPlatformAddressesFromAssetLock(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<Array<NativePlatformAddressUpdatedBalance>>;
  fundPlatformAddressesFromAssetLockToDestinations(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<Array<NativePlatformAddressUpdatedBalance>>;
  fundPlatformAddressesFromAssetLockToDestinationsWithWaitResult(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
  resumeFundPlatformAddressesFromAssetLock(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<Array<NativePlatformAddressUpdatedBalance>>;
  resumeFundPlatformAddressesFromAssetLockToDestinations(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<Array<NativePlatformAddressUpdatedBalance>>;
  resumeFundPlatformAddressesFromAssetLockToDestinationsWithWaitResult(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
  walletAssetLocks(managerId: string, walletId: string): Promise<Array<NativeAssetLockRow>>;

  // Post-quantum (P2PQKH) addresses
  postQuantumAddresses(managerId: string, walletId: string): Promise<Array<NativePostQuantumAddressRecord>>;
  postQuantumBalance(managerId: string, walletId: string): Promise<NativePostQuantumBalance>;
  postQuantumAddressesAwaitingStorage(
    managerId: string,
    walletId: string,
  ): Promise<Array<NativePostQuantumAddress>>;
  postQuantumReceiveAddress(
    managerId: string,
    walletId: string,
    options: CodegenTypes.UnsafeObject,
  ): Promise<NativePostQuantumAddress>;
  postQuantumAddressesToDerive(
    managerId: string,
    walletId: string,
    options: CodegenTypes.UnsafeObject,
  ): Promise<string>;
  derivePostQuantumAddresses(
    managerId: string,
    walletId: string,
    options: CodegenTypes.UnsafeObject,
  ): Promise<Array<NativePostQuantumAddressRecord>>;
  refreshPostQuantumAddresses(
    managerId: string,
    walletId: string,
    addresses: Array<CodegenTypes.UnsafeObject>,
  ): Promise<Array<NativePostQuantumAddressRecord>>;
  // `searchId` is made in JavaScript, and native registers it as it takes the
  // call, before the search starts, so `stopPostQuantumDiscovery` cannot come
  // too early. That call is the stop object's plumbing
  // (`internal/post-quantum-discovery.ts`), not an exported function: an id
  // that names no running search is ignored.
  discoverPostQuantumAddresses(
    managerId: string,
    walletId: string,
    options: CodegenTypes.UnsafeObject,
    searchId: string,
  ): Promise<NativePostQuantumDiscovery>;
  stopPostQuantumDiscovery(searchId: string): void;

  // Address queries
  platformAddressStorageBytes(bech32m: string): Promise<string>;
  getAddressInfo(managerId: string, address: string): Promise<NativePlatformAddressInfo | null>;
  getAddressInfos(managerId: string, addresses: Array<string>): Promise<Array<NativePlatformAddressInfoEntry>>;
  getAddressPublicKeys(managerId: string, addresses: Array<string>): Promise<Array<NativeAddressPublicKeyEntry>>;

  // Address sync queries
  getAddressTrunkState(managerId: string): Promise<NativeAddressTrunkState>;
  getAddressBranchState(managerId: string, args: CodegenTypes.UnsafeObject): Promise<NativeAddressBranchState>;
  addressBranchQueryDepth(managerId: string, estimatedCount: string): Promise<number>;
  getRecentAddressBalanceChanges(
    managerId: string,
    startHeight: string,
  ): Promise<Array<NativeAddressBlockBalanceChanges>>;
  getCompactedAddressBalanceChanges(
    managerId: string,
    startBlockHeight: string,
  ): Promise<Array<NativeAddressCompactedBlockRange>>;
}

export default TurboModuleRegistry.getEnforcing<Spec>('DashSdkAddresses');
