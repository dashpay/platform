/**
 * Turbo Module spec of the native module `DashSdkNames`: the DPNS names area
 * (`names.ts`). Codegen generates the Objective-C++ protocol
 * `NativeDashSdkNamesSpec` and the Java base class
 * `org.dashfoundation.dashsdk.reactnative.NativeDashSdkNamesSpec`, which
 * `ios/DashSdkNames.mm` and `DashSdkNamesModule.kt` implement.
 *
 * The rules of `NativeDashSdk.ts` apply: object arguments are
 * `UnsafeObject`, required numbers are nullable (native refuses `null`),
 * results are plain shapes, and every promise rejects with code
 * `NATIVE_ERROR_CODE` and the `DashSdkErrorInfo` fields. A union of string
 * literals in `names.ts` is a plain `string` here. A `...WithWaitResult`
 * method resolves with a `WalletWriteResult` of `tokens.ts`, a union codegen
 * cannot declare, so its result is an `UnsafeObject`.
 */
import type { CodegenTypes, TurboModule } from 'react-native';
import { TurboModuleRegistry } from 'react-native';

/** Plain shape of `DpnsSyncSummary`. */
export type NativeDpnsSyncSummary = {
  success: number;
  errors: number;
  syncUnixSeconds: string;
};

/** Plain shape of `DpnsAvailability`. */
export type NativeDpnsAvailability = {
  available: boolean;
  valid: boolean | null;
  isContested: boolean | null;
  normalizedLabel: string | null;
  message: string | null;
};

/** Plain shape of `StoredDpnsName`; `saleStatus` is `owned`, `sold`, `transferred` or `null`. */
export type NativeStoredDpnsName = {
  label: string;
  normalizedLabel: string;
  parentDomainName: string;
  normalizedParentDomainName: string;
  acquiredAt: string;
  documentId: string | null;
  priceCredits: string | null;
  saleStatus: string | null;
  counterpartyId: string | null;
};

/** Plain shape of `ContestedDpnsNames`. */
export type NativeContestedDpnsNames = {
  labels: Array<string>;
  refreshedCount: number;
};

/** Plain shape of `DpnsNameGiveUpChoices`. */
export type NativeDpnsNameGiveUpChoices = {
  documentId: string;
  canDelete: boolean;
  canTombstone: boolean;
};

/** Plain shape of `DpnsNameGivenUp`; `method` is `delete` or `tombstone`. */
export type NativeDpnsNameGivenUp = {
  documentId: string;
  method: string;
  tombstoneId: string | null;
};

/** Plain shape of `DpnsMarketplaceName`. */
export type NativeDpnsMarketplaceName = {
  documentId: string;
  ownerId: string;
  recordsIdentityId: string | null;
  label: string;
  normalizedLabel: string;
  priceCredits: string | null;
  createdAtMs: string | null;
  updatedAtMs: string | null;
  transferredAtMs: string | null;
};

/** Plain shape of `DpnsNameState`; `status` is `owned`, `sold` or `transferred`. */
export type NativeDpnsNameState = {
  documentId: string;
  walletIdentityId: string;
  label: string;
  normalizedLabel: string;
  priceCredits: string | null;
  status: string;
  counterpartyId: string | null;
  createdAtMs: string | null;
  updatedAtMs: string | null;
  transferredAtMs: string | null;
  lastSyncedAtMs: string;
};

/** Plain shape of `DpnsNameHistoryEvent`; `kind` is `registered`, `priceSet`, `purchased` or `transferred`. */
export type NativeDpnsNameHistoryEvent = {
  kind: string;
  atMs: string;
  blockHeight: string | null;
  priceCredits: string | null;
  fromId: string | null;
  toId: string | null;
};

/** Plain shape of `DpnsNameAdded`. */
export type NativeDpnsNameAdded = {
  identityId: string;
  label: string;
};

/** Plain shape of `DpnsNameDeparted`; `status` is `owned`, `sold`, `transferred` or `null`. */
export type NativeDpnsNameDeparted = {
  identityId: string;
  label: string;
  documentId: string | null;
  status: string | null;
  counterpartyId: string | null;
};

/** Plain shape of `DpnsPriceChange`. */
export type NativeDpnsPriceChange = {
  documentId: string;
  label: string;
  previousPriceCredits: string | null;
  currentPriceCredits: string | null;
};

/** Plain shape of `DpnsMarketplaceSyncSummary`. */
export type NativeDpnsMarketplaceSyncSummary = {
  tracked: number;
  added: Array<NativeDpnsNameAdded>;
  departed: Array<NativeDpnsNameDeparted>;
  pricesChanged: Array<NativeDpnsPriceChange>;
  syncUnixMs: string;
};

/** Plain shape of `DpnsUsername`. */
export type NativeDpnsUsername = {
  label: string;
  normalizedLabel: string;
  fullName: string;
  ownerId: string;
  recordsIdentityId: string | null;
};

/** Plain shape of `DpnsContestBlockInfo`. */
export type NativeDpnsContestBlockInfo = {
  height: string;
  coreHeight: number;
  timeMs: string;
};

/** Plain shape of `DpnsContender`. */
export type NativeDpnsContender = {
  identifier: string;
  votes: string;
  voteCount: number | null;
};

/** Plain shape of `DpnsContestedVoteState`. */
export type NativeDpnsContestedVoteState = {
  winner: string | null;
  blockInfo: NativeDpnsContestBlockInfo | null;
  contenders: Array<NativeDpnsContender>;
  abstainVotes: number | null;
  lockVotes: number | null;
};

/** Plain shape of `DpnsContestedVoter`. */
export type NativeDpnsContestedVoter = {
  voterId: string;
};

export interface Spec extends TurboModule {
  // Background DPNS sync
  startDpnsSync(managerId: string): Promise<void>;
  stopDpnsSync(managerId: string): Promise<void>;
  isDpnsSyncRunning(managerId: string): Promise<boolean>;
  isDpnsSyncing(managerId: string): Promise<boolean>;
  setDpnsSyncInterval(managerId: string, seconds: string): Promise<void>;
  dpnsSyncNow(managerId: string): Promise<NativeDpnsSyncSummary>;
  dpnsLastSyncUnixSeconds(managerId: string): Promise<string>;

  // Registration
  dpnsCheckAvailability(managerId: string, name: string): Promise<NativeDpnsAvailability>;
  dpnsContestFundToJoin(managerId: string, name: string): Promise<string | null>;
  registerDpnsName(
    managerId: string,
    walletId: string,
    identityId: string,
    name: string,
    maxContestFund: string | null,
  ): Promise<string>;
  registerDpnsNameWithWaitResult(
    managerId: string,
    walletId: string,
    identityId: string,
    name: string,
    maxContestFund: string | null,
  ): Promise<CodegenTypes.UnsafeObject>;

  // An identity's names
  identityDpnsNames(managerId: string, identityId: string): Promise<Array<NativeStoredDpnsName>>;
  syncDpnsNames(managerId: string, walletId: string, identityId: string): Promise<number>;
  contestedDpnsNames(managerId: string, walletId: string, identityId: string): Promise<NativeContestedDpnsNames>;

  // Giving a name up
  dpnsNameGiveUpChoices(
    managerId: string,
    walletId: string,
    ownerIdentityId: string,
    name: string,
  ): Promise<NativeDpnsNameGiveUpChoices>;
  giveUpDpnsName(managerId: string, walletId: string, args: CodegenTypes.UnsafeObject): Promise<NativeDpnsNameGivenUp>;
  giveUpDpnsNameWithWaitResult(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
  dpnsGiveUpClearsMainName(managerId: string, mainName: string | null, givenUpName: string): Promise<boolean>;

  // Marketplace
  myDpnsMarketplaceNames(
    managerId: string,
    walletId: string,
    identityId: string | null,
  ): Promise<Array<NativeDpnsNameState>>;
  searchDpnsMarketplace(
    managerId: string,
    walletId: string,
    prefix: string,
    limit: number | null,
    startAfter: string | null,
  ): Promise<Array<NativeDpnsMarketplaceName>>;
  dpnsMarketplaceNameState(
    managerId: string,
    walletId: string,
    name: string,
  ): Promise<NativeDpnsMarketplaceName | null>;
  dpnsNameHistory(managerId: string, walletId: string, name: string): Promise<Array<NativeDpnsNameHistoryEvent>>;
  setDpnsNamePrice(
    managerId: string,
    walletId: string,
    ownerIdentityId: string,
    name: string,
    priceCredits: string,
  ): Promise<NativeDpnsMarketplaceName>;
  setDpnsNamePriceWithWaitResult(
    managerId: string,
    walletId: string,
    ownerIdentityId: string,
    name: string,
    priceCredits: string,
  ): Promise<CodegenTypes.UnsafeObject>;
  delistDpnsName(
    managerId: string,
    walletId: string,
    ownerIdentityId: string,
    name: string,
  ): Promise<NativeDpnsMarketplaceName>;
  delistDpnsNameWithWaitResult(
    managerId: string,
    walletId: string,
    ownerIdentityId: string,
    name: string,
  ): Promise<CodegenTypes.UnsafeObject>;
  transferDpnsName(
    managerId: string,
    walletId: string,
    ownerIdentityId: string,
    name: string,
    recipientIdentityId: string,
  ): Promise<NativeDpnsMarketplaceName>;
  transferDpnsNameWithWaitResult(
    managerId: string,
    walletId: string,
    ownerIdentityId: string,
    name: string,
    recipientIdentityId: string,
  ): Promise<CodegenTypes.UnsafeObject>;
  purchaseDpnsName(
    managerId: string,
    walletId: string,
    purchaserIdentityId: string,
    name: string,
    expectedPriceCredits: string,
  ): Promise<NativeDpnsMarketplaceName>;
  purchaseDpnsNameWithWaitResult(
    managerId: string,
    walletId: string,
    purchaserIdentityId: string,
    name: string,
    expectedPriceCredits: string,
  ): Promise<CodegenTypes.UnsafeObject>;
  syncDpnsMarketplace(managerId: string, walletId: string): Promise<NativeDpnsMarketplaceSyncSummary>;

  // Queries
  dpnsGetUsernames(managerId: string, identityId: string, limit: number | null): Promise<Array<NativeDpnsUsername>>;
  dpnsResolve(managerId: string, name: string): Promise<string>;
  dpnsSearch(managerId: string, prefix: string, limit: number | null): Promise<Array<NativeDpnsUsername>>;
  dpnsGetAllContestedUsernames(
    managerId: string,
    limit: number | null,
    startAfter: string | null,
  ): Promise<Array<string>>;
  dpnsGetContestedVoteState(
    managerId: string,
    name: string,
    limit: number | null,
  ): Promise<NativeDpnsContestedVoteState>;
  dpnsGetContestedVotersForIdentity(
    managerId: string,
    name: string,
    contestantId: string,
    limit: number | null,
  ): Promise<Array<NativeDpnsContestedVoter>>;
}

export default TurboModuleRegistry.getEnforcing<Spec>('DashSdkNames');
