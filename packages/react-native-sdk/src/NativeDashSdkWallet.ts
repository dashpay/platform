/**
 * Turbo Module spec of the native module `DashSdkWallet`: the wallet area
 * (`wallet.ts`). Codegen generates the Objective-C++ protocol
 * `NativeDashSdkWalletSpec` and the Java base class
 * `org.dashfoundation.dashsdk.reactnative.NativeDashSdkWalletSpec`, which
 * `ios/DashSdkWallet.mm` and `DashSdkWalletModule.kt` implement.
 *
 * The rules of `NativeDashSdk.ts` apply to every spec of this package: object
 * arguments are `UnsafeObject`, required numbers are nullable (native refuses
 * `null`), results are plain shapes, and every promise rejects with code
 * `NATIVE_ERROR_CODE` and the `DashSdkErrorInfo` fields. A method name is
 * unique across all the specs, and the function `wallet.ts` exports for it
 * has the same name.
 */
import type { CodegenTypes, TurboModule } from 'react-native';
import { TurboModuleRegistry } from 'react-native';

/** Plain shape of `WalletKeychainMetadata`. */
export type NativeWalletKeychainMetadata = {
  name: string | null;
  description: string | null;
  networks: Array<string> | null;
  birthHeight: number | null;
};

/** Plain shape of `StoredWallet`. */
export type NativeStoredWallet = {
  walletId: string;
  walletGroupId: string | null;
  networkRaw: number | null;
  name: string | null;
  description: string | null;
  birthHeight: number;
  syncedHeight: number;
  lastSynced: string;
  isImported: boolean;
  createdAtMs: string;
  lastUpdatedMs: string;
};

/** Plain shape of `StoredAccount`. */
export type NativeStoredAccount = {
  accountType: number;
  accountIndex: number;
  accountTypeName: string;
  standardTag: number;
  registrationIndex: number;
  keyClass: number;
  userIdentityId: string | null;
  friendIdentityId: string | null;
  balanceConfirmed: string;
  balanceUnconfirmed: string;
  externalHighestUsed: number;
  internalHighestUsed: number;
  extendedPublicKeyBytes: string | null;
  createdAtMs: string;
  lastUpdatedMs: string;
};

/** Plain shape of `StoredAccountKey`. */
export type NativeStoredAccountKey = {
  accountType: number;
  accountIndex: number;
  standardTag: number;
  registrationIndex: number;
  keyClass: number;
  userIdentityId: string | null;
  friendIdentityId: string | null;
};

/** Plain shape of `StoredCoreAddress`. */
export type NativeStoredCoreAddress = {
  address: string;
  account: NativeStoredAccountKey;
  publicKey: string | null;
  keyType: number | null;
  poolTypeTag: number;
  addressIndex: number;
  derivationPath: string;
  isUsed: boolean;
  firstSeenHeight: number;
  lastSeenHeight: number;
  balance: string;
  createdAtMs: string;
  lastUpdatedMs: string;
};

/** Plain shape of `StoredTxo`. */
export type NativeStoredTxo = {
  outPointHex: string;
  txid: string | null;
  vout: number;
  amount: string;
  address: string;
  height: number;
  isCoinbase: boolean;
  isConfirmed: boolean;
  isInstantLocked: boolean;
  isLocked: boolean;
  isSpent: boolean;
  spendingTxid: string | null;
  createdAtMs: string;
  lastUpdatedMs: string;
};

/** Plain shape of `StoredTransaction`. */
export type NativeStoredTransaction = {
  txid: string;
  transactionData: string;
  context: number;
  blockHeight: number;
  blockHash: string | null;
  blockTimestamp: number;
  blockPosition: number | null;
  direction: number | null;
  transactionType: string;
  transactionTypeKind: number;
  netAmount: string | null;
  fee: string | null;
  label: string;
  firstSeen: string;
  createdAtMs: string;
  lastUpdatedMs: string;
};

/** Plain shape of `WalletIdentityKey`. */
export type NativeWalletIdentityKey = {
  identityId: string;
  identityIndex: number;
  keyId: number;
  purpose: string;
  securityLevel: string;
  keyType: string;
  publicKeyData: string;
  readOnly: boolean;
  disabledAt: string | null;
  hasPrivateKeyIdentifier: boolean;
};

/** Plain shape of `AccountBalance`. */
export type NativeAccountBalance = {
  typeTag: number;
  standardTag: number;
  index: number;
  registrationIndex: number;
  keyClass: number;
  userIdentityId: string;
  friendIdentityId: string;
  confirmed: string;
  unconfirmed: string;
  immature: string;
  locked: string;
  keysUsed: number;
  keysTotal: number;
};

/** Plain shape of `WalletBalance`. */
export type NativeWalletBalance = {
  confirmed: string;
  unconfirmed: string;
  immature: string;
  locked: string;
};

/** Plain shape of `WalletUnlockStatus`. */
export type NativeWalletUnlockStatus = {
  pendingAccountBuilds: number;
  seedMismatch: boolean;
  draining: boolean;
};

/** Plain shape of `CoreAddressPrivateKey`. */
export type NativeCoreAddressPrivateKey = {
  hex: string;
  wif: string;
};

/** Plain shape of `ProviderKey`. */
export type NativeProviderKey = {
  index: number;
  publicKey: string;
  legacyPublicKey: string | null;
  nodeId: string | null;
  privateKey: string | null;
  address: string | null;
  privateKeyWif: string | null;
};

/** Plain shape of `CoreSendOutcome`: `kind` is `accepted`, `rejected` or `unknown`; `reason`, `delivery` and `retryable` only for the last two. */
export type NativeCoreSendOutcome = {
  kind: string;
  txid: string;
  reason?: string;
  delivery?: string | null;
  retryable?: boolean | null;
};

/** Plain shape of `TestnetFaucetOutcome`: `kind` is `sent` (with `txid` and `amount`), `rateLimited` (with `message`) or `failed` (with `reason`). */
export type NativeTestnetFaucetOutcome = {
  kind: string;
  txid?: string;
  amount?: number;
  message?: string;
  reason?: string;
};

/** Plain shape of `IdentityKeyAtSlot`. */
export type NativeIdentityKeyAtSlot = {
  keyType: number;
  identityIndex: number;
  keyIndex: number;
  derivationPath: string;
  publicKeyData: string;
  publicKeyHash: string;
};

/**
 * Plain shape of `PendingOperationKind`: `identityId`, `recipientId` and `tag`
 * only for the kinds that have them.
 */
export type NativePendingOperationKind = {
  kind: string;
  identityId?: string;
  recipientId?: string;
  tag?: number;
};

/**
 * Plain shape of `PendingOperationStatus`: `height`, `code` and `raw` only for
 * the statuses that have them.
 */
export type NativePendingOperationStatus = {
  kind: string;
  height?: string;
  code?: number;
  raw?: number;
};

/** Plain shape of `PendingOperation`. */
export type NativePendingOperation = {
  id: string;
  walletId: string;
  kind: NativePendingOperationKind;
  status: NativePendingOperationStatus;
  isOpen: boolean;
  outcomeApplied: boolean;
  isStalled: boolean;
  canAbandon: boolean;
  createdAtUnixSeconds: string;
  lastAttemptAtUnixSeconds: string | null;
  closedAtUnixSeconds: string | null;
  rebroadcasts: number;
};

export interface Spec extends TurboModule {
  // Mnemonics
  generateMnemonic(wordCount: number | null): Promise<string>;
  validateMnemonic(phrase: string): Promise<boolean>;

  // Secure storage
  walletMnemonic(managerId: string, walletId: string): Promise<string | null>;
  walletIdsWithMnemonic(managerId: string): Promise<Array<string>>;
  deleteWalletMnemonic(managerId: string, walletId: string): Promise<void>;
  walletKeychainMetadata(managerId: string, walletId: string): Promise<NativeWalletKeychainMetadata | null>;
  setWalletKeychainMetadata(
    managerId: string,
    walletId: string,
    metadata: CodegenTypes.UnsafeObject,
  ): Promise<void>;
  deleteWalletKeychainMetadata(managerId: string, walletId: string): Promise<void>;

  // Stored rows
  storedWallets(managerId: string): Promise<Array<NativeStoredWallet>>;
  walletAccounts(managerId: string, walletId: string): Promise<Array<NativeStoredAccount>>;
  walletCoreAddresses(managerId: string, walletId: string): Promise<Array<NativeStoredCoreAddress>>;
  walletTxos(managerId: string, walletId: string): Promise<Array<NativeStoredTxo>>;
  storedTransactions(
    managerId: string,
    walletId: string,
    txids: Array<string>,
  ): Promise<Array<NativeStoredTransaction>>;
  walletIdentityKeys(managerId: string, walletId: string): Promise<Array<NativeWalletIdentityKey>>;

  // Balances and unlock
  accountBalances(managerId: string, walletId: string): Promise<Array<NativeAccountBalance>>;
  walletBalance(managerId: string, walletId: string): Promise<NativeWalletBalance>;
  unlockWallet(managerId: string, walletId: string): Promise<boolean>;
  walletUnlockStatus(managerId: string, walletId: string): Promise<NativeWalletUnlockStatus | null>;

  // Keys
  accountExtendedPublicKey(extendedPublicKeyBytes: string): Promise<string | null>;
  providerKey(managerId: string, walletId: string, args: CodegenTypes.UnsafeObject): Promise<NativeProviderKey>;
  coreAddressPrivateKey(
    managerId: string,
    walletId: string,
    address: string,
  ): Promise<NativeCoreAddressPrivateKey>;

  // Core payments
  sendCoreTransaction(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<NativeCoreSendOutcome>;
  validateCoreAddress(address: string, network: string): Promise<boolean>;
  requestTestnetFaucet(address: string): Promise<NativeTestnetFaucetOutcome>;

  // Pending operations
  pendingOperations(managerId: string, walletId: string): Promise<Array<NativePendingOperation>>;
  pendingOperationStoreStatus(managerId: string): Promise<string>;
  abandonPendingOperation(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<void>;

  // Key health
  deriveIdentityKeyAtSlot(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<NativeIdentityKeyAtSlot>;
  probeIdentityKeyRecoverability(
    managerId: string,
    publicKeyData: string,
    keyType: number | null,
  ): Promise<boolean>;
  repairIdentityKey(
    managerId: string,
    walletId: string,
    identityId: string,
    keyId: number | null,
  ): Promise<string | null>;
}

export default TurboModuleRegistry.getEnforcing<Spec>('DashSdkWallet');
