/**
 * Turbo Module spec of the native module `DashSdkShielded`: the shielded
 * area (`shielded.ts`), the shielded pool calls beyond the ones `DashSdk`
 * has. Codegen generates the Objective-C++ protocol
 * `NativeDashSdkShieldedSpec` and the Java base class
 * `org.dashfoundation.dashsdk.reactnative.NativeDashSdkShieldedSpec`, which
 * `ios/DashSdkShielded.mm` and `DashSdkShieldedModule.kt` implement.
 *
 * The rules of `NativeDashSdk.ts` apply: object arguments are
 * `UnsafeObject` (their fields are those of the public types of
 * `shielded.ts`, read and type-checked by native), required numbers are
 * nullable (native refuses `null`), tagged unions are one plain object with
 * a `kind` or `type` string, bytes are lowercase hex and 64-bit quantities
 * decimal strings. Every promise rejects with code `NATIVE_ERROR_CODE` and
 * the `DashSdkErrorInfo` fields.
 */
import type { CodegenTypes, TurboModule } from 'react-native';
import { TurboModuleRegistry } from 'react-native';

/** Plain shape of `ShieldedIdentityDebitRecoveryRecord`. */
export type NativeShieldedIdentityDebitRecoveryRecord = {
  account: number;
  activityId: string;
  identityId: string | null;
  nonce: string | null;
  amount: string | null;
  status: string;
};

/** Plain shape of `ShieldedAssetLock`. */
export type NativeShieldedAssetLock = {
  outPoint: string;
  status: number;
  amountDuffs: string;
  account: number;
  recipient: string | null;
  operationId: string | null;
  createdAtMs: string;
  updatedAtMs: string;
};

/** Plain shape of `WalletDrainPreview`. */
export type NativeWalletDrainPreview = {
  status: string;
  candidateInputCount: string;
  candidateBalanceDuffs: string;
  poolFeeCredits: string;
  estimatedL1FeeDuffs: string | null;
  estimatedRecipientCredits: string | null;
  estimatedLockDuffs: string | null;
};

/** Plain shape of `WalletDrainOutpoint`. */
export type NativeWalletDrainOutpoint = {
  txid: string;
  vout: number;
};

/** Plain shape of `DashSdkErrorInfo`, as a drain outcome carries it. */
export type NativeErrorInfo = {
  domain: string;
  code: number | null;
  consensusCode: number | null;
  consensusKind: string | null;
  delivery: string | null;
  retryable: boolean;
  message: string;
};

/** Plain shape of `WalletDrainOutcome`. */
export type NativeWalletDrainOutcome = {
  state: string;
  outpoint: NativeWalletDrainOutpoint | null;
  error: NativeErrorInfo | null;
};

/** Plain shape of `ShieldedTokenPoolBalance`. */
export type NativeShieldedTokenPoolBalance = {
  tokenId: string;
  dataContractId: string;
  tokenPosition: number;
  account: number;
  balance: string;
  unspentNoteCount: number;
  reservedBalance: string;
  scannedNoteCount: string | null;
  poolNoteCount: string | null;
  scannedHeight: string | null;
  lastError: string | null;
};

/** Plain shape of `ShieldedTokenSpendPreview`. */
export type NativeShieldedTokenSpendPreview = {
  tokenNotes: number;
  feeNotes: number;
  fee: string;
};

/** Plain shape of the module's events (`ShieldedAreaEvent`): `type` names the variant. */
export type NativeShieldedEvent = {
  type: string;
  managerId: string;
  walletId: string;
  operationId: string | null;
  txid?: string;
  vout?: number;
  outPoint?: string;
  batchIndex?: string;
  batchesTotalEstimate?: string;
  poolNotesNow?: string;
  target?: string;
};

export interface Spec extends TurboModule {
  /** This module's event stream; `addListener` fans it in. */
  readonly onEvent: CodegenTypes.EventEmitter<NativeShieldedEvent>;

  // Prover and fees
  isShieldedProverReady(): Promise<boolean>;
  warmUpShieldedProver(): Promise<void>;
  estimateShieldedFee(managerId: string, kind: string, numActions: number | null): Promise<string>;

  // Spends from the pool
  shieldedUnshield(managerId: string, args: CodegenTypes.UnsafeObject): Promise<void>;
  shieldedWithdraw(managerId: string, args: CodegenTypes.UnsafeObject): Promise<void>;
  shieldedIdentityTopUpFromPool(managerId: string, args: CodegenTypes.UnsafeObject): Promise<void>;
  shieldedIdentityCreateFromPool(managerId: string, args: CodegenTypes.UnsafeObject): Promise<string>;

  // Identity debit recovery
  shieldedIdentityDebitRecoveryRecords(
    managerId: string,
    walletId: string,
  ): Promise<Array<NativeShieldedIdentityDebitRecoveryRecord>>;
  abandonShieldedIdentityDebit(managerId: string, args: CodegenTypes.UnsafeObject): Promise<void>;

  // Funding the pool from Core
  shieldedFundFromAssetLock(managerId: string, args: CodegenTypes.UnsafeObject): Promise<void>;
  shieldedResumeFundFromAssetLock(managerId: string, args: CodegenTypes.UnsafeObject): Promise<void>;
  shieldedAssetLocks(managerId: string, walletId: string): Promise<Array<NativeShieldedAssetLock>>;
  seedShieldedPoolNotes(managerId: string, args: CodegenTypes.UnsafeObject): Promise<void>;

  // Wallet drains ("Max")
  shieldedWalletDrainPreview(
    managerId: string,
    walletId: string,
    fundingAccount: number | null,
  ): Promise<NativeWalletDrainPreview>;
  shieldedFundFromWalletDrain(managerId: string, args: CodegenTypes.UnsafeObject): Promise<NativeWalletDrainOutcome>;
  shieldedWalletDrainStatus(
    managerId: string,
    walletId: string,
    operationId: string,
  ): Promise<NativeWalletDrainOutcome>;
  walletDrainStartOffered(network: string): Promise<boolean>;
  walletDrainPreviewAllowsStart(status: string): Promise<boolean>;
  walletDrainAttemptFinished(state: string): Promise<boolean>;
  walletDrainRecoveryAction(args: CodegenTypes.UnsafeObject): Promise<string>;
  walletDrainKeepsStoredId(args: CodegenTypes.UnsafeObject): Promise<boolean>;
  walletDrainLockListing(args: CodegenTypes.UnsafeObject): Promise<string | null>;

  // Token shielded pools
  shieldedTokenPoolBalances(managerId: string, walletId: string): Promise<Array<NativeShieldedTokenPoolBalance>>;
  shieldedTokenPoolWatch(
    managerId: string,
    walletId: string,
    contractId: string,
    tokenPosition: number | null,
  ): Promise<string>;
  shieldedTokenPoolUnwatch(managerId: string, walletId: string, tokenId: string): Promise<void>;
  shieldedTokenSpendPreview(
    managerId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<NativeShieldedTokenSpendPreview>;
  shieldedTokenTransfer(managerId: string, args: CodegenTypes.UnsafeObject): Promise<void>;
  shieldedTokenUnshield(managerId: string, args: CodegenTypes.UnsafeObject): Promise<void>;
  shieldedTokenPurchaseAvailability(
    managerId: string,
    contractId: string,
    tokenPosition: number | null,
  ): Promise<string>;
  shieldedTokenPurchaseFromPool(managerId: string, args: CodegenTypes.UnsafeObject): Promise<void>;
  shieldedTokenTransferFromIdentity(managerId: string, args: CodegenTypes.UnsafeObject): Promise<void>;
  shieldedTokenUnshieldFromIdentity(managerId: string, args: CodegenTypes.UnsafeObject): Promise<void>;
  shieldedTokenBurnFromPoolFromIdentity(managerId: string, args: CodegenTypes.UnsafeObject): Promise<void>;
  shieldedTokenShieldFromIdentity(managerId: string, args: CodegenTypes.UnsafeObject): Promise<string>;
  shieldedTokenPurchaseToPoolFromIdentity(managerId: string, args: CodegenTypes.UnsafeObject): Promise<void>;
  shieldedTokenMintToPoolFromIdentity(managerId: string, args: CodegenTypes.UnsafeObject): Promise<void>;
}

export default TurboModuleRegistry.getEnforcing<Spec>('DashSdkShielded');
