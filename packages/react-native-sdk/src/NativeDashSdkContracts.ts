/**
 * Turbo Module spec of the native module `DashSdkContracts`: the contracts
 * area (`contracts.ts`): data contracts, documents, contract moderation,
 * private document entries and GroveDB path elements. Codegen generates the
 * Objective-C++ protocol `NativeDashSdkContractsSpec` and the Java base class
 * `org.dashfoundation.dashsdk.reactnative.NativeDashSdkContractsSpec`, which
 * `ios/DashSdkContracts.mm` and `DashSdkContractsModule.kt` implement.
 *
 * The rules of `NativeDashSdk.ts` apply: object arguments are
 * `UnsafeObject` (their fields are those of the public type the method's doc
 * comment in `contracts.ts` names), required numbers are nullable (native
 * refuses `null`), results are plain shapes, and every promise rejects with
 * code `NATIVE_ERROR_CODE` and the `DashSdkErrorInfo` fields.
 *
 * Two kinds of result here are not plain shapes:
 *
 * - JSON text (`string`): what an SDK hands over as JSON (a contract, a
 *   document, a query's payload) crosses as the text, unparsed.
 * - `ContractKeptFieldValue` nests itself, which codegen cannot declare, so
 *   a removal record's `keptFields` is an `UnsafeObject` of tagged values.
 * - A `...WithWaitResult` method resolves with a `WalletWriteResult` of
 *   `tokens.ts`, a union codegen cannot declare, so its result is an
 *   `UnsafeObject`.
 */
import type { CodegenTypes, TurboModule } from 'react-native';
import { TurboModuleRegistry } from 'react-native';

/** Plain shape of `DataContractWithSerialization`. */
export type NativeDataContractWithSerialization = {
  json: string;
  serialization: string | null;
};

/** Plain shape of `SavedDataContract`; `change` is a `DataContractSaveChange`. */
export type NativeSavedDataContract = {
  contractId: string;
  name: string;
  version: number;
  change: string;
};

/** Plain shape of `PropertyConstraintRead`. */
export type NativePropertyConstraintRead = {
  path: string;
  kind: string;
};

/** Plain shape of `PropertyConstraintTotalRead`. */
export type NativePropertyConstraintTotalRead = {
  kind: string;
  documentType: string;
  property: string | null;
  filter: Array<string>;
};

/** Plain shape of `PropertyConstraintReferencedRead`. */
export type NativePropertyConstraintReferencedRead = {
  reference: string;
  path: string;
  kind: string;
};

/** Plain shape of `DocumentPropertyConstraint`. */
export type NativeDocumentPropertyConstraint = {
  name: string;
  ruleJson: string;
  reads: Array<NativePropertyConstraintRead>;
  readsOwner: boolean;
  readsActor: boolean;
  readsSystem: Array<string>;
  readsStored: boolean;
  readsTotals: Array<NativePropertyConstraintTotalRead>;
  readsReferenced: Array<NativePropertyConstraintReferencedRead>;
};

/** Plain shape of `AgreedFeeMultiplier`. */
export type NativeAgreedFeeMultiplier = {
  knownPermille: string;
  increaseTolerancePercent: CodegenTypes.Double;
};

/** Plain shape of `DocumentActionFeeAgreement`. */
export type NativeDocumentActionFeeAgreement = {
  owner: string;
  moderators: string;
  feeMultiplier: NativeAgreedFeeMultiplier | null;
};

/** Plain shape of `DocumentActionFeeQuote`. */
export type NativeDocumentActionFeeQuote = {
  chargedOwner: string;
  chargedModerators: string;
  agreement: NativeDocumentActionFeeAgreement;
};

/** Plain shape of `PropertyConstraintViolation`. */
export type NativePropertyConstraintViolation = {
  rule: string;
  violation: string;
  message: string;
};

/** Plain shape of `DataContractUpdateSource`. */
export type NativeDataContractUpdateSource = {
  documents: string | null;
  tokens: string | null;
  groups: string | null;
  keywords: string | null;
  description: string | null;
  config: string | null;
  carriesSharedDefinitions: boolean;
};

/** Plain shape of `DataContractSectionChanges`. */
export type NativeDataContractSectionChanges = {
  added: Array<string>;
  changed: Array<string>;
};

/** Plain shape of `DataContractUpdatePreview`. */
export type NativeDataContractUpdatePreview = {
  currentVersion: number;
  newVersion: number;
  hasChanges: boolean;
  documentTypes: NativeDataContractSectionChanges;
  tokens: NativeDataContractSectionChanges;
  groups: NativeDataContractSectionChanges;
  keywordsChanged: boolean;
  descriptionChanged: boolean;
  configChanged: boolean;
  configChangedFields: Array<string>;
  moderatorsAdded: Array<string>;
  moderatorsRemoved: Array<string>;
};

/** Plain shape of `DocumentLifecycle`. */
export type NativeDocumentLifecycle = {
  state: string;
  remainingRevisions: string;
  deletedAtMs: string;
  erasingStartedAtMs: string;
  erasingFromTimeMs: string;
  erasingFromRevision: string;
};

/** Plain shape of `DocumentEraseOutcome`: `kind` is `notSubmitted` (with `reason` and `owner`) or `submitted` (with `after`). */
export type NativeDocumentEraseOutcome = {
  kind: string;
  reason?: string;
  owner?: string | null;
  before: NativeDocumentLifecycle | null;
  after?: NativeDocumentLifecycle | null;
};

/** Plain shape of `ContractModerationDocument`. */
export type NativeContractModerationDocument = {
  documentTypeName: string;
  documentId: string;
};

/** Plain shape of `ContractModerationReason`. */
export type NativeContractModerationReason = {
  code: number | null;
  text: string;
  documents: Array<NativeContractModerationDocument> | null;
  reasonDocumentId: string | null;
};

/** Plain shape of `ContractWarning`. */
export type NativeContractWarning = {
  warnedAtMs: string;
  reason: NativeContractModerationReason;
};

/** Plain shape of `ContractModerationStatus`. */
export type NativeContractModerationStatus = {
  lists: Array<string>;
  banned: boolean | null;
  banReason: NativeContractModerationReason | null;
  suspendedUntilMs: string | null;
  suspensionReason: NativeContractModerationReason | null;
  warnings: Array<NativeContractWarning> | null;
};

/** Plain shape of `ContractModerationEntry`. */
export type NativeContractModerationEntry = {
  identityId: string;
  untilMs: string | null;
  reason: NativeContractModerationReason;
  warnings: Array<NativeContractWarning> | null;
};

/** Plain shape of `ContractModerationEntriesPage`. */
export type NativeContractModerationEntriesPage = {
  entries: Array<NativeContractModerationEntry>;
  nextStartAfter: string | null;
};

/** Plain shape of `ContractDocumentRemovalEntry`; `keptFields` maps a name to a `ContractKeptFieldValue`. */
export type NativeContractDocumentRemovalEntry = {
  documentId: string;
  documentOwnerId: string;
  moderatorId: string;
  reason: NativeContractModerationReason;
  removedAtMs: string;
  documentHash: string;
  restoredBy: string | null;
  restoredAtMs: string | null;
  keptFields: CodegenTypes.UnsafeObject;
};

/** Plain shape of `ContractDocumentRemovalsPage`. */
export type NativeContractDocumentRemovalsPage = {
  removals: Array<NativeContractDocumentRemovalEntry>;
  nextStartAfter: string | null;
};

/** Plain shape of `ContractTeamActionEvent`: `type` is `deleteSettledDocument`. */
export type NativeContractTeamActionEvent = {
  type: string;
  documentTypeName: string;
  documentId: string;
  documentLastModifiedAtMs: string;
  documentRevision: string | null;
  reason: NativeContractModerationReason;
};

/** Plain shape of `ContractTeamActionEntry`. */
export type NativeContractTeamActionEntry = {
  actionId: string;
  proposerId: string;
  proposedAtMs: string;
  event: NativeContractTeamActionEvent;
  approvalCount: number;
};

/** Plain shape of `ContractTeamActionsPage`. */
export type NativeContractTeamActionsPage = {
  actions: Array<NativeContractTeamActionEntry>;
  nextStartAtActionId: string | null;
  nextStartAtActionIdIncluded: boolean | null;
};

/** Plain shape of `ContractTeamActionSigners`. */
export type NativeContractTeamActionSigners = {
  signerIds: Array<string>;
};

/** Plain shape of `ContractModerationActionCount`. */
export type NativeContractModerationActionCount = {
  identityId: string;
  count: string;
};

/** Plain shape of `ContractModerationActionCounts`. */
export type NativeContractModerationActionCounts = {
  counts: Array<NativeContractModerationActionCount>;
};

/** Plain shape of `ContractFeePotState`. */
export type NativeContractFeePotState = {
  credits: string;
  lastClaimEpoch: number | null;
  lastClaimTimeMs: string | null;
  lastClaimantId: string | null;
};

/** Plain shape of `ContractFeePots`. */
export type NativeContractFeePots = {
  owner: NativeContractFeePotState;
  moderators: NativeContractFeePotState;
};

/** Plain shape of `ContractFeeShareOwed`. */
export type NativeContractFeeShareOwed = {
  identityId: string;
  owed: string;
};

/** Plain shape of `ContractFeeClaimEligibility`. */
export type NativeContractFeeClaimEligibility = {
  contractId: string;
  ownerPotClaimants: Array<string>;
  feeShareOwed: Array<NativeContractFeeShareOwed>;
  moderatorsPotClaimants: Array<string>;
  moderatorsPotTeam: string;
};

/** Plain shape of `ContractFeeClaimBalance`. */
export type NativeContractFeeClaimBalance = {
  identityId: string;
  balance: string;
};

/** Plain shape of `ContractFeeShareHolding`. */
export type NativeContractFeeShareHolding = {
  shares: number;
  settledIndex: string;
  unclaimed: string;
};

/** Plain shape of `ContractFeeShareOffer`. */
export type NativeContractFeeShareOffer = {
  shares: number;
  pricePerShare: string;
};

/** Plain shape of `ContractSharedOwnerPotClaim`. */
export type NativeContractSharedOwnerPotClaim = {
  claimantId: string;
  payout: string;
  holding: NativeContractFeeShareHolding | null;
  owed: string;
  paidOut: string;
};

/** Plain shape of `ClaimedContractFees`. */
export type NativeClaimedContractFees = {
  contractId: string;
  pot: string;
  potAfterClaim: NativeContractFeePotState;
  balances: Array<NativeContractFeeClaimBalance>;
  sharedOwnerPot: NativeContractSharedOwnerPotClaim | null;
};

/** Plain shape of `ContractFeeShareHoldingState`. */
export type NativeContractFeeShareHoldingState = {
  contractId: string;
  holding: NativeContractFeeShareHolding | null;
  potCredits: string;
  paidOut: string | null;
};

/** Plain shape of `ContractFeeShareHolder`. */
export type NativeContractFeeShareHolder = {
  identityId: string;
  shares: number;
  settledIndex: string;
  unclaimed: string;
};

/** Plain shape of `ContractFeeShareHoldersPage`. */
export type NativeContractFeeShareHoldersPage = {
  holders: Array<NativeContractFeeShareHolder>;
  nextStartAfter: string | null;
};

/** Plain shape of `ContractFeeShareOpenOffer`. */
export type NativeContractFeeShareOpenOffer = {
  sellerId: string;
  shares: number;
  pricePerShare: string;
};

/** Plain shape of `ContractFeeShareOffersPage`. */
export type NativeContractFeeShareOffersPage = {
  offers: Array<NativeContractFeeShareOpenOffer>;
  nextStartAfter: string | null;
};

/** Plain shape of `ContractFeeShareTransferState`. */
export type NativeContractFeeShareTransferState = {
  contractId: string;
  senderId: string;
  senderHolding: NativeContractFeeShareHolding | null;
  senderOffer: NativeContractFeeShareOffer | null;
  recipientId: string;
  recipientHolding: NativeContractFeeShareHolding | null;
};

/** Plain shape of `ContractFeeShareOfferState`. */
export type NativeContractFeeShareOfferState = {
  contractId: string;
  sellerId: string;
  offer: NativeContractFeeShareOffer | null;
};

/** Plain shape of `ContractFeeSharePurchaseState`. */
export type NativeContractFeeSharePurchaseState = {
  contractId: string;
  buyerId: string;
  buyerHolding: NativeContractFeeShareHolding | null;
  buyerBalance: string;
  sellerId: string;
  sellerHolding: NativeContractFeeShareHolding | null;
  sellerOffer: NativeContractFeeShareOffer | null;
  sellerBalance: string | null;
};

/** Plain shape of `ContractSettledDeletionRule`. */
export type NativeContractSettledDeletionRule = {
  approvals: number;
  leader: boolean;
  approversPredateDocument: boolean;
};

/** Plain shape of `ContractDocumentTypeModerationOffer`. */
export type NativeContractDocumentTypeModerationOffer = {
  documentTypeName: string;
  delete: boolean;
  deleteWithinSeconds: number | null;
  restore: boolean;
  changeableFields: Array<string>;
  settledDeletion: NativeContractSettledDeletionRule | null;
};

/** Plain shape of `ContractIdentityModerationOffer`. */
export type NativeContractIdentityModerationOffer = {
  identityId: string;
  role: string;
  userActions: Array<string>;
  documentTypes: Array<NativeContractDocumentTypeModerationOffer>;
  approveTeamActions: boolean;
};

/** Plain shape of `ContractModerationOffer`. */
export type NativeContractModerationOffer = {
  contractId: string;
  moderatorsTeam: string;
  identities: Array<NativeContractIdentityModerationOffer>;
};

/** Plain shape of `ModeratedContractUser`. */
export type NativeModeratedContractUser = {
  contractId: string;
  identityId: string;
  status: NativeContractModerationStatus;
};

/** Plain shape of `ContractDocumentDeletion`. */
export type NativeContractDocumentDeletion = {
  contractId: string;
  documentTypeName: string;
  documentId: string;
  removal: NativeContractDocumentRemovalEntry | null;
  documentBytes: string | null;
};

/** Plain shape of `ContractDocumentRestore`. */
export type NativeContractDocumentRestore = {
  contractId: string;
  documentTypeName: string;
  documentId: string;
  removal: NativeContractDocumentRemovalEntry;
};

/** Plain shape of `ContractDocumentFieldsChange`. */
export type NativeContractDocumentFieldsChange = {
  contractId: string;
  documentTypeName: string;
  documentId: string;
  revision: string | null;
  documentJson: string;
};

/** Plain shape of `ContractTeamActionSignature`. */
export type NativeContractTeamActionSignature = {
  contractId: string;
  actionId: string;
  status: string;
};

/** Plain shape of `PrivateDocumentEntry`: `payload` is `properties` (with `propertiesJson`) or `refused` (with `refusedReason`). */
export type NativePrivateDocumentEntry = {
  position: string;
  blockHeight: string;
  blockTimeMs: string;
  direction: string;
  walletIdentityId: string;
  walletKeyId: number;
  recipientIdentityId: string;
  authMode: string;
  claimedSenderIdentityId: string | null;
  claimedSenderKeyId: number | null;
  commitment: string;
  payload: string;
  propertiesJson?: string;
  refusedReason?: string;
};

/** Plain shape of `PrivateDocumentEntriesRead`. */
export type NativePrivateDocumentEntriesRead = {
  entries: Array<NativePrivateDocumentEntry>;
  cursorPosition: string;
  provedTotalCount: string | null;
  restarted: boolean;
  pagesRead: number;
  rejectedCount: number;
  identityCount: number;
  unscannedKeyCount: number;
  complete: boolean;
};

/** Plain shape of `PrivateDocumentRecipientKey`. */
export type NativePrivateDocumentRecipientKey = {
  keyId: number;
  purpose: number;
};

/** Plain shape of `PrivateDocumentEntryCreated`. */
export type NativePrivateDocumentEntryCreated = {
  commitment: string;
  senderKeyId: number;
};

export interface Spec extends TurboModule {
  // Data contracts
  fetchDataContract(managerId: string, contractId: string): Promise<string | null>;
  fetchDataContractWithSerialization(
    managerId: string,
    contractId: string,
  ): Promise<NativeDataContractWithSerialization | null>;
  loadKnownContracts(managerId: string, contracts: Array<CodegenTypes.UnsafeObject>): Promise<void>;
  saveDataContract(
    managerId: string,
    contractId: string,
    options: CodegenTypes.UnsafeObject | null,
  ): Promise<NativeSavedDataContract>;
  fetchDataContractHistory(
    managerId: string,
    contractId: string,
    options: CodegenTypes.UnsafeObject | null,
  ): Promise<string>;
  fetchDataContracts(managerId: string, contractIds: Array<string>): Promise<string>;
  fetchDataContractsByRange(managerId: string, options: CodegenTypes.UnsafeObject | null): Promise<string | null>;
  getTokenContractInfo(managerId: string, tokenId: string): Promise<string | null>;
  documentPropertyConstraints(
    managerId: string,
    serializedContract: string,
    documentType: string,
  ): Promise<Array<NativeDocumentPropertyConstraint>>;
  checkDocumentPropertyConstraints(
    managerId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<NativePropertyConstraintViolation | null>;
  documentActionFeeQuote(
    managerId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<NativeDocumentActionFeeQuote | null>;
  splitDataContractUpdateSource(text: string): Promise<NativeDataContractUpdateSource>;
  createDataContract(managerId: string, walletId: string, args: CodegenTypes.UnsafeObject): Promise<string>;
  createDataContractWithWaitResult(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
  previewDataContractUpdate(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<NativeDataContractUpdatePreview>;
  updateDataContract(managerId: string, walletId: string, args: CodegenTypes.UnsafeObject): Promise<string>;
  updateDataContractWithWaitResult(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;

  // Documents: reads
  queryDocuments(managerId: string, args: CodegenTypes.UnsafeObject): Promise<string | null>;
  fetchDocument(
    managerId: string,
    contractId: string,
    documentType: string,
    documentId: string,
  ): Promise<string | null>;
  fetchDocumentHistory(managerId: string, args: CodegenTypes.UnsafeObject): Promise<string | null>;
  documentLifecycle(
    managerId: string,
    contractId: string,
    documentType: string,
    documentId: string,
  ): Promise<NativeDocumentLifecycle | null>;
  countDocuments(managerId: string, args: CodegenTypes.UnsafeObject): Promise<string>;
  sumDocuments(managerId: string, args: CodegenTypes.UnsafeObject): Promise<string>;
  averageDocuments(managerId: string, args: CodegenTypes.UnsafeObject): Promise<string>;

  // Documents: transitions
  createDocument(managerId: string, walletId: string, args: CodegenTypes.UnsafeObject): Promise<string>;
  createDocumentWithWaitResult(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
  replaceDocument(managerId: string, walletId: string, args: CodegenTypes.UnsafeObject): Promise<string>;
  replaceDocumentWithWaitResult(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
  deleteDocument(managerId: string, walletId: string, args: CodegenTypes.UnsafeObject): Promise<string>;
  deleteDocumentWithWaitResult(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
  deleteDocumentByValues(managerId: string, walletId: string, args: CodegenTypes.UnsafeObject): Promise<string>;
  eraseDocument(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<NativeDocumentEraseOutcome>;
  eraseDocumentWithWaitResult(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
  transferDocument(managerId: string, walletId: string, args: CodegenTypes.UnsafeObject): Promise<string>;
  transferDocumentWithWaitResult(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
  setDocumentPrice(managerId: string, walletId: string, args: CodegenTypes.UnsafeObject): Promise<string>;
  setDocumentPriceWithWaitResult(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
  purchaseDocument(managerId: string, walletId: string, args: CodegenTypes.UnsafeObject): Promise<string>;
  purchaseDocumentWithWaitResult(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;

  // Contract moderation: reads
  contractModerationStatus(
    managerId: string,
    contractId: string,
    identityId: string,
    lists: Array<string> | null,
  ): Promise<NativeContractModerationStatus | null>;
  contractModerationEntries(
    managerId: string,
    contractId: string,
    list: string,
    options: CodegenTypes.UnsafeObject | null,
  ): Promise<NativeContractModerationEntriesPage | null>;
  contractDocumentRemovals(
    managerId: string,
    contractId: string,
    documentTypeName: string,
    options: CodegenTypes.UnsafeObject | null,
  ): Promise<NativeContractDocumentRemovalsPage | null>;
  contractDocumentRemovalsByIds(
    managerId: string,
    contractId: string,
    documentTypeName: string,
    documentIds: Array<string>,
  ): Promise<NativeContractDocumentRemovalsPage | null>;
  contractTeamActions(
    managerId: string,
    contractId: string,
    status: string,
    options: CodegenTypes.UnsafeObject | null,
  ): Promise<NativeContractTeamActionsPage | null>;
  contractTeamActionSigners(
    managerId: string,
    contractId: string,
    status: string,
    actionId: string,
  ): Promise<NativeContractTeamActionSigners | null>;
  contractModerationActionCounts(
    managerId: string,
    contractId: string,
  ): Promise<NativeContractModerationActionCounts | null>;
  contractFeePots(managerId: string, contractId: string): Promise<NativeContractFeePots | null>;

  // Contract moderation: the wallet's actions (iOS only)
  contractFeeClaimEligibility(
    managerId: string,
    walletId: string,
    contractId: string,
  ): Promise<NativeContractFeeClaimEligibility>;
  claimContractFees(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<NativeClaimedContractFees>;
  claimContractFeesWithWaitResult(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;

  // Contract fee shares (protocol version 16)
  contractFeeShareHolding(
    managerId: string,
    contractId: string,
    identityId: string,
  ): Promise<NativeContractFeeShareHoldingState | null>;
  contractFeeShareHolders(
    managerId: string,
    contractId: string,
    options: CodegenTypes.UnsafeObject | null,
  ): Promise<NativeContractFeeShareHoldersPage | null>;
  contractFeeShareOffers(
    managerId: string,
    contractId: string,
    options: CodegenTypes.UnsafeObject | null,
  ): Promise<NativeContractFeeShareOffersPage | null>;
  contractFeeShareOffer(
    managerId: string,
    contractId: string,
    sellerId: string,
  ): Promise<NativeContractFeeShareOpenOffer | null>;
  transferFeeShares(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<NativeContractFeeShareTransferState>;
  transferFeeSharesWithWaitResult(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
  offerFeeShares(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<NativeContractFeeShareOfferState>;
  offerFeeSharesWithWaitResult(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
  withdrawFeeShareOffer(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<NativeContractFeeShareOfferState>;
  withdrawFeeShareOfferWithWaitResult(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
  purchaseFeeShares(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<NativeContractFeeSharePurchaseState>;
  purchaseFeeSharesWithWaitResult(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
  contractModerationOffer(
    managerId: string,
    walletId: string,
    contractId: string,
  ): Promise<NativeContractModerationOffer>;
  moderateContractUser(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<NativeModeratedContractUser>;
  moderateContractUserWithWaitResult(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
  deleteContractDocument(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<NativeContractDocumentDeletion>;
  deleteContractDocumentWithWaitResult(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
  restoreContractDocument(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<NativeContractDocumentRestore>;
  restoreContractDocumentWithWaitResult(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
  changeContractDocumentFields(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<NativeContractDocumentFieldsChange>;
  changeContractDocumentFieldsWithWaitResult(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
  proposeSettledContractDocumentDeletion(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<NativeContractTeamActionSignature>;
  proposeSettledContractDocumentDeletionWithWaitResult(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
  approveContractTeamAction(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<NativeContractTeamActionSignature>;
  approveContractTeamActionWithWaitResult(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;

  // Private document entries
  readPrivateDocumentEntries(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<NativePrivateDocumentEntriesRead>;
  privateDocumentRecipientKeys(
    managerId: string,
    identityId: string,
  ): Promise<Array<NativePrivateDocumentRecipientKey>>;
  privateDocumentCreateFee(
    managerId: string,
    contractId: string,
    documentTypeName: string,
    entryCount: number | null,
  ): Promise<string>;
  createPrivateDocumentEntry(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<NativePrivateDocumentEntryCreated>;
  createPrivateDocumentEntryWithWaitResult(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;

  // GroveDB
  groveDbPathElements(managerId: string, path: Array<string>, keys: Array<string>): Promise<string | null>;
}

export default TurboModuleRegistry.getEnforcing<Spec>('DashSdkContracts');
