/**
 * Contracts and documents: data contracts, documents, contract moderation,
 * private document entries and GroveDB path elements (Settings > Contracts
 * and the data contract and document queries of the reference apps).
 *
 * This area's calls go here, over the native module `DashSdkContracts`
 * (`NativeDashSdkContracts.ts`), with its public types; `index.ts` re-exports
 * this file. See "Package layout" in the README for the checklist of a new
 * call.
 *
 * Two encodings here differ from the rest of the package, both because the
 * SDK's own form is passed on:
 *
 * - **Base58 ids.** A read the SDK makes with a base58 string id (every
 *   contract, document, token and moderation query) takes and returns that
 *   base58 string, the form Platform shows ids in. A call the SDK makes with
 *   32 bytes (every transition, every wallet call) takes hex, as everywhere
 *   else. Each argument's doc says which.
 * - **JSON text.** A contract, a document and the payload of a document
 *   query are JSON whose shape Platform defines; both SDKs hand it over as
 *   JSON, and it crosses as that text (`string`), unparsed. Parse it with a
 *   parser that keeps large integers if they matter. The two SDKs do not
 *   always produce the same JSON for the same call; where they differ, the
 *   doc comment says so.
 */
import NativeDashSdkContracts from './NativeDashSdkContracts';
import { call } from './internal/call';
import type { Credits, Hex, IdentityId, ManagerId, UInt64String, WalletId } from './types';
import type { WalletWriteResult } from './tokens';

// ---------------------------------------------------------------------------
// Types: data contracts
// ---------------------------------------------------------------------------

/** A data contract with its platform serialization. */
export interface DataContractWithSerialization {
  /** The contract as the SDK's JSON text. */
  json: string;
  /**
   * The contract's versioned platform serialization, as hex: what
   * {@link loadKnownContracts} and {@link documentPropertyConstraints} take.
   * `null` when the network omitted it.
   */
  serialization: Hex | null;
}

/** A contract to put in the SDK's context ({@link loadKnownContracts}). */
export interface KnownContract {
  /** The contract id, base58. */
  contractId: string;
  /** Its versioned platform serialization, as hex (not its JSON). */
  serialization: Hex;
}

/** Options of {@link saveDataContract}. */
export interface SaveDataContractOptions {
  /**
   * The name to store a new contract under. Left out or blank, the SDK makes
   * one from its first document type, its token or its id. A contract that is
   * already stored keeps its name.
   */
  name?: string;
  /**
   * The version the caller knows Platform holds, such as the new version of
   * an update just confirmed. An older answer, from a node that is behind, is
   * refused and nothing is written.
   */
  minimumVersion?: number;
}

/**
 * What {@link saveDataContract} did to the stored contract:
 *
 * - `added`: it was not stored; it is now.
 * - `updated`: a newer version replaced the stored one.
 * - `unchanged`: the stored version is the fetched one. Its rows were written
 *   again, which repairs rows an older build stored incompletely.
 * - `keptNewer`: the stored version is newer than the fetched one (the node
 *   is behind) and was kept.
 */
export type DataContractSaveChange = 'added' | 'updated' | 'unchanged' | 'keptNewer';

/** The contract {@link saveDataContract} left in the SDK's store. */
export interface SavedDataContract {
  /** The contract id, hex: the `contractId` of its `storedTokens` rows. */
  contractId: Hex;
  /** The name it is stored under. */
  name: string;
  /** The version stored now. */
  version: number;
  change: DataContractSaveChange;
}

/** Options of {@link fetchDataContractHistory}; each one left out is left to the SDK. */
export interface DataContractHistoryOptions {
  /**
   * The most entries to return, 1 to 10, taken from the newest; left out,
   * Platform's default (10).
   */
  limit?: number;
  /** Leave out or 0: the read asks for proofs, and Platform refuses an offset on a proved read. */
  offset?: number;
  /** Milliseconds since the Unix epoch: the entries stored after it. */
  startAtMs?: UInt64String;
}

/**
 * One entry of {@link fetchDataContractHistory}'s JSON text: one version of
 * the contract.
 */
export interface DataContractHistoryEntry {
  /** When this version was stored, in milliseconds since the Unix epoch. */
  time_ms: number;
  /** The contract's version. */
  version: number;
  /** The contract's id and owner id, base58. */
  contract: { id: string; owner_id: string };
}

/** Options of {@link fetchDataContractsByRange}; each one left out is left to the SDK. */
export interface DataContractsByRangeOptions {
  limit?: number;
  /** A contract id, base58: the page starts after it. */
  startAfter?: string;
  /** A contract id, base58: the page starts at it. */
  startAt?: string;
  /** Only the ids, with no contract bodies. */
  idsOnly?: boolean;
}

/** One property a `propertyConstraints` rule reads, and how. */
export interface PropertyConstraintRead {
  /** The property's path in the document. */
  path: string;
  /**
   * How it is read: `value`, `presence`, `text`, `identifier`, `length`,
   * `count`, `elements` or `bytes`, or a name this SDK does not know yet.
   */
  kind: string;
}

/** A `countOf` or `sumOf` total a rule reads. */
export interface PropertyConstraintTotalRead {
  /** `countOf` or `sumOf`, or a name this SDK does not know yet. */
  kind: string;
  documentType: string;
  /** The property a `sumOf` totals; `null` for a `countOf`. */
  property: string | null;
  filter: string[];
}

/** A value of a referenced document a rule reads. */
export interface PropertyConstraintReferencedRead {
  reference: string;
  path: string;
  /** As {@link PropertyConstraintRead.kind}. */
  kind: string;
}

/** One `propertyConstraints` rule of a document type (protocol version 14). */
export interface DocumentPropertyConstraint {
  name: string;
  /** The rule's declaration, as JSON text. */
  ruleJson: string;
  reads: PropertyConstraintRead[];
  readsOwner: boolean;
  readsActor: boolean;
  /** The system values it reads (`$createdAt`, `$revision`, ...). */
  readsSystem: string[];
  /** Whether it reads the stored version of the document (`$old.`). */
  readsStored: boolean;
  readsTotals: PropertyConstraintTotalRead[];
  readsReferenced: PropertyConstraintReferencedRead[];
}

/** The first `propertyConstraints` rule a document would break. */
export interface PropertyConstraintViolation {
  rule: string;
  /**
   * Why: `NotMet`, `Overflow`, `DivisionByZero`, `NegativeExponent` or
   * `NotAnInteger`, or a name this SDK does not know yet.
   */
  violation: string;
  message: string;
}

/** Arguments of {@link checkDocumentPropertyConstraints}. */
export interface CheckDocumentPropertyConstraintsArgs {
  /** The contract's platform serialization, as hex. */
  serializedContract: Hex;
  documentType: string;
  /** The properties the document would be created with, as JSON text. */
  propertiesJson: string;
  /** The identity that would own it. */
  ownerId: IdentityId;
}

/**
 * A contract's source split into the sections an update takes. Each section
 * is JSON text (`description` plain text), `null` when the source has none.
 */
export interface DataContractUpdateSource {
  documents: string | null;
  tokens: string | null;
  groups: string | null;
  keywords: string | null;
  description: string | null;
  config: string | null;
  /** Whether the source carries shared definitions. */
  carriesSharedDefinitions: boolean;
}

/**
 * The sections of a contract to register ({@link createDataContract}). Every
 * section but `documentSchemasJson` may be left out; JSON fields are JSON
 * text, passed to the SDK unchanged.
 */
export interface CreateDataContractArgs {
  ownerIdentityId: IdentityId;
  /** Document schemas keyed by type name; `"{}"` for a token-only contract. */
  documentSchemasJson: string;
  /** Token configurations keyed by position (`"0"`, ...). */
  tokenSchemasJson?: string;
  groupsJson?: string;
  /** A JSON array of strings. */
  keywordsJson?: string;
  description?: string;
  contractConfigJson?: string;
}

/** The new sections of a contract to update ({@link previewDataContractUpdate}). */
export interface DataContractUpdateArgs extends CreateDataContractArgs {
  /** The 32-byte contract id, as hex. */
  contractId: Hex;
}

/** Arguments of {@link updateDataContract}. */
export interface UpdateDataContractArgs extends DataContractUpdateArgs {
  /**
   * The version the contract must have now; the update is refused if it has
   * moved. Left out, the SDK does not check it. `0` is refused on both
   * platforms: on iOS by the Swift SDK, on Android by the bridge (a `bridge`
   * error), because the Kotlin SDK takes `0` to mean no check.
   */
  expectedCurrentVersion?: number;
}

/** What an update adds and changes in one section of a contract. */
export interface DataContractSectionChanges {
  added: string[];
  changed: string[];
}

/** What {@link updateDataContract} would change, before it is signed. */
export interface DataContractUpdatePreview {
  currentVersion: number;
  newVersion: number;
  hasChanges: boolean;
  documentTypes: DataContractSectionChanges;
  tokens: DataContractSectionChanges;
  groups: DataContractSectionChanges;
  keywordsChanged: boolean;
  descriptionChanged: boolean;
  configChanged: boolean;
  configChangedFields: string[];
  moderatorsAdded: string[];
  moderatorsRemoved: string[];
}

// ---------------------------------------------------------------------------
// Types: documents
// ---------------------------------------------------------------------------

/** Arguments of {@link queryDocuments}. */
export interface QueryDocumentsArgs {
  /** The contract id, base58. */
  contractId: string;
  documentType: string;
  /**
   * The filter, as JSON text: an array of
   * `{"field": <name>, "operator": <op>, "value": <value>}` objects, with
   * `op` one of `=` (or `==`), `>`, `>=`, `<`, `<=`, `in`, `startsWith`,
   * `contains`, `containsAny`.
   */
  where?: string;
  /**
   * The order, as JSON text: an array of
   * `{"field": <name>, "ascending": true | false}` objects.
   */
  orderBy?: string;
  /** The most documents to return; left out, the SDK's default (100). */
  limit?: number;
  /**
   * The next page: the `$id` (base58) of the last document of the previous
   * page, with the same `where`, `orderBy` and `limit`. Left out, the first
   * page. The page starts after that document in the index's order; if that
   * document changed on an ordered field since, the page starts from its new
   * place, and if it was deleted the call rejects. A page with fewer
   * documents than `limit` is the last.
   */
  startAfter?: string;
}

/** Which revisions of a keep-history document {@link fetchDocumentHistory} reads. */
export type DocumentHistoryFilter =
  /** Revisions written at or after `timeMs`, oldest first; `"0"` reads from the start. */
  | { kind: 'startAtTime'; timeMs: UInt64String }
  /** Revisions after the last entry of the previous page (its `time_ms` and `revision`). */
  | { kind: 'startAfter'; timeMs: UInt64String; revision: UInt64String }
  /** Revisions from the history sequence number `revision` on. */
  | { kind: 'startAtRevision'; revision: UInt64String }
  /** Exactly the revision at `revision`; the limit must be one. */
  | { kind: 'revision'; revision: UInt64String };

/** Arguments of {@link fetchDocumentHistory}. */
export interface FetchDocumentHistoryArgs {
  /** The contract id, base58. */
  contractId: string;
  documentType: string;
  /** The document id, base58. */
  documentId: string;
  /** Left out, the SDK's default: from the start (`startAtTime` 0). */
  filter?: DocumentHistoryFilter;
  /** At most ten; left out, the SDK's default. */
  limit?: number;
}

/** Where a keep-history document stands. */
export type DocumentLifecycleState = 'active' | 'deleted' | 'erasing' | 'absent';

/** A keep-history document's lifecycle, as its history query proves it. */
export interface DocumentLifecycle {
  state: DocumentLifecycleState;
  remainingRevisions: UInt64String;
  deletedAtMs: UInt64String;
  erasingStartedAtMs: UInt64String;
  erasingFromTimeMs: UInt64String;
  erasingFromRevision: UInt64String;
}

/** Arguments of {@link countDocuments}. */
export interface DocumentAggregateArgs {
  /** The contract id, base58. */
  contractId: string;
  documentType: string;
  /**
   * As {@link QueryDocumentsArgs.where}; the range operators `between`,
   * `betweenExcludeBounds`, `betweenExcludeLeft` and `betweenExcludeRight`
   * (value `[lower, upper]`) are taken here too.
   */
  where?: string;
  /**
   * The order, as JSON text: an array of
   * `{"field": <name>, "direction": "asc" | "desc"}` objects. Not the
   * `ascending` flag {@link QueryDocumentsArgs.orderBy} takes: the aggregate
   * queries read a direction string.
   */
  orderBy?: string;
  /** A JSON array of property names to group by, as JSON text. */
  groupBy?: string;
  /**
   * The most groups to return; left out, the server's default (the SDKs'
   * `-1`). Both SDKs refuse 0.
   */
  limit?: number;
}

/** Arguments of {@link sumDocuments} and {@link averageDocuments}. */
export interface DocumentSumArgs extends DocumentAggregateArgs {
  /** The integer property to total. */
  property: string;
}

/** A document of a contract, by 32-byte ids (hex). */
export interface DocumentRef {
  contractId: Hex;
  documentType: string;
  documentId: Hex;
}

/** The fee multiplier a signer knew, and how far above it they accept to pay. */
export interface AgreedFeeMultiplier {
  /**
   * The multiplier the fee shown was priced with, in permille (`"1000"` is
   * 1x). The current epoch's is the `fee_multiplier_permille` of
   * `getCurrentEpoch`.
   */
  knownPermille: UInt64String;
  /**
   * How far above it the multiplier of the epoch the write executes in may
   * be, in percent of it: 20 accepts up to 1.2 times. A lower one is always
   * accepted.
   */
  increaseTolerancePercent: number;
}

/**
 * What the signer of a document write agrees to pay in action fees (a
 * document type's `actionFees`, protocol version 14).
 *
 * Platform reads the contract when the write executes, not when it was
 * signed, so a write its document type charges for names the fee its signer
 * saw. Without an agreement Platform refuses it (40132), with one that is not
 * what the type declares too (40133), and when the executing epoch's fee
 * multiplier is above what the agreement tolerates (40134). An agreement on a
 * write that is not charged is ignored.
 *
 * Take it from {@link documentActionFeeQuote} over the contract the user was
 * shown. The writes never build one from the contract they fetch, so a fee
 * changed since is refused instead of paid.
 */
export interface DocumentActionFeeAgreement {
  /** The owner part the document type declares, before any multiplier. */
  owner: Credits;
  /** The moderators part the document type declares, before any multiplier. */
  moderators: Credits;
  /** The terms of a fee priced by the fee multiplier; `null` agrees to a fixed fee. */
  feeMultiplier: AgreedFeeMultiplier | null;
}

/** A document action a type may charge a fee for, as its `actionFees` keyword names it. */
export type DocumentFeeAction = 'create' | 'replace' | 'delete' | 'transfer' | 'update_price' | 'purchase';

/** Arguments of {@link documentActionFeeQuote}. */
export interface DocumentActionFeeQuoteArgs {
  /** The platform serialization of the contract the user was shown, as hex. */
  serializedContract: Hex;
  documentType: string;
  action: DocumentFeeAction;
  /** The multiplier the fee shown is priced with; a fixed fee ignores it. */
  feeMultiplier: AgreedFeeMultiplier;
}

/** The action fee a document type charges for an action, to show before the user agrees to it. */
export interface DocumentActionFeeQuote {
  /**
   * What goes to the contract's owner pot at the known multiplier. The
   * contract owner does not pay this part of its own contract unless the
   * contract declares fee shares.
   */
  chargedOwner: Credits;
  /** What goes to the contract's moderators pot at the known multiplier. */
  chargedModerators: Credits;
  /** What to pass to the write once the user agrees. */
  agreement: DocumentActionFeeAgreement;
}

/** What every document write but the erase takes beside its own arguments. */
interface ActionFeeArgs {
  /**
   * What the signer agrees to pay in action fees. Left out or `null`, nothing,
   * and Platform then refuses the write where the document type charges for it.
   */
  actionFeeAgreement?: DocumentActionFeeAgreement | null;
}

/** Arguments of {@link createDocument}. */
export interface CreateDocumentArgs extends ActionFeeArgs {
  ownerIdentityId: IdentityId;
  contractId: Hex;
  documentType: string;
  /**
   * The properties as a JSON object (text): byte arrays as hex, identifiers
   * as base58; `"{}"` for a type with no required property.
   */
  propertiesJson: string;
  /**
   * The most the owner pays into the contest a contested document joins.
   * Left out, the current fund to join, read just before signing.
   */
  maxContestFund?: Credits;
}

/** Arguments of {@link replaceDocument}. */
export interface ReplaceDocumentArgs extends DocumentRef, ActionFeeArgs {
  ownerIdentityId: IdentityId;
  /** The new properties, as for {@link CreateDocumentArgs.propertiesJson}. */
  propertiesJson: string;
}

/** Arguments of {@link deleteDocument}. */
export interface DeleteDocumentArgs extends DocumentRef, ActionFeeArgs {
  ownerIdentityId: IdentityId;
}

/** Arguments of {@link deleteDocumentByValues}. */
export interface DeleteDocumentByValuesArgs extends DeleteDocumentArgs {
  /** The document's own properties as created, and `$createdAt` where its entries commit to it. */
  propertiesJson: string;
}

/** Arguments of {@link eraseDocument}. */
export interface EraseDocumentArgs extends DocumentRef {
  submittingIdentityId: IdentityId;
}

/** Arguments of {@link transferDocument}. */
export interface TransferDocumentArgs extends DocumentRef, ActionFeeArgs {
  ownerIdentityId: IdentityId;
  recipientId: IdentityId;
}

/** Arguments of {@link setDocumentPrice}. */
export interface SetDocumentPriceArgs extends DocumentRef, ActionFeeArgs {
  ownerIdentityId: IdentityId;
  /**
   * `"0"` does not take the document off sale: from protocol version 16 anyone
   * who may buy it can then take it for the fees alone. A transfer to its
   * current owner removes the price.
   */
  price: Credits;
}

/** Arguments of {@link purchaseDocument}. */
export interface PurchaseDocumentArgs extends DocumentRef, ActionFeeArgs {
  purchaserId: IdentityId;
  /**
   * The document's own price. `"0"` buys one priced at 0, for the fees alone,
   * where `zeroPriceIsFree` of `protocolVersionInfo` is `true`.
   */
  price: Credits;
}

/** Why {@link eraseDocument} submitted nothing. */
export type DocumentEraseNotSubmittedReason = 'active' | 'absent' | 'notNewestOwner' | 'preflightUnavailable';

/**
 * What {@link eraseDocument} did, with the lifecycle observed before and
 * after (`null` when it could not be read).
 */
export type DocumentEraseOutcome =
  | {
      kind: 'notSubmitted';
      reason: DocumentEraseNotSubmittedReason;
      /** The newest owner, base58, for `notNewestOwner`; `null` otherwise. */
      owner: string | null;
      before: DocumentLifecycle | null;
    }
  | { kind: 'submitted'; before: DocumentLifecycle | null; after: DocumentLifecycle | null };

// ---------------------------------------------------------------------------
// Types: contract moderation
// ---------------------------------------------------------------------------

/** A moderated contract's lists. */
export type ContractModerationList = 'banlist' | 'suspensions' | 'warnings';

/** A team action's status. */
export type ContractTeamActionStatus = 'active' | 'closed';

/** A document a moderation reason names (ids base58). */
export interface ContractModerationDocument {
  documentTypeName: string;
  documentId: string;
}

/** Why a moderator acted. */
export interface ContractModerationReason {
  code: number | null;
  text: string;
  documents: ContractModerationDocument[] | null;
  /** base58. */
  reasonDocumentId: string | null;
}

/** One warning of an identity. */
export interface ContractWarning {
  warnedAtMs: UInt64String;
  reason: ContractModerationReason;
}

/** One identity's moderation status on a contract (ids base58, times in milliseconds). */
export interface ContractModerationStatus {
  lists: ContractModerationList[];
  banned: boolean | null;
  banReason: ContractModerationReason | null;
  suspendedUntilMs: UInt64String | null;
  suspensionReason: ContractModerationReason | null;
  warnings: ContractWarning[] | null;
}

/** One entry of a moderation list. */
export interface ContractModerationEntry {
  /** base58. */
  identityId: string;
  untilMs: UInt64String | null;
  reason: ContractModerationReason;
  warnings: ContractWarning[] | null;
}

/** One page of a moderation list. */
export interface ContractModerationEntriesPage {
  entries: ContractModerationEntry[];
  /**
   * Pass as `startAfter` for the next page; `null` after a page shorter than
   * the limit. A full last page still carries one, and the page after it is
   * empty.
   */
  nextStartAfter: string | null;
}

/** Options of {@link contractModerationEntries} and {@link contractDocumentRemovals}. */
export interface ContractModerationPageOptions {
  /** The previous page's `nextStartAfter`; left out for the first page. */
  startAfter?: string;
  /** Left out, the page cap of the network queried. */
  limit?: number;
}

/**
 * A value a removal record keeps of its document, tagged with its platform
 * kind. 64-bit integers are decimal strings, identifiers base58, bytes hex.
 */
export type ContractKeptFieldValue =
  | { type: 'null' }
  | { type: 'bool'; value: boolean }
  | { type: 'int'; value: string }
  | { type: 'uint'; value: UInt64String }
  | { type: 'int128'; value: string }
  | { type: 'uint128'; value: string }
  | { type: 'double'; value: number }
  | { type: 'string'; value: string }
  | { type: 'identifier'; value: string }
  | { type: 'bytes'; value: Hex }
  | { type: 'array'; value: ContractKeptFieldValue[] }
  | { type: 'object'; value: { [name: string]: ContractKeptFieldValue } };

/** A document removal record (ids base58). */
export interface ContractDocumentRemovalEntry {
  documentId: string;
  documentOwnerId: string;
  moderatorId: string;
  reason: ContractModerationReason;
  removedAtMs: UInt64String;
  documentHash: string;
  restoredBy: string | null;
  restoredAtMs: UInt64String | null;
  keptFields: { [name: string]: ContractKeptFieldValue };
}

/** One page of removal records. */
export interface ContractDocumentRemovalsPage {
  removals: ContractDocumentRemovalEntry[];
  /**
   * As in {@link ContractModerationEntriesPage}. Always `null` for
   * {@link contractDocumentRemovalsByIds}, which has no next page.
   */
  nextStartAfter: string | null;
}

/** What a team action does. */
export interface ContractTeamActionEvent {
  type: 'deleteSettledDocument';
  documentTypeName: string;
  documentId: string;
  documentLastModifiedAtMs: UInt64String;
  documentRevision: UInt64String | null;
  reason: ContractModerationReason;
}

/** One team action (ids base58). */
export interface ContractTeamActionEntry {
  actionId: string;
  proposerId: string;
  proposedAtMs: UInt64String;
  event: ContractTeamActionEvent;
  approvalCount: number;
}

/** One page of team actions. */
export interface ContractTeamActionsPage {
  actions: ContractTeamActionEntry[];
  nextStartAtActionId: string | null;
  nextStartAtActionIdIncluded: boolean | null;
}

/** Options of {@link contractTeamActions}. */
export interface ContractTeamActionsOptions {
  startAtActionId?: string;
  /** Left out, the SDK's default (`false`). */
  startAtActionIdIncluded?: boolean;
  limit?: number;
}

/** The identities that signed a team action (base58). */
export interface ContractTeamActionSigners {
  signerIds: string[];
}

/** How many moderation actions one identity took. */
export interface ContractModerationActionCount {
  identityId: string;
  count: UInt64String;
}

/** Moderation action counts of a contract. */
export interface ContractModerationActionCounts {
  counts: ContractModerationActionCount[];
}

/** One fee pot of a contract. */
export interface ContractFeePotState {
  credits: Credits;
  lastClaimEpoch: number | null;
  lastClaimTimeMs: UInt64String | null;
  lastClaimantId: string | null;
}

/** A contract's fee pots. */
export interface ContractFeePots {
  owner: ContractFeePotState;
  moderators: ContractFeePotState;
}

/** A contract fee pot. */
export type ContractFeePot = 'owner' | 'moderators';

/** What a claim of a shared owner pot would pay one identity (id base58). */
export interface ContractFeeShareOwed {
  identityId: string;
  /** The credits its holding is owed, as the SDK computed them when the holding was read. */
  owed: Credits;
}

/** Who may claim a contract's fee pots (ids base58). */
export interface ContractFeeClaimEligibility {
  contractId: string;
  /**
   * The wallet's identities that may claim the owner pot: the contract owner,
   * or, for a contract that declares fee shares, the identities that hold a
   * holding of them now.
   */
  ownerPotClaimants: string[];
  /**
   * What a claim of the owner pot would pay each of its claimants, for a
   * contract that declares fee shares (protocol version 16); empty for any
   * other contract. A claim is worth sending when the amount is more than
   * its fee.
   */
  feeShareOwed: ContractFeeShareOwed[];
  moderatorsPotClaimants: string[];
  /** The moderators pot's team, as the Swift SDK names it. */
  moderatorsPotTeam: string;
}

/** Arguments of {@link claimContractFees}. */
export interface ClaimContractFeesArgs {
  claimantIdentityId: IdentityId;
  contractId: Hex;
  pot: ContractFeePot;
}

/** A claimant's balance after a claim. */
export interface ContractFeeClaimBalance {
  identityId: string;
  balance: Credits;
}

/**
 * What the wait of a claim established about the payout the claim made out of
 * a shared owner pot, as the SDK decided it from the proof and the receipt:
 *
 * - `holding`: the claim paid the claimant's holding;
 * - `wholePotOrHolding`: the claim executed in a block that also records a
 *   payout of the whole pot by the claimant, and the proof does not say which
 *   of the two this claim was;
 * - `notEstablished`: the proved block holds no receipt of the claim.
 */
export type ContractSharedOwnerPotPayout = 'holding' | 'wholePotOrHolding' | 'notEstablished';

/**
 * The state of a shared owner pot beside the pot and the claimant's balance
 * ({@link ClaimedContractFees.sharedOwnerPot}). It names no amount paid: no
 * proof gives one. {@link ContractFeeClaimEligibility.feeShareOwed} gives
 * what a holding is owed before a claim.
 */
export interface ContractSharedOwnerPotClaim {
  /** The identity that claimed, base58. */
  claimantId: string;
  payout: ContractSharedOwnerPotPayout;
  /** The claimant's holding in the proved state; `null` when the claim removed one without shares. */
  holding: ContractFeeShareHolding | null;
  /** What the holding is owed again in the proved state: `"0"` right after a claim that paid it. */
  owed: Credits;
  /** What the holders were ever paid out of the pot. */
  paidOut: UInt128String;
}

/** What {@link claimContractFees} claimed. */
export interface ClaimedContractFees {
  contractId: string;
  pot: ContractFeePot;
  potAfterClaim: ContractFeePotState;
  balances: ContractFeeClaimBalance[];
  /**
   * Set for the owner pot of a contract that shares it among the holders of
   * its fee shares (protocol version 16), `null` for a pot paid out whole.
   * `potAfterClaim` is then the owner pot in the proved state, and its last
   * claim is the last payout of the whole pot, `null` when there was none.
   * Which of the two a claim is follows from what the network held when it
   * took the claim, not from the contract the caller read.
   */
  sharedOwnerPot: ContractSharedOwnerPotClaim | null;
}

// ---------------------------------------------------------------------------
// Types: contract fee shares (protocol version 16)
// ---------------------------------------------------------------------------

/**
 * An unsigned 128-bit integer as a decimal string. JavaScript numbers hold
 * neither 64 nor 128 bits: read it with `BigInt(value)`.
 */
export type UInt128String = string;

/** What one identity holds of a contract's fee shares. */
export interface ContractFeeShareHolding {
  /** How many of the contract's shares the identity holds. */
  shares: number;
  /** The credits one share had earned when the holding was last settled. */
  settledIndex: UInt128String;
  /**
   * The credits the holding had earned when it was last settled and has not
   * claimed. It is not what the holding is owed now, which also counts what
   * its shares earned since.
   */
  unclaimed: Credits;
}

/** A standing offer of fee shares for sale. */
export interface ContractFeeShareOffer {
  /** How many of the seller's shares are for sale. */
  shares: number;
  /** The credits a buyer pays for one share. */
  pricePerShare: Credits;
}

/**
 * One identity's holding of a contract's fee shares, with the owner pot and
 * what the holders were paid out of it ({@link contractFeeShareHolding}). It
 * does not say what the holding is owed: for the identities of a wallet,
 * {@link contractFeeClaimEligibility} gives that (`feeShareOwed`).
 */
export interface ContractFeeShareHoldingState {
  /** The contract the holding was read for, base58. */
  contractId: string;
  /** `null` when the identity holds no fee shares of the contract. */
  holding: ContractFeeShareHolding | null;
  /** The credits in the contract's owner fee pot, on a contract without fee shares too. */
  potCredits: Credits;
  /** What the holders were ever paid out of the pot; `null` when the contract declares no fee shares. */
  paidOut: UInt128String | null;
}

/** One holder of a contract's fee shares (id base58). */
export interface ContractFeeShareHolder extends ContractFeeShareHolding {
  identityId: string;
}

/** Options of {@link contractFeeShareHolders} and {@link contractFeeShareOffers}. */
export interface ContractFeeSharePageOptions {
  /** The previous page's `nextStartAfter` (base58); left out for the first page. */
  startAfter?: string;
  /** Left out, the page cap of the network queried. Passed on as it is. */
  limit?: number;
}

/** One page of the holders of a contract's fee shares, in identity id order. */
export interface ContractFeeShareHoldersPage {
  holders: ContractFeeShareHolder[];
  /** The cursor of the next page; `null` when this page is the last. */
  nextStartAfter: string | null;
}

/** One identity's open offer of fee shares for sale (id base58). */
export interface ContractFeeShareOpenOffer extends ContractFeeShareOffer {
  sellerId: string;
}

/**
 * One page of the open offers of a contract's fee shares, in seller id order:
 * the only order the offers are stored in. No page is sorted by price, so the
 * cheapest offer is found by reading every page.
 */
export interface ContractFeeShareOffersPage {
  offers: ContractFeeShareOpenOffer[];
  /** The cursor of the next page; `null` when this page is the last. */
  nextStartAfter: string | null;
}

/** Arguments of {@link transferFeeShares}. */
export interface TransferFeeSharesArgs {
  /** The identity that holds the shares and signs, one the wallet holds. */
  senderId: IdentityId;
  contractId: Hex;
  /** The identity that receives them. It must exist. */
  recipientId: IdentityId;
  /** How many shares move. Passed on as it is. */
  shares: number;
}

/** Arguments of {@link offerFeeShares}. */
export interface OfferFeeSharesArgs {
  /** The identity that holds the shares and signs, one the wallet holds. */
  sellerId: IdentityId;
  contractId: Hex;
  /** How many of its shares it offers. Passed on as it is. */
  shares: number;
  /** The credits a buyer pays for one share. Passed on as it is. */
  pricePerShare: Credits;
}

/** Arguments of {@link withdrawFeeShareOffer}. */
export interface WithdrawFeeShareOfferArgs {
  /** The identity whose offer is withdrawn and that signs, one the wallet holds. */
  sellerId: IdentityId;
  contractId: Hex;
}

/** Arguments of {@link purchaseFeeShares}. */
export interface PurchaseFeeSharesArgs {
  /** The identity that buys and signs, one the wallet holds. */
  buyerId: IdentityId;
  contractId: Hex;
  /** The identity whose offer it buys from. */
  sellerId: IdentityId;
  /** How many of the offered shares it buys. Any part of an offer may be bought. */
  shares: number;
  /**
   * The most credits the buyer agrees to pay for the shares, in all. It is
   * the caller's own limit and nothing fills it in: for an offer read at
   * `pricePerShare`, `String(BigInt(shares) * BigInt(offer.pricePerShare))`.
   * Platform charges the seller's price when it comes to less, and refuses
   * the purchase, with a fee, when it comes to more.
   */
  totalAgreedPrice: Credits;
}

/**
 * The state the proof of a transfer of fee shares shows (ids base58). It is
 * the affected state at the proof's block, not evidence that the transfer
 * executed.
 */
export interface ContractFeeShareTransferState {
  contractId: string;
  senderId: string;
  senderHolding: ContractFeeShareHolding | null;
  /** The sender's offer, which a transfer lowers when it leaves the sender with fewer free shares than it offers. */
  senderOffer: ContractFeeShareOffer | null;
  recipientId: string;
  recipientHolding: ContractFeeShareHolding | null;
}

/**
 * The state the proof of the setting of an offer, or of its withdrawal, shows
 * (ids base58): the seller's offer, `null` when it has none.
 */
export interface ContractFeeShareOfferState {
  contractId: string;
  sellerId: string;
  offer: ContractFeeShareOffer | null;
}

/**
 * The state the proof of a purchase of fee shares shows (ids base58): the
 * holdings and the balances of both, and the seller's offer. It is the
 * affected state, not evidence that the purchase executed, and it does not
 * say what was charged.
 */
export interface ContractFeeSharePurchaseState {
  contractId: string;
  buyerId: string;
  buyerHolding: ContractFeeShareHolding | null;
  buyerBalance: Credits;
  sellerId: string;
  sellerHolding: ContractFeeShareHolding | null;
  sellerOffer: ContractFeeShareOffer | null;
  /** `null` when the proof shows no balance of the seller. */
  sellerBalance: Credits | null;
}

/** The approvals a settled deletion needs. */
export interface ContractSettledDeletionRule {
  approvals: number;
  leader: boolean;
  approversPredateDocument: boolean;
}

/** What one identity may do to one document type. */
export interface ContractDocumentTypeModerationOffer {
  documentTypeName: string;
  delete: boolean;
  deleteWithinSeconds: number | null;
  restore: boolean;
  changeableFields: string[];
  settledDeletion: ContractSettledDeletionRule | null;
}

/** What one of the wallet's identities may moderate. */
export interface ContractIdentityModerationOffer {
  identityId: string;
  /** The identity's moderator role, as the Swift SDK names it. */
  role: string;
  /** The user actions it may take, as the Swift SDK names them. */
  userActions: string[];
  documentTypes: ContractDocumentTypeModerationOffer[];
  approveTeamActions: boolean;
}

/** What the wallet's identities may moderate on a contract. */
export interface ContractModerationOffer {
  contractId: string;
  moderatorsTeam: string;
  identities: ContractIdentityModerationOffer[];
}

/** The reason a moderator gives. */
export interface ContractModerationReasonArgs {
  text: string;
  /** A document that explains it, 32 bytes as hex. */
  reasonDocumentId?: Hex;
}

/** Arguments of {@link moderateContractUser}. */
export interface ModerateContractUserArgs {
  moderatorIdentityId: IdentityId;
  contractId: Hex;
  targetIdentityId: IdentityId;
  /** The action as the Swift SDK names it (`ContractUserModerationAction`). */
  action: string;
  /** For a suspension, until when, in milliseconds since the Unix epoch. */
  suspendUntilMs?: UInt64String;
  reason: ContractModerationReasonArgs;
}

/** The result of {@link moderateContractUser}. */
export interface ModeratedContractUser {
  contractId: string;
  identityId: string;
  status: ContractModerationStatus;
}

/** Arguments of {@link deleteContractDocument} and {@link proposeSettledContractDocumentDeletion}. */
export interface ModerateContractDocumentArgs {
  moderatorIdentityId: IdentityId;
  contractId: Hex;
  documentTypeName: string;
  documentId: Hex;
  reason: ContractModerationReasonArgs;
}

/** The result of {@link deleteContractDocument}. */
export interface ContractDocumentDeletion {
  contractId: string;
  documentTypeName: string;
  documentId: string;
  removal: ContractDocumentRemovalEntry | null;
  /** The removed document's bytes, as hex: what {@link restoreContractDocument} takes. */
  documentBytes: Hex | null;
}

/** Arguments of {@link restoreContractDocument}. */
export interface RestoreContractDocumentArgs {
  moderatorIdentityId: IdentityId;
  contractId: Hex;
  documentTypeName: string;
  /** The removed document's bytes, as hex ({@link ContractDocumentDeletion.documentBytes}). */
  documentBytes: Hex;
}

/** The result of {@link restoreContractDocument}. */
export interface ContractDocumentRestore {
  contractId: string;
  documentTypeName: string;
  documentId: string;
  removal: ContractDocumentRemovalEntry;
}

/** Arguments of {@link changeContractDocumentFields}. */
export interface ChangeContractDocumentFieldsArgs extends ModerateContractDocumentArgs {
  /** The fields to change, as a JSON object (text). */
  fieldsJson: string;
}

/** The result of {@link changeContractDocumentFields}. */
export interface ContractDocumentFieldsChange {
  contractId: string;
  documentTypeName: string;
  documentId: string;
  revision: UInt64String | null;
  /** The changed document, as JSON text. */
  documentJson: string;
}

/** Arguments of {@link approveContractTeamAction}. */
export interface ApproveContractTeamActionArgs {
  moderatorIdentityId: IdentityId;
  contractId: Hex;
  /** 32 bytes, as hex. */
  actionId: Hex;
}

/** A team action signed by {@link proposeSettledContractDocumentDeletion} or {@link approveContractTeamAction}. */
export interface ContractTeamActionSignature {
  contractId: string;
  actionId: string;
  status: ContractTeamActionStatus;
}

// ---------------------------------------------------------------------------
// Types: private document entries
// ---------------------------------------------------------------------------

/** Arguments of {@link readPrivateDocumentEntries}. */
export interface ReadPrivateDocumentEntriesArgs {
  contractId: Hex;
  documentTypeName: string;
  /** The most pages to read in this call. */
  maxPages: number;
}

/**
 * One private document entry the wallet sent or can read. `payload` is
 * `properties` (the decrypted properties in `propertiesJson`) or `refused`
 * (why, in `refusedReason`).
 */
export interface PrivateDocumentEntry {
  position: UInt64String;
  blockHeight: UInt64String;
  blockTimeMs: UInt64String;
  direction: 'received' | 'sent';
  walletIdentityId: IdentityId;
  walletKeyId: number;
  recipientIdentityId: IdentityId;
  authMode: 'anonymous' | 'deniableMac' | 'signature';
  claimedSenderIdentityId: IdentityId | null;
  claimedSenderKeyId: number | null;
  commitment: Hex;
  payload: 'properties' | 'refused';
  propertiesJson?: string;
  refusedReason?: string;
}

/**
 * What one {@link readPrivateDocumentEntries} read. The SDKs' read cursor is
 * opaque and cannot cross the bridge, so every read starts from the
 * beginning; the position it reached is given here.
 */
export interface PrivateDocumentEntriesRead {
  entries: PrivateDocumentEntry[];
  cursorPosition: UInt64String;
  provedTotalCount: UInt64String | null;
  restarted: boolean;
  pagesRead: number;
  rejectedCount: number;
  identityCount: number;
  unscannedKeyCount: number;
  complete: boolean;
}

/** An identity key a private document can be sent to. */
export interface PrivateDocumentRecipientKey {
  keyId: number;
  /** The key's purpose: 1 encryption, 2 decryption. */
  purpose: number;
}

/** How the sender of a private document entry is shown to the recipient. */
export type PrivateDocumentSenderAuth = 'anonymous' | 'deniableMac';

/** Arguments of {@link createPrivateDocumentEntry}. */
export interface CreatePrivateDocumentEntryArgs {
  /** The shielded account that pays; left out, the SDK's default (0). */
  account?: number;
  contractId: Hex;
  documentTypeName: string;
  senderIdentityId: IdentityId;
  recipientIdentityId: IdentityId;
  recipientKeyId: number;
  auth: PrivateDocumentSenderAuth;
  /** The entry's properties, as a JSON object (text). */
  propertiesJson: string;
}

/** A private document entry {@link createPrivateDocumentEntry} sent. */
export interface PrivateDocumentEntryCreated {
  commitment: Hex;
  senderKeyId: number;
}

// ---------------------------------------------------------------------------
// Data contracts
// ---------------------------------------------------------------------------

/**
 * Fetches a data contract by its base58 id and returns its JSON text, or
 * `null` on Android when Platform has no such contract (iOS rejects with the
 * SDK's not-found error).
 *
 * iOS: `SDK.dataContractGetOffMain(id:)`, written back as JSON text.
 * Android: `Sdk.contracts.fetchJson(contractId)`.
 */
export function fetchDataContract(managerId: ManagerId, contractId: string): Promise<string | null> {
  return call(() => NativeDashSdkContracts.fetchDataContract(managerId, contractId));
}

/**
 * Fetches a data contract with its platform serialization. The
 * serialization is what {@link loadKnownContracts} and the property
 * constraint calls take. A contract Platform does not hold rejects with the
 * SDK's not-found error on both platforms.
 *
 * iOS: `SDK.dataContractGetWithSerialization(id:)`, never `null`. Android:
 * `Sdk.contracts.fetchWithSerialization(contractId)`, `null` when the answer
 * carries no JSON.
 */
export function fetchDataContractWithSerialization(
  managerId: ManagerId,
  contractId: string,
): Promise<DataContractWithSerialization | null> {
  return call(() => NativeDashSdkContracts.fetchDataContractWithSerialization(managerId, contractId));
}

/**
 * Puts contracts in the SDK's context, so proofs that need them verify
 * without fetching them again. In memory only; nothing is stored. A newer
 * version of a contract the context already holds is kept.
 *
 * Works right after the start, before the SDK knows its network's protocol
 * version, and offline: a contract the SDK's version cannot read is read at
 * the first later version that can. Call it again once that version is known,
 * so the contracts are read as it reads them.
 *
 * Rejects when a contract cannot be read. The message names each such contract
 * with the reason, and every other one is loaded all the same.
 *
 * iOS: `SDK.loadKnownContracts(_:)`. Android:
 * `Sdk.contracts.loadKnownContracts(contracts)`, which skips an entry with
 * an empty id or empty bytes.
 */
export function loadKnownContracts(managerId: ManagerId, contracts: KnownContract[]): Promise<void> {
  return call(() => NativeDashSdkContracts.loadKnownContracts(managerId, contracts));
}

/**
 * Fetches a data contract by its base58 id and saves it on the device with
 * its token rows, for the manager's network. `storedTokens` then returns its
 * tokens.
 *
 * Saving a contract again brings it up to date and adds no second row. The
 * stored contract keeps its name, and its tokens keep their paused status,
 * balances and history. The contract is also put in the SDK's context, as
 * {@link loadKnownContracts} does; for `keptNewer`, the stored version is,
 * unless it was stored without its serialization: then nothing is, until a save
 * fetches that version or a newer one.
 *
 * A failure stores nothing, with one exception on iOS: the contract was saved
 * but could not be read back. The error's message says so, and saving again
 * reads it.
 *
 * Rejects with the SDK's not-found error for a contract Platform does not
 * hold, and as an invalid parameter for an answer older than
 * `options.minimumVersion` or a contract already stored for another network:
 * the store keeps one row per contract id, and a system contract has the same
 * id on every network.
 *
 * iOS: `SDK.saveDataContract(id:name:minimumVersion:in:)`, in the manager's
 * model container. Android:
 * `Sdk.saveDataContract(database, contractId, name, minimumVersion)`.
 */
export function saveDataContract(
  managerId: ManagerId,
  contractId: string,
  options?: SaveDataContractOptions,
): Promise<SavedDataContract> {
  return call(
    () => NativeDashSdkContracts.saveDataContract(managerId, contractId, options ?? null) as Promise<SavedDataContract>,
  );
}

/**
 * The history of a keep-history contract, as the JSON text of an array of
 * {@link DataContractHistoryEntry}: the newest versions stored after
 * `startAtMs`, listed oldest first,
 * `[{"time_ms", "version", "contract": {"id", "owner_id"}}]`. `[]` is a
 * verified empty history, for example of a contract that does not keep
 * history.
 *
 * Options left out are the SDKs' defaults: Platform's default count (10,
 * also the most it accepts) from offset 0 and time 0.
 *
 * iOS: `SDK.dataContractGetHistory(id:limit:offset:startAtMs:)`.
 * Android: `Sdk.contracts.fetchHistory(contractId, limit, offset, startAtMs)`.
 */
export function fetchDataContractHistory(
  managerId: ManagerId,
  contractId: string,
  options?: DataContractHistoryOptions,
): Promise<string> {
  return call(() => NativeDashSdkContracts.fetchDataContractHistory(managerId, contractId, options ?? null));
}

/**
 * Several contracts by base58 id, as the JSON text of an array in the order
 * asked. Both SDKs fetch them in one proved request, leave out the ones
 * Platform proves absent and reject when the request fails.
 *
 * iOS: `SDK.dataContractGetMultiple(ids:)`.
 * Android: `Sdk.contracts.fetchMany(contractIds)`.
 */
export function fetchDataContracts(managerId: ManagerId, contractIds: string[]): Promise<string> {
  return call(() => NativeDashSdkContracts.fetchDataContracts(managerId, contractIds));
}

/**
 * One page of every data contract on Platform, in contract id order, as the
 * JSON text of an array of `{id, dataContract}`. A page shorter than the
 * limit is the last.
 *
 * iOS: `SDK.getDataContractsByRange(limit:startAfter:startAt:idsOnly:)`.
 * Android: `Sdk.contracts.fetchByRange(limit, startAfter, startAt, idsOnly)`,
 * which resolves `null` on a failure.
 */
export function fetchDataContractsByRange(
  managerId: ManagerId,
  options?: DataContractsByRangeOptions,
): Promise<string | null> {
  return call(() => NativeDashSdkContracts.fetchDataContractsByRange(managerId, options ?? null));
}

/**
 * The contract a token belongs to and its position, as the SDK's JSON text,
 * for a base58 token id: `{"contract_id": "<base58>",
 * "token_contract_position": <n>}` (snake case, as the SDK writes it).
 * `null` when Android finds none.
 *
 * iOS: `SDK.getTokenContractInfo(tokenId:)`. Android:
 * `Sdk.tokenQueries.contractInfo(tokenId)`.
 */
export function getTokenContractInfo(managerId: ManagerId, tokenId: string): Promise<string | null> {
  return call(() => NativeDashSdkContracts.getTokenContractInfo(managerId, tokenId));
}

/**
 * The `propertyConstraints` rules of a document type, in the order consensus
 * checks them. Empty for a type with none. Computed from the contract's
 * serialization; no network call.
 *
 * iOS: `SDK.documentPropertyConstraints(serializedContract:documentType:)`.
 * Android: `Sdk.contracts.propertyConstraints(serializedContract, documentType)`.
 */
export function documentPropertyConstraints(
  managerId: ManagerId,
  serializedContract: Hex,
  documentType: string,
): Promise<DocumentPropertyConstraint[]> {
  return call(() => NativeDashSdkContracts.documentPropertyConstraints(managerId, serializedContract, documentType));
}

/**
 * The first `propertyConstraints` rule a document to create would break, or
 * `null` when it meets every rule judged. Rules that read a block height,
 * a total or a referenced document are not judged, so `null` does not
 * promise Platform accepts it. No network call.
 *
 * iOS: `SDK.checkDocumentPropertyConstraints(serializedContract:documentType:propertiesJSON:ownerId:)`.
 * Android: `Sdk.contracts.checkPropertyConstraints(serializedContract, documentType, propertiesJson, ownerId)`.
 */
export function checkDocumentPropertyConstraints(
  managerId: ManagerId,
  args: CheckDocumentPropertyConstraintsArgs,
): Promise<PropertyConstraintViolation | null> {
  return call(() => NativeDashSdkContracts.checkDocumentPropertyConstraints(managerId, args));
}

/**
 * What a document type charges for an action in action fees (protocol version
 * 14), to show before the user agrees to it, or `null` when it charges
 * nothing. `agreement` is what the write then takes as `actionFeeAgreement`,
 * and a batch's document item likewise. Computed from the contract's
 * serialization; no network call.
 *
 * Pass the contract the user was shown, never one fetched behind their back
 * when they sign, and the multiplier the fee shown is priced with: a fee
 * changed since is then refused instead of paid.
 *
 * iOS: `SDK.documentActionFeeQuote(serializedContract:documentType:action:feeMultiplier:)`.
 * Android: `Sdk.contracts.documentActionFeeQuote(serializedContract, documentType, action, feeMultiplier)`.
 */
export function documentActionFeeQuote(
  managerId: ManagerId,
  args: DocumentActionFeeQuoteArgs,
): Promise<DocumentActionFeeQuote | null> {
  return call(() => NativeDashSdkContracts.documentActionFeeQuote(managerId, args));
}

/**
 * Splits a contract's source (a whole contract JSON, or its sections) into
 * the sections {@link previewDataContractUpdate} and
 * {@link updateDataContract} take. Needs no manager.
 *
 * iOS: `DataContractUpdateSource.split(_:)`. Android:
 * `DataContractUpdateSource.split(text)`.
 */
export function splitDataContractUpdateSource(text: string): Promise<DataContractUpdateSource> {
  return call(() => NativeDashSdkContracts.splitDataContractUpdateSource(text));
}

/**
 * Registers a data contract owned by one of the wallet's identities, signed
 * with its key, and returns the new contract's id (hex) once Platform
 * confirms it.
 *
 * iOS: `ManagedPlatformWallet.createDataContract(ownerIdentityId:documentSchemasJSON:tokenSchemasJSON:groupsJSON:keywordsJSON:description:contractConfigJSON:signer:)`
 * with a `KeychainSigner`. Android:
 * `ManagedPlatformWallet.dataContracts.create(ownerIdentityId, documentsSchemaJson, tokensSchemaJson, groupsSchemaJson, keywordsJson, description, configJson, signerHandle = signerHandle)`.
 */
export function createDataContract(
  managerId: ManagerId,
  walletId: WalletId,
  args: CreateDataContractArgs,
): Promise<Hex> {
  return call(() => NativeDashSdkContracts.createDataContract(managerId, walletId, args));
}

/**
 * {@link createDataContract}, returning the new contract's id with the
 * evidence of the write's wait: one `waited` step, `data_contract_create`.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see `WalletWriteEvidenceResult`), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `ManagedPlatformWallet.createDataContractWithWaitResult`. Android:
 * `dataContracts.createWithWaitResult`.
 */
export function createDataContractWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  args: CreateDataContractArgs,
): Promise<WalletWriteResult<Hex>> {
  return call(
    () => NativeDashSdkContracts.createDataContractWithWaitResult(
        managerId,
        walletId,
        args,
      ) as Promise<WalletWriteResult<Hex>>,
  );
}

/**
 * What {@link updateDataContract} would change, read against the contract on
 * Platform. Nothing is signed.
 *
 * iOS: `ManagedPlatformWallet.previewDataContractUpdate(...)`. Android:
 * `ManagedPlatformWallet.dataContracts.previewUpdate(...)`.
 */
export function previewDataContractUpdate(
  managerId: ManagerId,
  walletId: WalletId,
  args: DataContractUpdateArgs,
): Promise<DataContractUpdatePreview> {
  return call(() => NativeDashSdkContracts.previewDataContractUpdate(managerId, walletId, args));
}

/**
 * Updates a data contract its owner (one of the wallet's identities) owns,
 * and returns the contract id (hex) once Platform confirms it. Fetch the
 * contract again afterwards to see the new version.
 *
 * iOS: `ManagedPlatformWallet.updateDataContract(...)` with a
 * `KeychainSigner`. Android: `ManagedPlatformWallet.dataContracts.update(...)`.
 */
export function updateDataContract(
  managerId: ManagerId,
  walletId: WalletId,
  args: UpdateDataContractArgs,
): Promise<Hex> {
  return call(() => NativeDashSdkContracts.updateDataContract(managerId, walletId, args));
}

/**
 * {@link updateDataContract}, returning the contract's id with the evidence
 * of the write's wait: one `waited` step, `data_contract_update`.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see `WalletWriteEvidenceResult`), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `ManagedPlatformWallet.updateDataContractWithWaitResult`. Android:
 * `dataContracts.updateWithWaitResult`.
 */
export function updateDataContractWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  args: UpdateDataContractArgs,
): Promise<WalletWriteResult<Hex>> {
  return call(
    () => NativeDashSdkContracts.updateDataContractWithWaitResult(
        managerId,
        walletId,
        args,
      ) as Promise<WalletWriteResult<Hex>>,
  );
}

// ---------------------------------------------------------------------------
// Documents: reads
// ---------------------------------------------------------------------------

/**
 * Documents of one type, as the JSON text of
 * `{"documents": [...], "total_count": n}`. `null` when Android gets no
 * answer. Every identifier in a document is a base58 string, a property the
 * document type declares as an identifier as much as `$id`, so it can be
 * passed back as an id; other byte arrays are base64 strings (README,
 * "Encoding").
 *
 * iOS: `SDK.documentList(dataContractId:documentType:whereClause:orderByClause:limit:startAfter:)`.
 * Android: `Sdk.contracts.fetch(contractId)`, then
 * `Sdk.documents.search(contract, documentType, whereJson, orderByJson, limit, startAt = 0, startAfter)`.
 */
export function queryDocuments(managerId: ManagerId, args: QueryDocumentsArgs): Promise<string | null> {
  return call(() => NativeDashSdkContracts.queryDocuments(managerId, args));
}

/**
 * One document by base58 ids, as JSON text, or `null` when Android finds
 * none (iOS rejects). The two SDKs give different JSON: iOS a flat object of
 * its fields with `$id`, `$ownerId`, `$type`, ..., without `$revision`,
 * `$createdAt` or `$updatedAt` when the document has none; Android the
 * document as a query returns it.
 *
 * iOS: `SDK.documentGet(dataContractId:documentType:documentId:)`. Android:
 * `Sdk.contracts.fetch(contractId)`, then
 * `Sdk.documents.fetch(contract, documentType, documentId)`.
 */
export function fetchDocument(
  managerId: ManagerId,
  contractId: string,
  documentType: string,
  documentId: string,
): Promise<string | null> {
  return call(() => NativeDashSdkContracts.fetchDocument(managerId, contractId, documentType, documentId));
}

/**
 * A page of a keep-history document's revisions with its lifecycle, as the
 * JSON text of `{"entries": [...], "lifecycle": {...}}`. `null` when Android
 * gets no answer. Each entry's document is in the form
 * {@link queryDocuments} returns.
 *
 * iOS: `SDK.documentGetHistory(dataContractId:documentType:documentId:filter:limit:)`.
 * Android: `Sdk.documents.history(contractId, documentType, documentId, filter, limit)`.
 */
export function fetchDocumentHistory(managerId: ManagerId, args: FetchDocumentHistoryArgs): Promise<string | null> {
  return call(() => NativeDashSdkContracts.fetchDocumentHistory(managerId, args));
}

/**
 * Where a keep-history document stands now. `null` when Android cannot read
 * it (iOS rejects).
 *
 * iOS: `SDK.documentGetLifecycle(dataContractId:documentType:documentId:)`.
 * Android: `Sdk.documents.lifecycle(contractId, documentType, documentId)`.
 */
export function documentLifecycle(
  managerId: ManagerId,
  contractId: string,
  documentType: string,
  documentId: string,
): Promise<DocumentLifecycle | null> {
  return call(
    () => NativeDashSdkContracts.documentLifecycle(
      managerId,
      contractId,
      documentType,
      documentId,
    ) as Promise<DocumentLifecycle | null>,
  );
}

/**
 * Counts documents, as the JSON text of `{"counts": {"<hex group key>": n}}`;
 * an ungrouped count is under the key `""`.
 *
 * iOS: `SDK.documentCount(...)`, its result written back as that JSON.
 * Android: `Sdk.contracts.fetch(contractId)`, then `Sdk.documents.count(...)`.
 */
export function countDocuments(managerId: ManagerId, args: DocumentAggregateArgs): Promise<string> {
  return call(() => NativeDashSdkContracts.countDocuments(managerId, args));
}

/**
 * Sums an integer property, as the JSON text of
 * `{"grouped": bool, "sums": {"<hex group key>": "<decimal>"}}`.
 *
 * iOS: `SDK.documentSum(...)`, its result written back as that JSON.
 * Android: `Sdk.contracts.fetch(contractId)`, then `Sdk.documents.sum(...)`.
 */
export function sumDocuments(managerId: ManagerId, args: DocumentSumArgs): Promise<string> {
  return call(() => NativeDashSdkContracts.sumDocuments(managerId, args));
}

/**
 * Averages an integer property, as the JSON text of `{"grouped": bool,
 * "averages": {"<hex group key>": {"count", "sum", "average"}}}`.
 *
 * iOS: `SDK.documentAverage(...)`, its result written back as that JSON.
 * Android: `Sdk.contracts.fetch(contractId)`, then `Sdk.documents.average(...)`.
 */
export function averageDocuments(managerId: ManagerId, args: DocumentSumArgs): Promise<string> {
  return call(() => NativeDashSdkContracts.averageDocuments(managerId, args));
}

// ---------------------------------------------------------------------------
// Documents: transitions
// ---------------------------------------------------------------------------

/**
 * Creates a document owned by one of the wallet's identities and returns
 * the confirmed document's JSON text (its id is `$id`, base58).
 *
 * iOS: `ManagedPlatformWallet.createDocument(ownerIdentityId:contractId:documentType:propertiesJSON:signer:maxContestFund:)`.
 * Android: `PlatformWalletManager.documentTransactions.create(walletHandle, ownerId, contractId, documentType, propertiesJson, signerHandle, maxContestFund)`.
 */
export function createDocument(managerId: ManagerId, walletId: WalletId, args: CreateDocumentArgs): Promise<string> {
  return call(() => NativeDashSdkContracts.createDocument(managerId, walletId, args));
}

/**
 * {@link createDocument}, returning the confirmed document's JSON with the
 * evidence of the write's wait: one `waited` step, `document_create`.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see `WalletWriteEvidenceResult`), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `ManagedPlatformWallet.createDocumentWithWaitResult`. Android:
 * `documentTransactions.createWithWaitResult`.
 */
export function createDocumentWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  args: CreateDocumentArgs,
): Promise<WalletWriteResult<string>> {
  return call(
    () => NativeDashSdkContracts.createDocumentWithWaitResult(
        managerId,
        walletId,
        args,
      ) as Promise<WalletWriteResult<string>>,
  );
}

/**
 * Replaces a document's properties and returns the confirmed document's
 * JSON text.
 *
 * iOS: `ManagedPlatformWallet.replaceDocument(...)`. Android:
 * `PlatformWalletManager.documentTransactions.replace(...)`.
 */
export function replaceDocument(managerId: ManagerId, walletId: WalletId, args: ReplaceDocumentArgs): Promise<string> {
  return call(() => NativeDashSdkContracts.replaceDocument(managerId, walletId, args));
}

/**
 * {@link replaceDocument}, returning the confirmed document's JSON with the
 * evidence of the write's wait: one `waited` step, `document_replace`.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see `WalletWriteEvidenceResult`), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `ManagedPlatformWallet.replaceDocumentWithWaitResult`. Android:
 * `documentTransactions.replaceWithWaitResult`.
 */
export function replaceDocumentWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  args: ReplaceDocumentArgs,
): Promise<WalletWriteResult<string>> {
  return call(
    () => NativeDashSdkContracts.replaceDocumentWithWaitResult(
        managerId,
        walletId,
        args,
      ) as Promise<WalletWriteResult<string>>,
  );
}

/**
 * Deletes a document and returns its id (hex).
 *
 * iOS: `ManagedPlatformWallet.deleteDocument(ownerIdentityId:contractId:documentType:documentId:signer:)`.
 * Android: `PlatformWalletManager.documentTransactions.delete(...)`.
 */
export function deleteDocument(managerId: ManagerId, walletId: WalletId, args: DeleteDocumentArgs): Promise<Hex> {
  return call(() => NativeDashSdkContracts.deleteDocument(managerId, walletId, args));
}

/**
 * {@link deleteDocument}, returning the document's id with the evidence of
 * the write's wait: one `waited` step, `document_delete`. {@link deleteDocumentByValues}
 * has no such form: the Kotlin SDK has none for it.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see `WalletWriteEvidenceResult`), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `ManagedPlatformWallet.deleteDocumentWithWaitResult(ownerIdentityId:contractId:documentType:documentId:signer:)`.
 * Android: `documentTransactions.deleteWithWaitResult`.
 */
export function deleteDocumentWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  args: DeleteDocumentArgs,
): Promise<WalletWriteResult<Hex>> {
  return call(
    () => NativeDashSdkContracts.deleteDocumentWithWaitResult(
        managerId,
        walletId,
        args,
      ) as Promise<WalletWriteResult<Hex>>,
  );
}

/**
 * Deletes a document of an `indexOnly` type by its values, and returns its
 * id (hex). Any other type is refused. It has no `...WithWaitResult` form:
 * the Kotlin SDK has none for it yet, and the package offers no form that
 * works on one platform only.
 *
 * iOS: `ManagedPlatformWallet.deleteDocument(ownerIdentityId:contractId:documentType:documentId:propertiesJSON:signer:)`.
 * Android: `PlatformWalletManager.documentTransactions.deleteByValues(...)`.
 */
export function deleteDocumentByValues(
  managerId: ManagerId,
  walletId: WalletId,
  args: DeleteDocumentByValuesArgs,
): Promise<Hex> {
  return call(() => NativeDashSdkContracts.deleteDocumentByValues(managerId, walletId, args));
}

/**
 * Erases a deleted keep-history document's retained revisions, when Rust
 * finds the erase applies, and reports the lifecycle before and after.
 * Read {@link documentLifecycle} to follow an erase that needs several
 * submissions.
 *
 * iOS: `ManagedPlatformWallet.eraseDocumentAndObserve(...)`. Android:
 * `PlatformWalletManager.documentTransactions.eraseAndObserve(...)`.
 */
export function eraseDocument(
  managerId: ManagerId,
  walletId: WalletId,
  args: EraseDocumentArgs,
): Promise<DocumentEraseOutcome> {
  return call(() => NativeDashSdkContracts.eraseDocument(managerId, walletId, args)) as Promise<DocumentEraseOutcome>;
}

/**
 * {@link eraseDocument}, returning what the erase did with the evidence of
 * the write's wait: one `waited` step, `document_erase`, when it submitted an erase,
 * and no steps (`{ kind: 'available', steps: [] }`) when it submitted
 * nothing (`DocumentEraseOutcome` says why). No steps is evidence, not
 * missing evidence: the call holds no result of a wait. It never says that
 * nothing was sent; the value decides whether to erase again.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see `WalletWriteEvidenceResult`), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `ManagedPlatformWallet.eraseDocumentAndObserveWithWaitResult`. Android:
 * `documentTransactions.eraseAndObserveWithWaitResult`.
 */
export function eraseDocumentWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  args: EraseDocumentArgs,
): Promise<WalletWriteResult<DocumentEraseOutcome>> {
  return call(
    () => NativeDashSdkContracts.eraseDocumentWithWaitResult(
        managerId,
        walletId,
        args,
      ) as Promise<WalletWriteResult<DocumentEraseOutcome>>,
  );
}

/**
 * Transfers a document to another identity and returns the confirmed
 * document's JSON text.
 *
 * iOS: `ManagedPlatformWallet.transferDocument(...)`. Android:
 * `PlatformWalletManager.documentTransactions.transfer(...)`.
 */
export function transferDocument(
  managerId: ManagerId,
  walletId: WalletId,
  args: TransferDocumentArgs,
): Promise<string> {
  return call(() => NativeDashSdkContracts.transferDocument(managerId, walletId, args));
}

/**
 * {@link transferDocument}, returning the confirmed document's JSON with the
 * evidence of the write's wait: one `waited` step, `document_transfer`.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see `WalletWriteEvidenceResult`), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `ManagedPlatformWallet.transferDocumentWithWaitResult`. Android:
 * `documentTransactions.transferWithWaitResult`.
 */
export function transferDocumentWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  args: TransferDocumentArgs,
): Promise<WalletWriteResult<string>> {
  return call(
    () => NativeDashSdkContracts.transferDocumentWithWaitResult(
        managerId,
        walletId,
        args,
      ) as Promise<WalletWriteResult<string>>,
  );
}

/**
 * Sets a document's sale price and returns the confirmed document's JSON
 * text.
 *
 * iOS: `ManagedPlatformWallet.setDocumentPrice(...)`. Android:
 * `PlatformWalletManager.documentTransactions.setPrice(...)`.
 */
export function setDocumentPrice(
  managerId: ManagerId,
  walletId: WalletId,
  args: SetDocumentPriceArgs,
): Promise<string> {
  return call(() => NativeDashSdkContracts.setDocumentPrice(managerId, walletId, args));
}

/**
 * {@link setDocumentPrice}, returning the confirmed document's JSON with the
 * evidence of the write's wait: one `waited` step, `document_set_price`.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see `WalletWriteEvidenceResult`), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `ManagedPlatformWallet.setDocumentPriceWithWaitResult`. Android:
 * `documentTransactions.setPriceWithWaitResult`.
 */
export function setDocumentPriceWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  args: SetDocumentPriceArgs,
): Promise<WalletWriteResult<string>> {
  return call(
    () => NativeDashSdkContracts.setDocumentPriceWithWaitResult(
        managerId,
        walletId,
        args,
      ) as Promise<WalletWriteResult<string>>,
  );
}

/**
 * Buys a document for its price and returns the confirmed document's JSON
 * text.
 *
 * iOS: `ManagedPlatformWallet.purchaseDocument(...)`. Android:
 * `PlatformWalletManager.documentTransactions.purchase(...)`.
 */
export function purchaseDocument(
  managerId: ManagerId,
  walletId: WalletId,
  args: PurchaseDocumentArgs,
): Promise<string> {
  return call(() => NativeDashSdkContracts.purchaseDocument(managerId, walletId, args));
}

/**
 * {@link purchaseDocument}, returning the confirmed document's JSON with the
 * evidence of the write's wait: one `waited` step, `document_purchase`.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see `WalletWriteEvidenceResult`), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `ManagedPlatformWallet.purchaseDocumentWithWaitResult`. Android:
 * `documentTransactions.purchaseWithWaitResult`.
 */
export function purchaseDocumentWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  args: PurchaseDocumentArgs,
): Promise<WalletWriteResult<string>> {
  return call(
    () => NativeDashSdkContracts.purchaseDocumentWithWaitResult(
        managerId,
        walletId,
        args,
      ) as Promise<WalletWriteResult<string>>,
  );
}

// ---------------------------------------------------------------------------
// Contract moderation: reads
// ---------------------------------------------------------------------------

/**
 * One identity's moderation status on a contract (base58 ids). `lists` left
 * out reads every list the contract keeps; `[]` is sent as an empty
 * selection. `null` when the SDK gets no data.
 *
 * iOS: `SDK.contractModerationStatus(contractId:identityId:lists:)`. Android:
 * `Sdk.contractModeration.status(contractId, identityId, lists)`.
 */
export function contractModerationStatus(
  managerId: ManagerId,
  contractId: string,
  identityId: string,
  lists?: ContractModerationList[],
): Promise<ContractModerationStatus | null> {
  return call(
    () => NativeDashSdkContracts.contractModerationStatus(
      managerId,
      contractId,
      identityId,
      lists ?? null,
    ) as Promise<ContractModerationStatus | null>,
  );
}

/**
 * One page of a contract's banlist, suspensions or warnings, in identity id
 * order.
 *
 * iOS: `SDK.contractModerationEntries(contractId:list:startAfter:limit:)`.
 * Android: `Sdk.contractModeration.entries(contractId, list, startAfter, limit)`.
 */
export function contractModerationEntries(
  managerId: ManagerId,
  contractId: string,
  list: ContractModerationList,
  options?: ContractModerationPageOptions,
): Promise<ContractModerationEntriesPage | null> {
  return call(() => NativeDashSdkContracts.contractModerationEntries(managerId, contractId, list, options ?? null));
}

/**
 * One page of a document type's removal records, in document id order.
 *
 * iOS: `SDK.contractDocumentRemovals(contractId:documentTypeName:startAfter:limit:)`.
 * Android: `Sdk.contractModeration.documentRemovals(contractId, documentTypeName, startAfter, limit)`.
 */
export function contractDocumentRemovals(
  managerId: ManagerId,
  contractId: string,
  documentTypeName: string,
  options?: ContractModerationPageOptions,
): Promise<ContractDocumentRemovalsPage | null> {
  return call(
    () => NativeDashSdkContracts.contractDocumentRemovals(
      managerId,
      contractId,
      documentTypeName,
      options ?? null,
    ) as Promise<ContractDocumentRemovalsPage | null>,
  );
}

/**
 * The removal records of the given documents (base58 ids).
 *
 * iOS: `SDK.contractDocumentRemovals(contractId:documentTypeName:documentIds:)`.
 * Android: `Sdk.contractModeration.documentRemovals(contractId, documentTypeName, documentIds)`.
 */
export function contractDocumentRemovalsByIds(
  managerId: ManagerId,
  contractId: string,
  documentTypeName: string,
  documentIds: string[],
): Promise<ContractDocumentRemovalsPage | null> {
  return call(
    () => NativeDashSdkContracts.contractDocumentRemovalsByIds(
      managerId,
      contractId,
      documentTypeName,
      documentIds,
    ) as Promise<ContractDocumentRemovalsPage | null>,
  );
}

/**
 * One page of a contract's team actions with the given status.
 *
 * iOS: `SDK.contractTeamActions(contractId:status:startAtActionId:startAtActionIdIncluded:limit:)`.
 * Android: `Sdk.contractModeration.teamActions(contractId, status, startAtActionId, startAtActionIdIncluded, limit)`.
 */
export function contractTeamActions(
  managerId: ManagerId,
  contractId: string,
  status: ContractTeamActionStatus,
  options?: ContractTeamActionsOptions,
): Promise<ContractTeamActionsPage | null> {
  return call(
    () => NativeDashSdkContracts.contractTeamActions(
      managerId,
      contractId,
      status,
      options ?? null,
    ) as Promise<ContractTeamActionsPage | null>,
  );
}

/**
 * The identities that signed a team action (base58 ids).
 *
 * iOS: `SDK.contractTeamActionSigners(contractId:status:actionId:)`. Android:
 * `Sdk.contractModeration.teamActionSigners(contractId, status, actionId)`.
 */
export function contractTeamActionSigners(
  managerId: ManagerId,
  contractId: string,
  status: ContractTeamActionStatus,
  actionId: string,
): Promise<ContractTeamActionSigners | null> {
  return call(() => NativeDashSdkContracts.contractTeamActionSigners(managerId, contractId, status, actionId));
}

/**
 * How many moderation actions each identity took on a contract.
 *
 * iOS: `SDK.contractModerationActionCounts(contractId:)`. Android:
 * `Sdk.contractModeration.actionCounts(contractId)`.
 */
export function contractModerationActionCounts(
  managerId: ManagerId,
  contractId: string,
): Promise<ContractModerationActionCounts | null> {
  return call(() => NativeDashSdkContracts.contractModerationActionCounts(managerId, contractId));
}

/**
 * A contract's owner and moderators fee pots.
 *
 * iOS: `SDK.contractFeePots(contractId:)`. Android:
 * `Sdk.contractModeration.feePots(contractId)`.
 */
export function contractFeePots(managerId: ManagerId, contractId: string): Promise<ContractFeePots | null> {
  return call(() => NativeDashSdkContracts.contractFeePots(managerId, contractId));
}

// ---------------------------------------------------------------------------
// Contract moderation: the wallet's actions
// ---------------------------------------------------------------------------

/**
 * Which of the wallet's identities may claim each of a contract's fee pots.
 *
 * iOS: `ManagedPlatformWallet.contractFeeClaimEligibility(contractId:)`.
 * Android: `ManagedPlatformWallet.contractFeeClaimEligibility(contractId)`.
 */
export function contractFeeClaimEligibility(
  managerId: ManagerId,
  walletId: WalletId,
  contractId: Hex,
): Promise<ContractFeeClaimEligibility> {
  return call(() => NativeDashSdkContracts.contractFeeClaimEligibility(managerId, walletId, contractId));
}

/**
 * Claims a contract fee pot for one of the wallet's identities. The owner pot
 * of a contract that declares fee shares (protocol version 16) is shared
 * among the holders of the shares: a claim of it pays the claimant's own
 * holding, and the result carries `sharedOwnerPot`. No result names an amount
 * paid.
 *
 * iOS: `ManagedPlatformWallet.claimContractFees(claimantIdentityId:contractId:pot:signer:)`.
 * Android: `ManagedPlatformWallet.claimContractFees(claimantIdentityId, contractId, pot, signerHandle)`.
 */
export function claimContractFees(
  managerId: ManagerId,
  walletId: WalletId,
  args: ClaimContractFeesArgs,
): Promise<ClaimedContractFees> {
  return call(
    () => NativeDashSdkContracts.claimContractFees(
      managerId,
      walletId,
      args,
    ) as Promise<ClaimedContractFees>,
  );
}

/**
 * {@link claimContractFees}, returning what the claim took, as the plain form
 * returns it, with the evidence of the write's wait: one `waited` step,
 * `contract_fee_claim`.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see `WalletWriteEvidenceResult`), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `ManagedPlatformWallet.claimContractFeesWithWaitResult`. Android:
 * `ManagedPlatformWallet.claimContractFeesWithWaitResult`.
 */
export function claimContractFeesWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  args: ClaimContractFeesArgs,
): Promise<WalletWriteResult<ClaimedContractFees>> {
  return call(
    () => NativeDashSdkContracts.claimContractFeesWithWaitResult(
        managerId,
        walletId,
        args,
      ) as Promise<WalletWriteResult<ClaimedContractFees>>,
  );
}

// ---------------------------------------------------------------------------
// Contract fee shares (protocol version 16)
// ---------------------------------------------------------------------------

/**
 * What one identity holds of a contract's fee shares, with the credits in the
 * contract's owner fee pot and what the holders were paid out of it. Ids are
 * base58. The identity need not exist: one that does not holds none.
 *
 * iOS: `SDK.contractFeeShareHolding(contractId:identityId:)`. Android:
 * `Sdk.contractFeeShares.holding(contractId, identityId)`.
 */
export function contractFeeShareHolding(
  managerId: ManagerId,
  contractId: string,
  identityId: string,
): Promise<ContractFeeShareHoldingState | null> {
  return call(() => NativeDashSdkContracts.contractFeeShareHolding(managerId, contractId, identityId));
}

/**
 * One page of the holders of a contract's fee shares, in identity id order.
 * A contract that declares no fee shares has an empty page.
 *
 * iOS: `SDK.contractFeeShareHolders(contractId:startAfter:limit:)`. Android:
 * `Sdk.contractFeeShares.holders(contractId, startAfter, limit)`.
 */
export function contractFeeShareHolders(
  managerId: ManagerId,
  contractId: string,
  options?: ContractFeeSharePageOptions,
): Promise<ContractFeeShareHoldersPage | null> {
  return call(() => NativeDashSdkContracts.contractFeeShareHolders(managerId, contractId, options ?? null));
}

/**
 * One page of the open offers of a contract's fee shares for sale, in seller
 * id order. The page is not sorted by price.
 *
 * iOS: `SDK.contractFeeShareOffers(contractId:startAfter:limit:)`. Android:
 * `Sdk.contractFeeShares.offers(contractId, startAfter, limit)`.
 */
export function contractFeeShareOffers(
  managerId: ManagerId,
  contractId: string,
  options?: ContractFeeSharePageOptions,
): Promise<ContractFeeShareOffersPage | null> {
  return call(() => NativeDashSdkContracts.contractFeeShareOffers(managerId, contractId, options ?? null));
}

/**
 * The offer one identity has open of a contract's fee shares, `null` when it
 * has none. Ids are base58. The offer is what the network held when it
 * answered: whoever buys from it names the price it agrees to itself.
 *
 * iOS: `SDK.contractFeeShareOffer(contractId:sellerId:)`. Android:
 * `Sdk.contractFeeShares.offer(contractId, sellerId)`.
 */
export function contractFeeShareOffer(
  managerId: ManagerId,
  contractId: string,
  sellerId: string,
): Promise<ContractFeeShareOpenOffer | null> {
  return call(() => NativeDashSdkContracts.contractFeeShareOffer(managerId, contractId, sellerId));
}

/**
 * Hands fee shares of a contract from one of the wallet's identities to
 * another identity. The sender keeps what the shares earned until now. The
 * numbers are passed on as they are: the SDK refuses no shares and a transfer
 * to the sender before anything is signed, and Platform, with a fee, more
 * shares than the sender holds or has free, a recipient that is no identity,
 * and a contract that declares no fee shares or is locked.
 *
 * Resolves with the state the proof shows, which is not evidence that the
 * transfer executed. A rejection whose `delivery` is `maybeSent` may have
 * gone through: do not send it again by itself. The holding read again shows
 * the state it is in, not whether this transfer executed.
 *
 * iOS: `ManagedPlatformWallet.transferFeeShares(senderIdentityId:contractId:recipientIdentityId:shares:signer:)`.
 * Android: `ManagedPlatformWallet.transferFeeShares(senderIdentityId, contractId, recipientIdentityId, shares, signerHandle)`.
 */
export function transferFeeShares(
  managerId: ManagerId,
  walletId: WalletId,
  args: TransferFeeSharesArgs,
): Promise<ContractFeeShareTransferState> {
  return call(() => NativeDashSdkContracts.transferFeeShares(managerId, walletId, args));
}

/**
 * {@link transferFeeShares}, returning the state the proof shows with the
 * evidence of the transfer's wait: one `waited` step, `fee_share_transfer`.
 * The step's receipt, not the state, shows that the transfer executed.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see `WalletWriteEvidenceResult`), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `ManagedPlatformWallet.transferFeeSharesWithWaitResult`. Android:
 * `ManagedPlatformWallet.transferFeeSharesWithWaitResult`.
 */
export function transferFeeSharesWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  args: TransferFeeSharesArgs,
): Promise<WalletWriteResult<ContractFeeShareTransferState>> {
  return call(
    () => NativeDashSdkContracts.transferFeeSharesWithWaitResult(
        managerId,
        walletId,
        args,
      ) as Promise<WalletWriteResult<ContractFeeShareTransferState>>,
  );
}

/**
 * Offers some of an identity's fee shares of a contract for sale at a price
 * for each, in place of the offer it has: a seller has one offer for a
 * contract. The offered shares stay in its holding and keep earning.
 *
 * iOS: `ManagedPlatformWallet.offerFeeShares(sellerIdentityId:contractId:shares:pricePerShare:signer:)`.
 * Android: `ManagedPlatformWallet.offerFeeShares(sellerIdentityId, contractId, shares, pricePerShare, signerHandle)`.
 */
export function offerFeeShares(
  managerId: ManagerId,
  walletId: WalletId,
  args: OfferFeeSharesArgs,
): Promise<ContractFeeShareOfferState> {
  return call(() => NativeDashSdkContracts.offerFeeShares(managerId, walletId, args));
}

/**
 * {@link offerFeeShares}, returning the state the proof shows with the
 * evidence of the offer's wait: one `waited` step, `fee_share_offer`.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see `WalletWriteEvidenceResult`), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `ManagedPlatformWallet.offerFeeSharesWithWaitResult`. Android:
 * `ManagedPlatformWallet.offerFeeSharesWithWaitResult`.
 */
export function offerFeeSharesWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  args: OfferFeeSharesArgs,
): Promise<WalletWriteResult<ContractFeeShareOfferState>> {
  return call(
    () => NativeDashSdkContracts.offerFeeSharesWithWaitResult(
        managerId,
        walletId,
        args,
      ) as Promise<WalletWriteResult<ContractFeeShareOfferState>>,
  );
}

/**
 * Withdraws the offer an identity has of a contract's fee shares. Platform
 * refuses it, with a fee, when the identity has none. Resolves with the
 * seller's offer as the proof shows it, `null` once it is gone.
 *
 * iOS: `ManagedPlatformWallet.withdrawFeeShareOffer(sellerIdentityId:contractId:signer:)`.
 * Android: `ManagedPlatformWallet.withdrawFeeShareOffer(sellerIdentityId, contractId, signerHandle)`.
 */
export function withdrawFeeShareOffer(
  managerId: ManagerId,
  walletId: WalletId,
  args: WithdrawFeeShareOfferArgs,
): Promise<ContractFeeShareOfferState> {
  return call(() => NativeDashSdkContracts.withdrawFeeShareOffer(managerId, walletId, args));
}

/**
 * {@link withdrawFeeShareOffer}, returning the state the proof shows with the
 * evidence of the withdrawal's wait: one `waited` step,
 * `fee_share_offer_withdrawal`.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see `WalletWriteEvidenceResult`), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `ManagedPlatformWallet.withdrawFeeShareOfferWithWaitResult`. Android:
 * `ManagedPlatformWallet.withdrawFeeShareOfferWithWaitResult`.
 */
export function withdrawFeeShareOfferWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  args: WithdrawFeeShareOfferArgs,
): Promise<WalletWriteResult<ContractFeeShareOfferState>> {
  return call(
    () => NativeDashSdkContracts.withdrawFeeShareOfferWithWaitResult(
        managerId,
        walletId,
        args,
      ) as Promise<WalletWriteResult<ContractFeeShareOfferState>>,
  );
}

/**
 * Buys fee shares of a contract from another identity's offer, for no more
 * than `totalAgreedPrice` credits in all. The total is the caller's own
 * limit: read the offer with {@link contractFeeShareOffer}, decide, and pass
 * it. Nothing fills it in.
 *
 * Resolves with the state the proof shows, which is not evidence that the
 * purchase executed and does not say what was charged. A rejection whose
 * `delivery` is `maybeSent` may have gone through, and the buyer may have
 * paid: do not buy again by itself. The buyer's holding and balance read
 * again show the state they are in, not whether this purchase executed.
 *
 * iOS: `ManagedPlatformWallet.purchaseFeeShares(buyerIdentityId:contractId:sellerIdentityId:shares:totalAgreedPrice:signer:)`.
 * Android: `ManagedPlatformWallet.purchaseFeeShares(buyerIdentityId, contractId, sellerIdentityId, shares, totalAgreedPrice, signerHandle)`.
 */
export function purchaseFeeShares(
  managerId: ManagerId,
  walletId: WalletId,
  args: PurchaseFeeSharesArgs,
): Promise<ContractFeeSharePurchaseState> {
  return call(() => NativeDashSdkContracts.purchaseFeeShares(managerId, walletId, args));
}

/**
 * {@link purchaseFeeShares}, returning the state the proof shows with the
 * evidence of the purchase's wait: one `waited` step, `fee_share_purchase`.
 * The step's receipt, not the state, shows that the purchase executed.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see `WalletWriteEvidenceResult`), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `ManagedPlatformWallet.purchaseFeeSharesWithWaitResult`. Android:
 * `ManagedPlatformWallet.purchaseFeeSharesWithWaitResult`.
 */
export function purchaseFeeSharesWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  args: PurchaseFeeSharesArgs,
): Promise<WalletWriteResult<ContractFeeSharePurchaseState>> {
  return call(
    () => NativeDashSdkContracts.purchaseFeeSharesWithWaitResult(
        managerId,
        walletId,
        args,
      ) as Promise<WalletWriteResult<ContractFeeSharePurchaseState>>,
  );
}

/**
 * What the wallet's identities may moderate on a contract.
 *
 * iOS: `ManagedPlatformWallet.contractModerationOffer(contractId:)`.
 * Android: `ManagedPlatformWallet.contractModerationOffer(contractId)`.
 */
export function contractModerationOffer(
  managerId: ManagerId,
  walletId: WalletId,
  contractId: Hex,
): Promise<ContractModerationOffer> {
  return call(() => NativeDashSdkContracts.contractModerationOffer(managerId, walletId, contractId));
}

/**
 * Bans, suspends or warns a user of a contract, as one of the wallet's
 * moderator identities.
 *
 * iOS: `ManagedPlatformWallet.moderateContractUser(...)`.
 * Android: `ManagedPlatformWallet.moderateContractUser(...)`.
 */
export function moderateContractUser(
  managerId: ManagerId,
  walletId: WalletId,
  args: ModerateContractUserArgs,
): Promise<ModeratedContractUser> {
  return call(
    () => NativeDashSdkContracts.moderateContractUser(
      managerId,
      walletId,
      args,
    ) as Promise<ModeratedContractUser>,
  );
}

/**
 * {@link moderateContractUser}, returning the target's status with the
 * evidence of the write's wait: one `waited` step, `contract_user_moderation`,
 * as for every moderation write.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see `WalletWriteEvidenceResult`), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `ManagedPlatformWallet.moderateContractUserWithWaitResult`. Android:
 * `ManagedPlatformWallet.moderateContractUserWithWaitResult`.
 */
export function moderateContractUserWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  args: ModerateContractUserArgs,
): Promise<WalletWriteResult<ModeratedContractUser>> {
  return call(
    () => NativeDashSdkContracts.moderateContractUserWithWaitResult(
        managerId,
        walletId,
        args,
      ) as Promise<WalletWriteResult<ModeratedContractUser>>,
  );
}

/**
 * Deletes a document as a moderator. The result carries the removed
 * document's bytes, which {@link restoreContractDocument} takes.
 *
 * iOS: `ManagedPlatformWallet.deleteContractDocument(...)`.
 * Android: `ManagedPlatformWallet.deleteContractDocument(...)`.
 */
export function deleteContractDocument(
  managerId: ManagerId,
  walletId: WalletId,
  args: ModerateContractDocumentArgs,
): Promise<ContractDocumentDeletion> {
  return call(
    () => NativeDashSdkContracts.deleteContractDocument(
      managerId,
      walletId,
      args,
    ) as Promise<ContractDocumentDeletion>,
  );
}

/**
 * {@link deleteContractDocument}, returning the removal record with the
 * evidence of the write's wait: one `waited` step, `contract_user_moderation`.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see `WalletWriteEvidenceResult`), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `ManagedPlatformWallet.deleteContractDocumentWithWaitResult`. Android:
 * `ManagedPlatformWallet.deleteContractDocumentWithWaitResult`.
 */
export function deleteContractDocumentWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  args: ModerateContractDocumentArgs,
): Promise<WalletWriteResult<ContractDocumentDeletion>> {
  return call(
    () => NativeDashSdkContracts.deleteContractDocumentWithWaitResult(
        managerId,
        walletId,
        args,
      ) as Promise<WalletWriteResult<ContractDocumentDeletion>>,
  );
}

/**
 * Restores a document a moderator removed.
 *
 * iOS: `ManagedPlatformWallet.restoreContractDocument(...)`.
 * Android: `ManagedPlatformWallet.restoreContractDocument(...)`.
 */
export function restoreContractDocument(
  managerId: ManagerId,
  walletId: WalletId,
  args: RestoreContractDocumentArgs,
): Promise<ContractDocumentRestore> {
  return call(
    () => NativeDashSdkContracts.restoreContractDocument(
      managerId,
      walletId,
      args,
    ) as Promise<ContractDocumentRestore>,
  );
}

/**
 * {@link restoreContractDocument}, returning the restore with the evidence of
 * the write's wait: one `waited` step, `contract_user_moderation`.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see `WalletWriteEvidenceResult`), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `ManagedPlatformWallet.restoreContractDocumentWithWaitResult`. Android:
 * `ManagedPlatformWallet.restoreContractDocumentWithWaitResult`.
 */
export function restoreContractDocumentWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  args: RestoreContractDocumentArgs,
): Promise<WalletWriteResult<ContractDocumentRestore>> {
  return call(
    () => NativeDashSdkContracts.restoreContractDocumentWithWaitResult(
        managerId,
        walletId,
        args,
      ) as Promise<WalletWriteResult<ContractDocumentRestore>>,
  );
}

/**
 * Changes a document's fields as a moderator.
 *
 * iOS: `ManagedPlatformWallet.changeContractDocumentFields(...)`.
 * Android: `ManagedPlatformWallet.changeContractDocumentFields(...)`.
 */
export function changeContractDocumentFields(
  managerId: ManagerId,
  walletId: WalletId,
  args: ChangeContractDocumentFieldsArgs,
): Promise<ContractDocumentFieldsChange> {
  return call(() => NativeDashSdkContracts.changeContractDocumentFields(managerId, walletId, args));
}

/**
 * {@link changeContractDocumentFields}, returning the document as it now
 * stands with the evidence of the write's wait: one `waited` step,
 * `contract_user_moderation`.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see `WalletWriteEvidenceResult`), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `ManagedPlatformWallet.changeContractDocumentFieldsWithWaitResult`.
 * Android: `ManagedPlatformWallet.changeContractDocumentFieldsWithWaitResult`.
 */
export function changeContractDocumentFieldsWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  args: ChangeContractDocumentFieldsArgs,
): Promise<WalletWriteResult<ContractDocumentFieldsChange>> {
  return call(
    () => NativeDashSdkContracts.changeContractDocumentFieldsWithWaitResult(
        managerId,
        walletId,
        args,
      ) as Promise<WalletWriteResult<ContractDocumentFieldsChange>>,
  );
}

/**
 * Proposes the settled deletion of a document, a team action other
 * moderators approve.
 *
 * iOS: `ManagedPlatformWallet.proposeSettledContractDocumentDeletion(...)`.
 * Android: `ManagedPlatformWallet.proposeSettledContractDocumentDeletion(...)`.
 */
export function proposeSettledContractDocumentDeletion(
  managerId: ManagerId,
  walletId: WalletId,
  args: ModerateContractDocumentArgs,
): Promise<ContractTeamActionSignature> {
  return call(
    () => NativeDashSdkContracts.proposeSettledContractDocumentDeletion(
      managerId,
      walletId,
      args,
    ) as Promise<ContractTeamActionSignature>,
  );
}

/**
 * {@link proposeSettledContractDocumentDeletion}, returning the team action
 * with the evidence of the write's wait: one `waited` step,
 * `contract_user_moderation`.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see `WalletWriteEvidenceResult`), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `ManagedPlatformWallet.proposeSettledContractDocumentDeletionWithWaitResult`.
 * Android: `ManagedPlatformWallet.proposeSettledContractDocumentDeletionWithWaitResult`.
 */
export function proposeSettledContractDocumentDeletionWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  args: ModerateContractDocumentArgs,
): Promise<WalletWriteResult<ContractTeamActionSignature>> {
  return call(
    () => NativeDashSdkContracts.proposeSettledContractDocumentDeletionWithWaitResult(
        managerId,
        walletId,
        args,
      ) as Promise<WalletWriteResult<ContractTeamActionSignature>>,
  );
}

/**
 * Approves a team action as one of the wallet's moderator identities.
 *
 * iOS: `ManagedPlatformWallet.approveContractTeamAction(...)`.
 * Android: `ManagedPlatformWallet.approveContractTeamAction(...)`.
 */
export function approveContractTeamAction(
  managerId: ManagerId,
  walletId: WalletId,
  args: ApproveContractTeamActionArgs,
): Promise<ContractTeamActionSignature> {
  return call(
    () => NativeDashSdkContracts.approveContractTeamAction(
      managerId,
      walletId,
      args,
    ) as Promise<ContractTeamActionSignature>,
  );
}

/**
 * {@link approveContractTeamAction}, returning the action's status with the
 * evidence of the write's wait: one `waited` step, `contract_user_moderation`.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see `WalletWriteEvidenceResult`), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `ManagedPlatformWallet.approveContractTeamActionWithWaitResult`. Android:
 * `ManagedPlatformWallet.approveContractTeamActionWithWaitResult`.
 */
export function approveContractTeamActionWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  args: ApproveContractTeamActionArgs,
): Promise<WalletWriteResult<ContractTeamActionSignature>> {
  return call(
    () => NativeDashSdkContracts.approveContractTeamActionWithWaitResult(
        managerId,
        walletId,
        args,
      ) as Promise<WalletWriteResult<ContractTeamActionSignature>>,
  );
}

// ---------------------------------------------------------------------------
// Private document entries
// ---------------------------------------------------------------------------

/**
 * Reads the private document entries of one document type that the
 * wallet's identities sent or can decrypt, from the beginning, up to
 * `maxPages` pages.
 *
 * iOS: `ManagedPlatformWallet.readPrivateDocumentEntries(contractId:documentTypeName:maxPages:)`.
 * Android: `ManagedPlatformWallet.privateDocuments.readPrivateDocumentEntries(contractId, documentTypeName, mnemonicResolverHandle, maxPages = maxPages)`.
 */
export function readPrivateDocumentEntries(
  managerId: ManagerId,
  walletId: WalletId,
  args: ReadPrivateDocumentEntriesArgs,
): Promise<PrivateDocumentEntriesRead> {
  return call(
    () => NativeDashSdkContracts.readPrivateDocumentEntries(
      managerId,
      walletId,
      args,
    ) as Promise<PrivateDocumentEntriesRead>,
  );
}

/**
 * The keys of an identity a private document entry can be sent to.
 *
 * iOS: `PlatformWalletManager.privateDocumentRecipientKeys(identityId:)`.
 * Android: `PlatformWalletManager.privateDocumentRecipientKeys(identityId)`.
 */
export function privateDocumentRecipientKeys(
  managerId: ManagerId,
  identityId: IdentityId,
): Promise<PrivateDocumentRecipientKey[]> {
  return call(() => NativeDashSdkContracts.privateDocumentRecipientKeys(managerId, identityId));
}

/**
 * The fee, in credits, of creating private document entries, paid from the
 * shielded pool. `entryCount` left out is the SDK's default (1).
 *
 * iOS: `PlatformWalletManager.privateDocumentCreateFee(contractId:documentTypeName:entryCount:)`.
 * Android: `PlatformWalletManager.privateDocumentCreateFee(contractId, documentTypeName, entryCount)`.
 */
export function privateDocumentCreateFee(
  managerId: ManagerId,
  contractId: Hex,
  documentTypeName: string,
  entryCount?: number,
): Promise<Credits> {
  return call(
    () => NativeDashSdkContracts.privateDocumentCreateFee(
      managerId,
      contractId,
      documentTypeName,
      entryCount ?? null,
    ),
  );
}

/**
 * Creates a private document entry, paid from the wallet's shielded pool.
 *
 * iOS: `PlatformWalletManager.createPrivateDocumentEntry(walletId:resolver:account:contractId:documentTypeName:senderIdentityId:recipientIdentityId:recipientKeyId:auth:propertiesJSON:)`.
 * Android: `PlatformWalletManager.createPrivateDocumentEntry(walletId, account, contractId, documentTypeName, senderIdentityId, recipientIdentityId, recipientKeyId, auth, propertiesJson)`.
 */
export function createPrivateDocumentEntry(
  managerId: ManagerId,
  walletId: WalletId,
  args: CreatePrivateDocumentEntryArgs,
): Promise<PrivateDocumentEntryCreated> {
  return call(() => NativeDashSdkContracts.createPrivateDocumentEntry(managerId, walletId, args));
}

/**
 * {@link createPrivateDocumentEntry}, returning the entry it returns (its
 * commitment and the sender's key id, unchanged) with the evidence of the
 * create's wait: one step, `private_document_create`, `waited`. A create
 * that resolves always paid and waited, so its steps are never empty.
 *
 * Where this call paid, which its evidence shows as a step under the write's
 * own name holding a wait, the payment was submitted and its wait came back:
 * the wait proves the notes the payment spent, and `executionProved` says
 * whether a verified receipt showed its transition executed. After that wait
 * the wallet marks the notes spent; they stay reserved until a later shielded
 * sync settles them only where the confirmed activity row did not reach the
 * host or the local spent-state update failed.
 *
 * A rejection with `delivery: 'maybeSent'` (`shieldedSpendUnconfirmed`,
 * wallet code 18) means the payment may be on chain: do not start another
 * write for it, as not seeing it after a shielded sync does not prove that
 * it failed. The wallet saved the transition before broadcasting it and may
 * broadcast the same saved bytes again during a later shielded sync while the
 * spend is still eligible, so the write can still land later; that is not a
 * second payment. Where no panic caused it, the wallet keeps the payment's
 * notes reserved until a shielded sync settles it. On Android a panic in the
 * native call rejects with `shieldedSpendUnconfirmed` and `maybeSent` too; the
 * iOS library aborts on a panic.
 *
 * It pays, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see `WalletWriteEvidenceResult`), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `PlatformWalletManager.createPrivateDocumentEntryWithWaitResult(walletId:resolver:account:contractId:documentTypeName:senderIdentityId:recipientIdentityId:recipientKeyId:auth:propertiesJSON:)`.
 * Android: `PlatformWalletManager.createPrivateDocumentEntryWithWaitResult(walletId, account, contractId, documentTypeName, senderIdentityId, recipientIdentityId, recipientKeyId, auth, propertiesJson)`.
 */
export function createPrivateDocumentEntryWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  args: CreatePrivateDocumentEntryArgs,
): Promise<WalletWriteResult<PrivateDocumentEntryCreated>> {
  return call(
    () => NativeDashSdkContracts.createPrivateDocumentEntryWithWaitResult(
        managerId,
        walletId,
        args,
      ) as Promise<WalletWriteResult<PrivateDocumentEntryCreated>>,
  );
}

// ---------------------------------------------------------------------------
// GroveDB
// ---------------------------------------------------------------------------

/**
 * The raw GroveDB elements under `keys` in `path`, as the JSON text of
 * `[{"key", "element", "type"}]`. Each path segment and key is hex bytes or
 * plain text. `null` when Android gets no answer.
 *
 * iOS: `SDK.systemPathElements(path:keys:)`, its rows written back as that
 * JSON. Android: `Sdk.system.groveDbPathElements(pathJson, keysJson)`.
 */
export function groveDbPathElements(managerId: ManagerId, path: string[], keys: string[]): Promise<string | null> {
  return call(() => NativeDashSdkContracts.groveDbPathElements(managerId, path, keys));
}
