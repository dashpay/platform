/**
 * Turbo Module spec of the native module `DashSdkIdentities`: the identities
 * area (`identities.ts`). Codegen generates the Objective-C++ protocol
 * `NativeDashSdkIdentitiesSpec` and the Java base class
 * `org.dashfoundation.dashsdk.reactnative.NativeDashSdkIdentitiesSpec`, which
 * `ios/DashSdkIdentities.mm` and `DashSdkIdentitiesModule.kt` implement.
 *
 * The rules of `NativeDashSdk.ts` apply: object arguments are
 * `UnsafeObject`, required numbers and booleans are nullable (native refuses
 * `null`),
 * results are plain shapes, and every promise rejects with code
 * `NATIVE_ERROR_CODE` and the `DashSdkErrorInfo` fields. The fields of each
 * object argument are those of the public type named in the function's doc
 * comment in `identities.ts`. A raw query result is the SDK's JSON as text,
 * a `string`, never parsed natively. A `...WithWaitResult` method resolves
 * with a `WalletWriteResult` or a `WalletWriteEvidenceResult` of `tokens.ts`,
 * a union codegen cannot declare, so its result is an `UnsafeObject`.
 */
import type { CodegenTypes, TurboModule } from 'react-native';
import { TurboModuleRegistry } from 'react-native';

/** Plain shape of `ContractBounds`: `kind` is `singleContract`, `singleContractDocumentType` or `contractGroup`. */
export type NativeContractBounds = {
  kind: string;
  id: string;
  documentTypeName?: string;
};

/** Plain shape of `IdentityKey`. */
export type NativeIdentityKey = {
  keyId: number;
  keyType: number;
  purpose: number;
  securityLevel: number;
  publicKey: string;
  readOnly: boolean;
  contractBounds: NativeContractBounds | null;
  totalBudget: string | null;
  expiresAt: string | null;
};

/** Plain shape of `NewIdentityKeySet`. */
export type NativeNewIdentityKeySet = {
  identityIndex: number;
  keys: Array<NativeIdentityKey>;
  takesClassicalDashPayKeys: boolean;
  fundingMinimumCredits: string | null;
};

/** Plain shape of `ProvisionedIdentity`. */
export type NativeProvisionedIdentity = {
  identityIndex: number;
  keys: Array<NativeIdentityKey>;
  takesClassicalDashPayKeys: boolean;
  includesClassicalDashPayKeys: boolean;
  fundingMinimumCredits: string;
};

/** Plain shape of `DerivedIdentityKey`. */
export type NativeDerivedIdentityKey = {
  publicKey: string;
  derivationPath: string | null;
};

/** Plain shape of `TrackedAssetLock`. */
export type NativeTrackedAssetLock = {
  outPointTxid: string;
  outPointVout: number;
  fundingType: number;
  status: number;
  registrationIndex: number;
  instantLockPresent: boolean;
  chainLockHeight: number;
  identityRecipient: string | null;
  identityRecipientUnassigned: boolean;
};

/** Plain shape of `UnfinishedAssetLock`. */
export type NativeUnfinishedAssetLock = {
  outPointTxid: string;
  outPointVout: number;
  fundingType: number;
  status: number;
  amountDuffs: string;
  action: NativeUnfinishedAssetLockAction;
  acknowledged: boolean;
};

/** Plain shape of `UnfinishedAssetLockAction`. */
export type NativeUnfinishedAssetLockAction = {
  kind: string;
  identityIndex: number | null;
  identityId: string | null;
};

/** Plain shape of `UnfinishedAssetLocksRefresh`. */
export type NativeUnfinishedAssetLocksRefresh = {
  readFailed: number;
  notServed: number;
};

/** Plain shape of `StoredIdentity`. */
export type NativeStoredIdentity = {
  identityId: string;
  walletId: string | null;
  identityIndex: number;
  balance: string;
  revision: string;
  isLocal: boolean;
  alias: string | null;
  dpnsName: string | null;
  mainDpnsName: string | null;
  identityType: string;
  createdAt: string;
  lastUpdated: string;
  lastSyncedAt: string | null;
};

/** Plain shape of `StoredIdentityKey`. */
export type NativeStoredIdentityKey = {
  keyId: number;
  purpose: string;
  securityLevel: string;
  keyType: string;
  readOnly: boolean;
  disabledAt: string | null;
  totalBudget: string | null;
  expiresAt: string | null;
  publicKey: string;
  contractBoundsKind: number | null;
  contractBoundsData: string | null;
  contractBoundsDocumentTypeName: string | null;
  hasPrivateKey: boolean;
};

/** Plain shape of `RegistrationKeyPreview`. */
export type NativeRegistrationKeyPreview = {
  identityIndex: number;
  derivationPath: string;
  publicKey: string;
  privateKey: string;
  privateKeyWif: string | null;
};

/** Plain shape of `IdentityTopUpResult`. */
export type NativeIdentityTopUpResult = {
  identityId: string;
  newBalance: string;
};

/** Plain shape of `IdentityWithdrawal`. */
export type NativeIdentityWithdrawal = {
  id: string;
  ownerId: string;
  amountCredits: string;
  coreFeePerByte: number;
  status: number;
  statusLabel: string;
  isFinal: boolean;
  destination: string | null;
  outputScript: string;
  transactionIndex: string | null;
  transactionSignHeight: number | null;
  createdAtMs: string;
  updatedAtMs: string;
};

/** Plain shape of `KeyLimitsUpdatePreview`. */
export type NativeKeyLimitsUpdatePreview = {
  identityId: string;
  keyId: number;
  signingKeyId: number;
  currentTotalBudget: string | null;
  currentExpiresAt: string | null;
  newTotalBudget: string | null;
  newExpiresAt: string | null;
};

/** Plain shape of `KeyRemainingBudget`. */
export type NativeKeyRemainingBudget = {
  keyId: number;
  remaining: string | null;
};

/** Plain shape of `IdentityRemovalResult`. */
export type NativeIdentityRemovalResult = {
  wasManaged: boolean;
  keysLeft: Array<string> | null;
};

/** Plain shape of `IdentityBalanceEntry`. */
export type NativeIdentityBalanceEntry = {
  identityId: string;
  balance: string | null;
};

export interface Spec extends TurboModule {
  // Registration
  newIdentityTakesClassicalDashPayKeys(
    managerId: string,
    walletId: string,
  ): Promise<boolean>;
  newIdentityFundingMinimumCredits(
    managerId: string,
    walletId: string,
    includeDashPayKeys: boolean | null,
  ): Promise<string>;
  provisionNewIdentity(
    managerId: string,
    walletId: string,
    options: CodegenTypes.UnsafeObject,
  ): Promise<NativeProvisionedIdentity>;
  releaseProvisionedIdentitySlot(
    managerId: string,
    walletId: string,
    identityIndex: number | null,
  ): Promise<boolean>;
  prepareNewIdentityKeys(
    managerId: string,
    walletId: string,
    identityIndex: number | null,
  ): Promise<NativeNewIdentityKeySet>;
  deriveAndStoreIdentityKey(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<NativeDerivedIdentityKey>;
  registerIdentityWithFunding(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<string>;
  registerIdentityWithFundingWithWaitResult(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
  registerIdentityFromAddresses(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<string>;
  registerIdentityFromAddressesWithWaitResult(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
  trackedAssetLocks(
    managerId: string,
    walletId: string,
  ): Promise<Array<NativeTrackedAssetLock>>;
  unfinishedAssetLocks(
    managerId: string,
    walletId: string,
  ): Promise<Array<NativeUnfinishedAssetLock>>;
  refreshUnfinishedAssetLocks(
    managerId: string,
    walletId: string,
  ): Promise<NativeUnfinishedAssetLocksRefresh>;
  acknowledgeUnfinishedAssetLock(
    managerId: string,
    walletId: string,
    outPoint: CodegenTypes.UnsafeObject,
  ): Promise<void>;
  resumeIdentityWithAssetLock(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<string>;
  resumeIdentityWithAssetLockWithWaitResult(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;

  // Identities on the device
  storedIdentities(
    managerId: string,
    walletId: string,
  ): Promise<Array<NativeStoredIdentity>>;
  storedIdentityKeys(
    managerId: string,
    identityId: string,
  ): Promise<Array<NativeStoredIdentityKey>>;
  refreshIdentity(
    managerId: string,
    walletId: string,
    identityId: string,
  ): Promise<void>;
  fetchIdentity(
    managerId: string,
    identityId: string,
  ): Promise<string | null>;
  previewIdentityRegistrationKeys(
    managerId: string,
    walletId: string,
    options: CodegenTypes.UnsafeObject,
  ): Promise<Array<NativeRegistrationKeyPreview>>;
  removeIdentityFromDevice(
    managerId: string,
    identityId: string,
  ): Promise<NativeIdentityRemovalResult>;

  // Credits
  topUpIdentityFromAddresses(
    managerId: string,
    walletId: string,
    identityId: string,
    inputs: Array<CodegenTypes.UnsafeObject>,
  ): Promise<string>;
  topUpIdentityFromAddressesWithWaitResult(
    managerId: string,
    walletId: string,
    identityId: string,
    inputs: Array<CodegenTypes.UnsafeObject>,
  ): Promise<CodegenTypes.UnsafeObject>;
  topUpIdentityFromAccountAddresses(
    managerId: string,
    walletId: string,
    identityId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<string>;
  topUpIdentityFromAccountAddressesWithWaitResult(
    managerId: string,
    walletId: string,
    identityId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
  topUpIdentityFromCore(
    managerId: string,
    walletId: string,
    identityId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<string>;
  topUpIdentityFromCoreWithWaitResult(
    managerId: string,
    walletId: string,
    identityId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
  resumeTopUpWithAssetLock(
    managerId: string,
    walletId: string,
    identityId: string,
    outPoint: CodegenTypes.UnsafeObject,
  ): Promise<string>;
  resumeTopUpWithAssetLockWithWaitResult(
    managerId: string,
    walletId: string,
    identityId: string,
    outPoint: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
  resumeTopUpToRecordedRecipient(
    managerId: string,
    walletId: string,
    outPoint: CodegenTypes.UnsafeObject,
  ): Promise<NativeIdentityTopUpResult>;
  resumeTopUpToRecordedRecipientWithWaitResult(
    managerId: string,
    walletId: string,
    outPoint: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
  assignTopUpRecipient(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<void>;
  transferCredits(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<void>;
  transferCreditsWithWaitResult(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
  transferCreditsToAddresses(
    managerId: string,
    walletId: string,
    fromIdentityId: string,
    destinations: Array<CodegenTypes.UnsafeObject>,
  ): Promise<string>;
  transferCreditsToAddressesWithWaitResult(
    managerId: string,
    walletId: string,
    fromIdentityId: string,
    destinations: Array<CodegenTypes.UnsafeObject>,
  ): Promise<CodegenTypes.UnsafeObject>;
  withdrawCredits(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<void>;
  withdrawCreditsWithWaitResult(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
  identityWithdrawals(
    managerId: string,
    walletId: string,
    identityId: string,
  ): Promise<Array<NativeIdentityWithdrawal>>;

  // Keys
  identityNeedsClassicalDashPayKeys(
    managerId: string,
    walletId: string,
    identityId: string,
  ): Promise<boolean>;
  prepareClassicalDashPayKeys(
    managerId: string,
    walletId: string,
    identityId: string,
  ): Promise<Array<NativeIdentityKey>>;
  identityNeedsKeyExchangeKeys(
    managerId: string,
    walletId: string,
    identityId: string,
  ): Promise<boolean>;
  prepareKeyExchangeKeys(
    managerId: string,
    walletId: string,
    identityId: string,
  ): Promise<Array<NativeIdentityKey>>;
  updateIdentity(
    managerId: string,
    walletId: string,
    identityId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<void>;
  updateIdentityWithWaitResult(
    managerId: string,
    walletId: string,
    identityId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
  previewIdentityKeyLimitsUpdate(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<NativeKeyLimitsUpdatePreview>;
  updateIdentityKeyLimitsAsReviewed(
    managerId: string,
    walletId: string,
    preview: CodegenTypes.UnsafeObject,
  ): Promise<void>;
  updateIdentityKeyLimitsAsReviewedWithWaitResult(
    managerId: string,
    walletId: string,
    preview: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
  fetchKeysRemainingBudgets(
    managerId: string,
    identityId: string,
    keyIds: Array<number>,
  ): Promise<Array<NativeKeyRemainingBudget>>;
  hasIdentityPrivateKey(
    managerId: string,
    publicKey: string,
  ): Promise<boolean>;
  revealIdentityPrivateKey(
    managerId: string,
    publicKey: string,
  ): Promise<string | null>;

  // Identity queries
  getIdentityKeys(
    managerId: string,
    identityId: string,
  ): Promise<string | null>;
  getIdentitiesContractKeys(
    managerId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<string>;
  getIdentityNonce(
    managerId: string,
    identityId: string,
  ): Promise<string | null>;
  getIdentityContractNonce(
    managerId: string,
    identityId: string,
    contractId: string,
  ): Promise<string | null>;
  getIdentityBalance(
    managerId: string,
    identityId: string,
  ): Promise<string | null>;
  getIdentitiesBalances(
    managerId: string,
    identityIds: Array<string>,
  ): Promise<Array<NativeIdentityBalanceEntry>>;
  getIdentityBalanceAndRevision(
    managerId: string,
    identityId: string,
  ): Promise<string | null>;
  getIdentityByPublicKeyHash(
    managerId: string,
    publicKeyHash: string,
  ): Promise<string | null>;
  getIdentitiesByNonUniquePublicKeyHash(
    managerId: string,
    publicKeyHash: string,
    startAfter: string | null,
  ): Promise<string | null>;
}

export default TurboModuleRegistry.getEnforcing<Spec>('DashSdkIdentities');
