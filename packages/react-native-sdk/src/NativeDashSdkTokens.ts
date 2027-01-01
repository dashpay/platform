/**
 * Turbo Module spec of the native module `DashSdkTokens`: the tokens area
 * (`tokens.ts`). Codegen generates the Objective-C++ protocol
 * `NativeDashSdkTokensSpec` and the Java base class
 * `org.dashfoundation.dashsdk.reactnative.NativeDashSdkTokensSpec`, which
 * `ios/DashSdkTokens.mm` and `DashSdkTokensModule.kt` implement.
 *
 * The rules of `NativeDashSdk.ts` apply: object arguments are `UnsafeObject`
 * (their fields are those of the public type the function's doc comment in
 * `tokens.ts` names), required numbers are nullable (native refuses `null`),
 * results are plain shapes, and every promise rejects with code
 * `NATIVE_ERROR_CODE` and the `DashSdkErrorInfo` fields. A `...WithWaitResult`
 * method resolves with a `WalletWriteResult` or a `WalletWriteEvidenceResult`
 * of `tokens.ts`, a union codegen cannot declare, so its result is an
 * `UnsafeObject`.
 */
import type { CodegenTypes, TurboModule } from 'react-native';
import { TurboModuleRegistry } from 'react-native';

/** Plain shape of `IdentityTokenSyncRow`. */
export type NativeIdentityTokenSyncRow = {
  identityId: string;
  tokenId: string;
  contractId: string;
  balance: string;
  identityContractNonce: string;
};

/** Plain shape of `IdentityTokenSyncSnapshot`. */
export type NativeIdentityTokenSyncSnapshot = {
  rows: Array<NativeIdentityTokenSyncRow>;
  lastSyncUnixSeconds: string;
};

/** Plain shape of `StoredToken`. */
export type NativeStoredToken = {
  rowId: string;
  contractId: string;
  position: number;
  name: string;
  description: string | null;
  baseSupply: string;
  maxSupply: string | null;
  decimals: number;
  isPaused: boolean;
  tradeMode: string;
  mainControlGroupPosition: number | null;
  newTokensDestinationIdentity: string | null;
  mintingAllowChoosingDestination: boolean;
  allowTransferToFrozenBalance: boolean;
  keepsTransferHistory: boolean;
  keepsFreezingHistory: boolean;
  keepsMintingHistory: boolean;
  keepsBurningHistory: boolean;
  keepsDirectPricingHistory: boolean;
  keepsDirectPurchaseHistory: boolean;
  canManuallyMint: boolean;
  canManuallyBurn: boolean;
  canFreeze: boolean;
  canUnfreeze: boolean;
  canDestroyFrozenFunds: boolean;
  hasEmergencyActions: boolean;
  canChangeMaxSupply: boolean;
  canChangeConventions: boolean;
  canChangeTradeMode: boolean;
  hasDistribution: boolean;
  createdAtMs: string;
  lastUpdatedAtMs: string;
};

/** Plain shape of `StoredTokenBalance`. */
export type NativeStoredTokenBalance = {
  tokenId: string;
  identityId: string;
  balance: string;
  frozen: boolean;
  tokenName: string | null;
  tokenSymbol: string | null;
  tokenDecimals: number | null;
  tokenRowId: string | null;
  lastUpdatedMs: string;
  lastSyncedAtMs: string | null;
};

/** Plain shape of `StoredTokenHistoryEvent`. */
export type NativeStoredTokenHistoryEvent = {
  id: string;
  eventType: string;
  transactionId: string | null;
  blockHeight: string | null;
  coreBlockHeight: string | null;
  fromIdentity: string | null;
  toIdentity: string | null;
  performedByIdentity: string;
  amount: string | null;
  balanceBefore: string | null;
  balanceAfter: string | null;
  eventDescription: string | null;
  eventTimestampMs: string;
  createdAtMs: string;
};

/** Plain shape of `TokenConfigUpdateOutcome`: `kind` is `pending`, `applied` or `appliedNotRefreshed`. */
export type NativeTokenConfigUpdateOutcome = {
  kind: string;
  contractJson?: string;
  serialization?: string | null;
  minimumVersion?: number;
  reason?: string;
};

/** Plain shape of `TokenProposedConfigChange`. */
export type NativeTokenProposedConfigChange = {
  ffiTag: number;
  payloadJson: string;
};

/** Plain shape of `TokenGroupActionParams`: the fields the action's `type` has. */
export type NativeTokenGroupActionParams = {
  amount?: string;
  recipient?: string;
  burnFrom?: string;
  target?: string;
  pricePerToken?: string | null;
  totalCost?: string;
  description?: string;
  proposedChange?: NativeTokenProposedConfigChange | null;
  publicNote?: string | null;
};

/** Plain shape of `TokenGroupAction`. */
export type NativeTokenGroupAction = {
  actionId: string;
  type: string;
  proposer: string;
  tokenContractPosition: number;
  closed: boolean;
  params: NativeTokenGroupActionParams;
};

/** Plain shape of `TokenGroupActionSigner`. */
export type NativeTokenGroupActionSigner = {
  identityId: string;
  power: number;
};

/** Plain shape of `TokenPriceTier`. */
export type NativeTokenPriceTier = {
  minimumAmount: string;
  pricePerToken: string;
};

/** Plain shape of `TokenHistoryPriceSchedule`: `kind` is `singlePrice` (with `price`) or `setPrices` (with `tiers`). */
export type NativeTokenHistoryPriceSchedule = {
  kind: string;
  price?: string;
  tiers?: Array<NativeTokenPriceTier>;
};

/** Plain shape of `TokenHistorySharedEncryptedNote`. */
export type NativeTokenHistorySharedEncryptedNote = {
  senderKeyIndex: number;
  recipientKeyIndex: number;
  data: string;
};

/** Plain shape of `TokenHistoryPersonalEncryptedNote`. */
export type NativeTokenHistoryPersonalEncryptedNote = {
  rootEncryptionKeyIndex: number;
  derivationEncryptionKeyIndex: number;
  data: string;
};

/** Plain shape of `TokenHistoryEvent`: `kind` names the event; the other fields are those it has. */
export type NativeTokenHistoryEvent = {
  kind: string;
  amount?: string;
  recipientId?: string;
  burnFromId?: string;
  frozenIdentityId?: string;
  note?: string | null;
  publicNote?: string | null;
  sharedEncryptedNote?: NativeTokenHistorySharedEncryptedNote | null;
  personalEncryptedNote?: NativeTokenHistoryPersonalEncryptedNote | null;
  distribution?: string;
  recipientKind?: string;
  priceSchedule?: NativeTokenHistoryPriceSchedule | null;
  totalCost?: string;
  action?: string;
  changeItemType?: number;
  description?: string;
};

/** Plain shape of `TokenHistoryEntry`. */
export type NativeTokenHistoryEntry = {
  documentId: string;
  actorId: string;
  createdAtMs: string;
  blockHeight: string;
  event: NativeTokenHistoryEvent;
};

/** Plain shape of `TokenHistoryPage`. */
export type NativeTokenHistoryPage = {
  entries: Array<NativeTokenHistoryEntry>;
  nextStartAfter: string | null;
};

/** Plain shape of `TokenHistoryKindIndexes`. */
export type NativeTokenHistoryKindIndexes = {
  byDate: boolean;
  byActor: boolean;
  bySubject: boolean;
};

/** Plain shape of `ContractGroupInfo`. */
export type NativeContractGroupInfo = {
  ownerId: string;
  adminIds: Array<string>;
  name: string | null;
  description: string | null;
};

export interface Spec extends TurboModule {
  // Identity token sync
  startIdentityTokenSync(managerId: string): Promise<void>;
  stopIdentityTokenSync(managerId: string): Promise<void>;
  isIdentityTokenSyncRunning(managerId: string): Promise<boolean>;
  isIdentityTokenSyncing(managerId: string): Promise<boolean>;
  setIdentityTokenSyncInterval(managerId: string, seconds: string): Promise<void>;
  lastIdentityTokenSyncUnixSeconds(managerId: string, identityId: string): Promise<string>;
  syncIdentityTokensNow(managerId: string): Promise<void>;
  registerIdentityForTokenSync(managerId: string, identityId: string, tokenIds: Array<string>): Promise<void>;
  unregisterIdentityForTokenSync(managerId: string, identityId: string): Promise<void>;
  updateWatchedTokensForTokenSync(managerId: string, identityId: string, tokenIds: Array<string>): Promise<void>;
  identityTokenSyncState(managerId: string, identityId: string): Promise<NativeIdentityTokenSyncSnapshot | null>;
  allIdentityTokenSyncRows(managerId: string): Promise<Array<NativeIdentityTokenSyncRow>>;

  // Stored rows
  storedTokens(managerId: string): Promise<Array<NativeStoredToken>>;
  storedTokenBalances(managerId: string, identityId: string): Promise<Array<NativeStoredTokenBalance>>;
  storedTokenHistoryEvents(managerId: string, tokenRowId: string): Promise<Array<NativeStoredTokenHistoryEvent>>;

  // Token ids
  calculateTokenId(managerId: string, contractId: string, position: number | null): Promise<string | null>;

  // Token actions
  tokenTransfer(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject | null>;
  tokenTransferWithWaitResult(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
  tokenMint(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject | null>;
  tokenMintWithWaitResult(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
  tokenBurn(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject | null>;
  tokenBurnWithWaitResult(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
  tokenFreeze(managerId: string, walletId: string, args: CodegenTypes.UnsafeObject): Promise<void>;
  tokenFreezeWithWaitResult(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
  tokenUnfreeze(managerId: string, walletId: string, args: CodegenTypes.UnsafeObject): Promise<void>;
  tokenUnfreezeWithWaitResult(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
  tokenDestroyFrozenFunds(managerId: string, walletId: string, args: CodegenTypes.UnsafeObject): Promise<void>;
  tokenDestroyFrozenFundsWithWaitResult(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
  tokenPause(managerId: string, walletId: string, args: CodegenTypes.UnsafeObject): Promise<void>;
  tokenPauseWithWaitResult(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
  tokenResume(managerId: string, walletId: string, args: CodegenTypes.UnsafeObject): Promise<void>;
  tokenResumeWithWaitResult(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
  tokenClaim(managerId: string, walletId: string, args: CodegenTypes.UnsafeObject): Promise<void>;
  tokenClaimWithWaitResult(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
  tokenSetPrice(managerId: string, walletId: string, args: CodegenTypes.UnsafeObject): Promise<void>;
  tokenSetPriceWithWaitResult(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
  tokenSetPriceTiers(managerId: string, walletId: string, args: CodegenTypes.UnsafeObject): Promise<void>;
  tokenSetPriceTiersWithWaitResult(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
  tokenPurchase(managerId: string, walletId: string, args: CodegenTypes.UnsafeObject): Promise<void>;
  tokenPurchaseWithWaitResult(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
  tokenUpdateConfig(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<NativeTokenConfigUpdateOutcome>;
  tokenUpdateConfigWithWaitResult(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
  tokenCoSignConfigUpdate(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<NativeTokenConfigUpdateOutcome>;
  tokenCoSignConfigUpdateWithWaitResult(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
  persistProvenTokenBalances(managerId: string, args: CodegenTypes.UnsafeObject): Promise<void>;

  // Group actions
  tokenPendingGroupActions(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<Array<NativeTokenGroupAction>>;
  tokenGroupActionSigners(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<Array<NativeTokenGroupActionSigner>>;

  // Token history
  tokenHistory(managerId: string, walletId: string, args: CodegenTypes.UnsafeObject): Promise<NativeTokenHistoryPage>;
  tokenHistoryByIdentity(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<NativeTokenHistoryPage>;
  tokenEmergencyActionHistory(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<NativeTokenHistoryPage>;
  tokenConfigUpdateHistory(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<NativeTokenHistoryPage>;
  tokenHistoryKindIndexes(kind: string): Promise<NativeTokenHistoryKindIndexes>;

  // Token and group queries
  getIdentityTokenBalances(managerId: string, identityId: string, tokenIds: Array<string>): Promise<string | null>;
  getIdentitiesTokenBalances(managerId: string, identityIds: Array<string>, tokenId: string): Promise<string | null>;
  getIdentityTokenInfos(managerId: string, args: CodegenTypes.UnsafeObject): Promise<string | null>;
  getIdentitiesTokenInfos(managerId: string, identityIds: Array<string>, tokenId: string): Promise<string | null>;
  getTokenStatuses(managerId: string, tokenIds: Array<string>): Promise<string | null>;
  getTokenDirectPurchasePrices(managerId: string, tokenIds: Array<string>): Promise<string | null>;
  getTokenPerpetualDistributionLastClaim(
    managerId: string,
    identityId: string,
    tokenId: string,
  ): Promise<string | null>;
  getTokenTotalSupply(managerId: string, tokenId: string): Promise<string | null>;
  getTokenPreProgrammedDistributions(managerId: string, args: CodegenTypes.UnsafeObject): Promise<string | null>;
  getGroupInfo(managerId: string, contractId: string, groupContractPosition: number | null): Promise<string | null>;
  getGroupInfos(managerId: string, args: CodegenTypes.UnsafeObject): Promise<string | null>;
  getGroupActions(managerId: string, args: CodegenTypes.UnsafeObject): Promise<string | null>;
  getGroupActionSigners(managerId: string, args: CodegenTypes.UnsafeObject): Promise<string | null>;
  getContractGroupInfo(managerId: string, contractGroupId: string): Promise<NativeContractGroupInfo | null>;

  // Batch transactions: the results' tagged unions are not codegen shapes,
  // so they cross as objects (`BatchOutcome`, `BatchIntent` of `tokens.ts`
  // and `types.ts`).
  executeBatch(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
  listPendingBatches(
    managerId: string,
    walletId: string,
    identityId: string,
  ): Promise<Array<CodegenTypes.UnsafeObject>>;
  resolvePendingBatch(
    managerId: string,
    walletId: string,
    identityId: string,
    intentId: string,
  ): Promise<CodegenTypes.UnsafeObject>;
}

export default TurboModuleRegistry.getEnforcing<Spec>('DashSdkTokens');
