/**
 * Tokens: identity token sync, the token rows the SDKs store, token actions
 * (transfer, mint, burn, freeze, unfreeze, destroy frozen funds, pause,
 * resume, claim, prices, purchase, configuration changes), group actions and
 * co-signing, token history, and the token and group queries.
 *
 * This area's calls go here, over the native module `DashSdkTokens`
 * (`NativeDashSdkTokens.ts`), with its public types; `index.ts` re-exports
 * this file. Every function forwards its arguments unchanged and returns
 * what native returns, as the rest of the package does. Encodings follow
 * `types.ts`, with two notes for this area:
 *
 * - **Ids** (identities, contracts, tokens, groups, group actions, history
 *   documents) are 32-byte hex in every argument and every typed result.
 *   Native converts them to and from the base58 text some SDK calls take
 *   and return.
 * - **Queries** (the `get...` calls) resolve with the SDK's answer as JSON
 *   text, unchanged: inside it, ids are base58 and amounts are JSON numbers
 *   or strings exactly as the SDK wrote them. It is text so that no 64-bit
 *   amount is rounded on its way to JavaScript: parse it with a parser that
 *   keeps large integers when the amounts matter. On iOS the Swift SDK has
 *   already parsed the answer into a dictionary, which native writes back
 *   as JSON with sorted keys; on Android it is the Kotlin SDK's string. The
 *   two can differ where the SDKs differ (each call says how). `null` is the
 *   SDK's "nothing": Android resolves it where the Kotlin SDK returns `null`;
 *   the Swift SDK throws instead, and the call rejects.
 *
 * Token actions sign with the manager's signer, as the existing calls do
 * (iOS `KeychainSigner(modelContainer:network:)`, Android
 * `PlatformWalletManager.signerHandle`), on the loaded wallet `walletId`
 * that holds the acting identity. Rust selects the signing key. Both SDKs
 * take a `signingKeyId`, which native passes on and Rust ignores today; the
 * reference apps pass 0.
 *
 * A call only one SDK has rejects on the other platform with a `bridge`
 * error saying so; its doc comment names the platform.
 *
 * **Batch transactions** (`executeBatch`) sign a list of document and token
 * items once and execute it all or nothing. A failed batch rejects with the
 * signed batch in `DashSdkError.batchIntent` and whether it may still
 * execute in `batchMayStillExecute`. A batch that may still execute must
 * never be signed again, its items neither together nor one by one.
 *
 * The SDK accepts 2 to 10 items on PV16 and can sign and send the batch.
 * PV1–15 allow only one item, below the batch API's two-item minimum.
 * Rust checks the limit for the SDK's current protocol version. See
 * `executeBatch` for refusals, including ones that charge fees.
 *
 * The three batch calls need the wallet's durable pending-batch store,
 * which every wallet of a manager has once `configureShielded` has run on
 * that manager (once per manager, in every process, before `loadWallets`).
 * No `bindShielded` and no seed is needed. See `executeBatch`.
 */
import NativeDashSdkTokens from './NativeDashSdkTokens';
import type { DocumentActionFeeAgreement } from './contracts';
import { call } from './internal/call';
import { withNullFieldsIn, withNullFieldsInEach } from './internal/null-fields';
import type {
  BatchIntent,
  BatchOtherValue,
  BatchReceipt,
  Hex,
  IdentityId,
  ManagerId,
  UInt64String,
  WalletId,
} from './types';

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

/** One row of the identity token sync's cache (`IdentityTokenSyncRow`). */
export interface IdentityTokenSyncRow {
  identityId: IdentityId;
  /** The token's 32-byte id, hex. */
  tokenId: Hex;
  /** The token's contract, hex. Zero bytes until a pass has read it. */
  contractId: Hex;
  /** Raw token units. */
  balance: UInt64String;
  identityContractNonce: UInt64String;
}

/** One identity's token sync state (`IdentityTokenSyncSnapshot`). */
export interface IdentityTokenSyncSnapshot {
  rows: IdentityTokenSyncRow[];
  /** Unix seconds of the identity's last pass; `"0"` before the first. */
  lastSyncUnixSeconds: UInt64String;
}

/**
 * A token row the SDK stores (iOS `PersistentToken`, Android `TokenEntity`),
 * read as it is. `saveDataContract` writes these rows when it saves a contract
 * with tokens; capability flags are true when the token has the rule.
 */
export interface StoredToken {
  /**
   * The row's key in the SDK's store: the contract id followed by the
   * position, big-endian. Its length differs by platform (40 bytes on iOS,
   * 36 on Android); pass it back unchanged where a call asks for it.
   */
  rowId: Hex;
  contractId: Hex;
  position: number;
  name: string;
  description: string | null;
  /** Raw token units, as stored. */
  baseSupply: string;
  maxSupply: string | null;
  decimals: number;
  isPaused: boolean;
  /** `NotTradeable` or `Tradeable`, as stored. */
  tradeMode: string;
  mainControlGroupPosition: number | null;
  newTokensDestinationIdentity: IdentityId | null;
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
  /** Milliseconds since the Unix epoch. */
  createdAtMs: UInt64String;
  lastUpdatedAtMs: UInt64String;
}

/**
 * A token balance row the SDK stores (iOS `PersistentTokenBalance`, Android
 * `TokenBalanceEntity`). The identity token sync writes these rows.
 */
export interface StoredTokenBalance {
  /** The token's id as stored, which is the SDK's base58 text. */
  tokenId: string;
  identityId: IdentityId;
  /** Raw token units. */
  balance: UInt64String;
  frozen: boolean;
  tokenName: string | null;
  tokenSymbol: string | null;
  tokenDecimals: number | null;
  /** The {@link StoredToken.rowId} of the row's token, when linked. */
  tokenRowId: Hex | null;
  /** Milliseconds since the Unix epoch. */
  lastUpdatedMs: UInt64String;
  lastSyncedAtMs: UInt64String | null;
}

/** A token history row the SDK stores (iOS `PersistentTokenHistoryEvent`, Android `TokenHistoryEventEntity`). */
export interface StoredTokenHistoryEvent {
  /** The row's id as stored: a UUID on iOS, the stored text on Android. */
  id: string;
  eventType: string;
  transactionId: Hex | null;
  blockHeight: string | null;
  coreBlockHeight: string | null;
  fromIdentity: IdentityId | null;
  toIdentity: IdentityId | null;
  performedByIdentity: IdentityId;
  amount: string | null;
  balanceBefore: string | null;
  balanceAfter: string | null;
  eventDescription: string | null;
  /** Milliseconds since the Unix epoch. */
  eventTimestampMs: UInt64String;
  createdAtMs: UInt64String;
}

/**
 * How a token action that groups can govern is authorized (Swift
 * `GroupActionMode`, Kotlin `GroupAction`).
 *
 * - `none`: one signer, no group action.
 * - `propose`: propose a new action of the group at `position`.
 * - `signExisting`: sign the existing proposal `actionId` of the group at
 *   `position`; `actionIsProposer` is whether the signer proposed it.
 */
export type TokenGroupActionMode =
  | { kind: 'none' }
  | { kind: 'propose'; position: number }
  | { kind: 'signExisting'; position: number; actionId: Hex; actionIsProposer: boolean };

/** The token an action acts on and the identity that acts. */
export interface TokenActionTarget {
  /** The acting identity, held by the wallet the call names. */
  identityId: IdentityId;
  /** The token's data contract. */
  contractId: Hex;
  /** The token's position in the contract. */
  tokenPosition: number;
}

/** Arguments of {@link tokenTransfer}. */
export interface TokenTransferArgs extends TokenActionTarget {
  recipientId: IdentityId;
  /** Raw token units. */
  amount: UInt64String;
  publicNote?: string | null;
  /** Passed to the SDK, which Rust ignores today: Rust picks the key. */
  signingKeyId: number;
}

/** Arguments of {@link tokenMint}. */
export interface TokenMintArgs extends TokenActionTarget {
  /** Omitted or `null`: the acting identity (or the token's new-tokens destination). */
  recipientId?: IdentityId | null;
  amount: UInt64String;
  publicNote?: string | null;
  /** Omitted: the SDKs' default, `none`. */
  groupAction?: TokenGroupActionMode;
  signingKeyId: number;
}

/** Arguments of {@link tokenBurn}. */
export interface TokenBurnArgs extends TokenActionTarget {
  amount: UInt64String;
  publicNote?: string | null;
  groupAction?: TokenGroupActionMode;
  signingKeyId: number;
}

/** Arguments of {@link tokenFreeze}, {@link tokenUnfreeze} and {@link tokenDestroyFrozenFunds}. */
export interface TokenFrozenIdentityArgs extends TokenActionTarget {
  /** The identity whose balance is frozen, unfrozen or destroyed. */
  frozenIdentityId: IdentityId;
  publicNote?: string | null;
  groupAction?: TokenGroupActionMode;
  signingKeyId: number;
}

/** Arguments of {@link tokenPause} and {@link tokenResume}. */
export interface TokenEmergencyActionArgs extends TokenActionTarget {
  publicNote?: string | null;
  groupAction?: TokenGroupActionMode;
  signingKeyId: number;
}

/** Which distribution a claim is paid from (Swift `TokenDistributionType`, Kotlin `TokenDistributionType`). */
export type TokenDistributionType = 'preProgrammed' | 'perpetual' | 'oncePerIdentity';

/** Arguments of {@link tokenClaim}. */
export interface TokenClaimArgs extends TokenActionTarget {
  distributionType: TokenDistributionType;
  publicNote?: string | null;
  signingKeyId: number;
}

/** Arguments of {@link tokenSetPrice}. */
export interface TokenSetPriceArgs extends TokenActionTarget {
  /** Credits per token; `"0"` switches direct purchase off. */
  pricePerToken: UInt64String;
  publicNote?: string | null;
  groupAction?: TokenGroupActionMode;
  signingKeyId: number;
}

/** One tier of a tiered direct-purchase price (Swift `TokenPriceTier`). */
export interface TokenPriceTier {
  /** The smallest purchase, in raw token units, the tier applies to. */
  minimumAmount: UInt64String;
  /** Credits per token from `minimumAmount` up to the next tier. */
  pricePerToken: UInt64String;
}

/** Arguments of {@link tokenSetPriceTiers}. */
export interface TokenSetPriceTiersArgs extends TokenActionTarget {
  /** Sent in this order; Platform validates the schedule. */
  tiers: TokenPriceTier[];
  publicNote?: string | null;
  groupAction?: TokenGroupActionMode;
}

/** Arguments of {@link tokenPurchase}. */
export interface TokenPurchaseArgs extends TokenActionTarget {
  amount: UInt64String;
  /** The credits the buyer agrees to pay in total; Platform refuses another price. */
  expectedTotalCost: UInt64String;
  signingKeyId: number;
}

/**
 * A token configuration item whose value is who may do something (Swift
 * `TokenConfigRuleItem`). An item without a suffix, or ending in
 * `ControlGroup`, names who may perform or change the thing; the
 * `AdminGroup` item next to it names who may change that rule.
 */
export type TokenConfigRuleItem =
  | 'conventionsControlGroup'
  | 'conventionsAdminGroup'
  | 'maxSupplyControlGroup'
  | 'maxSupplyAdminGroup'
  | 'perpetualDistributionControlGroup'
  | 'perpetualDistributionAdminGroup'
  | 'newTokensDestinationIdentityControlGroup'
  | 'newTokensDestinationIdentityAdminGroup'
  | 'mintingAllowChoosingDestinationControlGroup'
  | 'mintingAllowChoosingDestinationAdminGroup'
  | 'manualMinting'
  | 'manualMintingAdminGroup'
  | 'manualBurning'
  | 'manualBurningAdminGroup'
  | 'freeze'
  | 'freezeAdminGroup'
  | 'unfreeze'
  | 'unfreezeAdminGroup'
  | 'destroyFrozenFunds'
  | 'destroyFrozenFundsAdminGroup'
  | 'emergencyAction'
  | 'emergencyActionAdminGroup'
  | 'marketplaceTradeModeControlGroup'
  | 'marketplaceTradeModeAdminGroup'
  | 'minimumPoolNotesForOutgoingControlGroup'
  | 'minimumPoolNotesForOutgoingAdminGroup';

/** Who a token rule names (Swift `TokenActionTakers`). */
export type TokenActionTakers =
  | { kind: 'noOne' }
  | { kind: 'contractOwner' }
  | { kind: 'mainGroup' }
  | { kind: 'identity'; identityId: IdentityId }
  | { kind: 'group'; position: number };

/** One localization of a token's name (Swift `TokenNameLocalization`). */
export interface TokenNameLocalization {
  shouldCapitalize: boolean;
  singularForm: string;
  pluralForm: string;
}

/**
 * One change of a token's configuration (Swift `TokenConfigChange`, Kotlin
 * `TokenConfigChange`).
 *
 * - `maxSupply`: the new cap in raw units; `null` removes it.
 * - `marketplaceTradeMode`: `Tradeable` or `NotTradeable`.
 * - `newTokensDestinationIdentity`: where a mint without a recipient goes; `null` removes it.
 * - `mintingAllowChoosingDestination`: whether a mint may name its recipient.
 * - `mainControlGroup`: the group `mainGroup` rules refer to; `null` removes it.
 * - `minimumPoolNotesForOutgoing`: notes the token's shielded pool must hold before notes leave it.
 * - `actionTakers`: who one rule names from now on.
 * - `conventions`: all of the token's names and its decimals, replaced at once.
 */
export type TokenConfigChange =
  | { kind: 'maxSupply'; maxSupply: UInt64String | null }
  | { kind: 'marketplaceTradeMode'; tradeMode: 'Tradeable' | 'NotTradeable' }
  | { kind: 'newTokensDestinationIdentity'; identityId: IdentityId | null }
  | { kind: 'mintingAllowChoosingDestination'; allow: boolean }
  | { kind: 'mainControlGroup'; position: number | null }
  | { kind: 'minimumPoolNotesForOutgoing'; minimumPoolNotes: UInt64String }
  | { kind: 'actionTakers'; item: TokenConfigRuleItem; takers: TokenActionTakers }
  | { kind: 'conventions'; decimals: number; localizations: Record<string, TokenNameLocalization> };

/** Arguments of {@link tokenUpdateConfig}. */
export interface TokenUpdateConfigArgs extends TokenActionTarget {
  change: TokenConfigChange;
  publicNote?: string | null;
  groupAction?: TokenGroupActionMode;
  /** Android passes it to the Kotlin SDK; iOS reads it and does not use it (the Swift call has none). */
  signingKeyId: number;
}

/**
 * A configuration change another group member proposed, as the SDK returned
 * it in {@link TokenGroupActionParams.proposedChange} (Swift
 * `TokenProposedConfigChange`). Send it back unchanged: Platform refuses a
 * co-signature whose change differs from the proposal.
 */
export interface TokenProposedConfigChange {
  ffiTag: number;
  payloadJson: string;
}

/** Arguments of {@link tokenCoSignConfigUpdate}. */
export interface TokenCoSignConfigUpdateArgs extends TokenActionTarget {
  proposedChange: TokenProposedConfigChange;
  publicNote?: string | null;
  /** The position of the group whose proposal is signed. */
  groupPosition: number;
  /** The proposal's id. */
  actionId: Hex;
}

/**
 * What a configuration update did (Swift and Kotlin
 * `TokenConfigUpdateOutcome`).
 *
 * - `pending`: a group action still waiting for signatures.
 * - `applied`: applied; `contractJson` is the proof-verified contract the
 *   update produced and `serialization` its platform serialization, for the
 *   host to store.
 * - `appliedNotRefreshed`: applied, but no fetch returned the new contract
 *   (`reason` says why); `minimumVersion` is a lower bound of its version.
 */
export type TokenConfigUpdateOutcome =
  | { kind: 'pending' }
  | { kind: 'applied'; contractJson: string; serialization: Hex | null }
  | { kind: 'appliedNotRefreshed'; minimumVersion: number; reason: string };

/**
 * Proof-verified balances a token action's broadcast carried, by identity:
 * raw token units. Empty for an action that moved nothing yet (a group
 * proposal, a token that keeps history); a proposed mint or burn of a token
 * that keeps no history of it can carry the unchanged balance.
 */
export type TokenBalances = Record<IdentityId, UInt64String>;

/** Arguments of {@link persistProvenTokenBalances}. */
export interface PersistProvenTokenBalancesArgs {
  contractId: Hex;
  tokenPosition: number;
  /** The {@link StoredToken.rowId} of the token the balances belong to. */
  tokenRowId: Hex;
  /** As a token action returned them. */
  balances: TokenBalances;
}

/** Which proposals a group query lists: still collecting signatures (`active`) or `closed`. */
export type TokenGroupActionStatus = 'active' | 'closed';

/** Arguments of {@link tokenPendingGroupActions}. */
export interface TokenPendingGroupActionsArgs {
  contractId: Hex;
  groupContractPosition: number;
  status: TokenGroupActionStatus;
  /** The proposal to start after, to page. */
  startAtActionId?: Hex | null;
  /** Omitted: the SDKs' default, 0, which is Rust's own page size. */
  limit?: number;
}

/**
 * The fields a group action has, by its `type` (as the SDK decodes them):
 * `mint` amount, recipient, publicNote; `burn` amount, burnFrom, publicNote;
 * `freeze` and `unfreeze` target, publicNote; `destroyFrozenFunds` target,
 * amount, publicNote; `pause` and `resume` publicNote; `setPrice`
 * pricePerToken (`null`: direct purchase off), publicNote; `directPurchase`
 * amount, totalCost; `configUpdate` description, proposedChange (`null`:
 * the SDK returned none, and it cannot be co-signed), publicNote. Any other
 * type has none.
 */
export interface TokenGroupActionParams {
  amount?: UInt64String;
  recipient?: IdentityId;
  burnFrom?: IdentityId;
  target?: IdentityId;
  pricePerToken?: UInt64String | null;
  totalCost?: UInt64String;
  description?: string;
  proposedChange?: TokenProposedConfigChange | null;
  publicNote?: string | null;
}

/** One group action proposal (Swift `TokenGroupAction`; Kotlin returns its JSON). */
export interface TokenGroupAction {
  actionId: Hex;
  /**
   * `mint`, `burn`, `freeze`, `unfreeze`, `destroyFrozenFunds`, `pause`,
   * `resume`, `setPrice`, `directPurchase`, `configUpdate`, or the name Rust
   * gives another kind.
   */
  type: string;
  proposer: IdentityId;
  tokenContractPosition: number;
  closed: boolean;
  params: TokenGroupActionParams;
}

/** Arguments of {@link tokenGroupActionSigners}. */
export interface TokenGroupActionSignersArgs {
  contractId: Hex;
  groupContractPosition: number;
  status: TokenGroupActionStatus;
  actionId: Hex;
}

/** One signer of a proposal. */
export interface TokenGroupActionSigner {
  identityId: IdentityId;
  power: number;
}

/** A kind of event the token history contract records (Swift `TokenHistoryKind`). */
export type TokenHistoryKind =
  | 'mint'
  | 'burn'
  | 'transfer'
  | 'claim'
  | 'directPricing'
  | 'directPurchase'
  | 'freeze'
  | 'unfreeze'
  | 'destroyFrozenFunds'
  | 'emergencyAction'
  | 'configUpdate';

/** What an identity is to the events read: the one that caused them, or the one they name. */
export type TokenHistoryRole = 'actor' | 'subject';

/** Paging of a token history read: the page after `startAfter`, at most `limit` entries (0: Rust's default). */
export interface TokenHistoryPaging {
  /** The `nextStartAfter` of the previous page. */
  startAfter?: Hex | null;
  /** Omitted: the Swift SDK's default, 0. */
  limit?: number;
}

/** Arguments of {@link tokenHistory}. */
export interface TokenHistoryArgs extends TokenHistoryPaging {
  tokenId: Hex;
  kind: TokenHistoryKind;
}

/** Arguments of {@link tokenHistoryByIdentity}. */
export interface TokenHistoryByIdentityArgs extends TokenHistoryPaging {
  tokenId: Hex;
  kind: TokenHistoryKind;
  role: TokenHistoryRole;
  identityId: IdentityId;
}

/** Arguments of {@link tokenEmergencyActionHistory}. */
export interface TokenEmergencyActionHistoryArgs extends TokenHistoryPaging {
  tokenId: Hex;
  action: 'pause' | 'resume';
}

/** Arguments of {@link tokenConfigUpdateHistory}. */
export interface TokenConfigUpdateHistoryArgs extends TokenHistoryPaging {
  tokenId: Hex;
  /** The item's number in rs-dpp, as a history entry carries it; not a config change's tag. */
  changeItemType: number;
}

/** A direct purchase price a token was given: one price, or tiers. */
export type TokenHistoryPriceSchedule =
  | { kind: 'singlePrice'; price: UInt64String }
  | { kind: 'setPrices'; tiers: TokenPriceTier[] };

/** A transfer note both parties can read, as stored (encrypted). */
export interface TokenHistorySharedEncryptedNote {
  senderKeyIndex: number;
  recipientKeyIndex: number;
  data: Hex;
}

/** A transfer note only its sender can read, as stored (encrypted). */
export interface TokenHistoryPersonalEncryptedNote {
  rootEncryptionKeyIndex: number;
  derivationEncryptionKeyIndex: number;
  data: Hex;
}

/** What happened (Swift `TokenHistoryEvent`). Amounts are raw token units; costs and prices credits. */
export type TokenHistoryEvent =
  | { kind: 'mint'; amount: UInt64String; recipientId: IdentityId; note: string | null }
  | { kind: 'burn'; amount: UInt64String; burnFromId: IdentityId; note: string | null }
  | {
    kind: 'transfer';
    amount: UInt64String;
    recipientId: IdentityId;
    publicNote: string | null;
    sharedEncryptedNote: TokenHistorySharedEncryptedNote | null;
    personalEncryptedNote: TokenHistoryPersonalEncryptedNote | null;
  }
  | {
    kind: 'claim';
    amount: UInt64String;
    recipientId: IdentityId;
    distribution: TokenDistributionType;
    recipientKind: 'identity' | 'contractOwner' | 'evonode';
    note: string | null;
  }
  | { kind: 'directPricing'; priceSchedule: TokenHistoryPriceSchedule | null; note: string | null }
  | { kind: 'directPurchase'; amount: UInt64String; totalCost: UInt64String }
  | { kind: 'freeze'; frozenIdentityId: IdentityId; note: string | null }
  | { kind: 'unfreeze'; frozenIdentityId: IdentityId; note: string | null }
  | { kind: 'destroyFrozenFunds'; frozenIdentityId: IdentityId; amount: UInt64String; note: string | null }
  | { kind: 'emergencyAction'; action: 'pause' | 'resume'; note: string | null }
  | { kind: 'configUpdate'; changeItemType: number; description: string; note: string | null };

/** One recorded token event. */
export interface TokenHistoryEntry {
  documentId: Hex;
  /** The identity whose transition caused the event. */
  actorId: IdentityId;
  /** The block's time, in milliseconds since the Unix epoch. */
  createdAtMs: UInt64String;
  blockHeight: UInt64String;
  event: TokenHistoryEvent;
}

/** One page of a token's history, newest first. */
export interface TokenHistoryPage {
  entries: TokenHistoryEntry[];
  /** The `startAfter` of the next page; `null` after the last. */
  nextStartAfter: Hex | null;
}

/** Which reads the token history contract has an index for, for one kind. */
export interface TokenHistoryKindIndexes {
  /** {@link tokenHistory} reads it. */
  byDate: boolean;
  /** {@link tokenHistoryByIdentity} reads it with role `actor`. */
  byActor: boolean;
  /** {@link tokenHistoryByIdentity} reads it with role `subject`. */
  bySubject: boolean;
}

/** Arguments of {@link getIdentityTokenInfos}. */
export interface GetIdentityTokenInfosArgs {
  identityId: IdentityId;
  /**
   * The tokens to read. Platform's query names the tokens it reads, so
   * omitted or `null` is refused by the native layer under both SDKs.
   */
  tokenIds?: Hex[] | null;
  /**
   * Platform's query takes no page, so both platforms refuse either one
   * given: iOS with the Swift SDK's `sdk` error (`invalidParameter`), Android
   * with a `bridge` error, as the Kotlin call has neither.
   */
  limit?: number | null;
  offset?: number | null;
}

/** Arguments of {@link getTokenPreProgrammedDistributions}. */
export interface GetTokenPreProgrammedDistributionsArgs {
  tokenId: Hex;
  /**
   * Unix milliseconds the page starts at, over the full unsigned 64-bit
   * range. Omitted: the SDKs' default, `"0"` (no start).
   */
  startTimeMs?: UInt64String;
  /** The recipient within `startTimeMs` the page starts at. */
  startRecipient?: IdentityId | null;
  /** Whether `startRecipient` belongs to the page. Omitted: the SDKs' default, `true`. */
  startRecipientIncluded?: boolean;
  /** The most recipient entries. Omitted: the SDKs' default, 0 (Rust's own). */
  limit?: number;
}

/** Arguments of {@link getGroupInfos}. */
export interface GetGroupInfosArgs {
  contractId: Hex;
  /**
   * The group position the page starts at; omitted: the contract's first
   * group. The SDK rejects one above 65535.
   */
  startAtGroupContractPosition?: number | null;
  /** Whether the start group belongs to the page; `false` reads the page after it. */
  startGroupContractPositionIncluded: boolean;
  /**
   * The most groups; the SDK rejects one above 65535. Omitted: each SDK's
   * own default (100 in Swift, 0 in Kotlin, which is Platform's own).
   */
  count?: number | null;
}

/** Arguments of {@link getGroupActions}. */
export interface GetGroupActionsArgs {
  contractId: Hex;
  /** The SDK rejects a position above 65535. */
  groupContractPosition: number;
  status: TokenGroupActionStatus;
  startActionId?: Hex | null;
  /** Whether `startActionId` belongs to the page; `false` reads the page after it. */
  startActionIdIncluded: boolean;
  /**
   * The most actions; the SDK rejects one above 65535. Omitted: each SDK's
   * own default (100 in Swift, 0 in Kotlin, which is Platform's own).
   */
  count?: number | null;
}

/** Arguments of {@link getGroupActionSigners}. */
export interface GetGroupActionSignersArgs {
  contractId: Hex;
  /** The SDK rejects a position above 65535. */
  groupContractPosition: number;
  status: TokenGroupActionStatus;
  actionId: Hex;
}

/** A contract group's stored information, read with a proof. */
export interface ContractGroupInfo {
  ownerId: IdentityId;
  /** Empty for a group with a single owner. */
  adminIds: IdentityId[];
  name: string | null;
  description: string | null;
}

// ---------------------------------------------------------------------------
// Identity token sync
// ---------------------------------------------------------------------------

/**
 * Starts the identity token sync loop, which reads the balances of every
 * registered identity's watched tokens and stores them
 * ({@link storedTokenBalances}).
 *
 * iOS: `PlatformWalletManager.startIdentityTokenSync()`. Android:
 * `PlatformWalletManager.startIdentitySync()`.
 */
export function startIdentityTokenSync(managerId: ManagerId): Promise<void> {
  return call(() => NativeDashSdkTokens.startIdentityTokenSync(managerId));
}

/**
 * Stops the identity token sync loop.
 *
 * iOS: `stopIdentityTokenSync()`. Android: `stopIdentitySync()`.
 */
export function stopIdentityTokenSync(managerId: ManagerId): Promise<void> {
  return call(() => NativeDashSdkTokens.stopIdentityTokenSync(managerId));
}

/**
 * Whether the identity token sync loop runs.
 *
 * iOS: `isIdentityTokenSyncRunning()`. Android: `isIdentitySyncRunning()`.
 */
export function isIdentityTokenSyncRunning(managerId: ManagerId): Promise<boolean> {
  return call(() => NativeDashSdkTokens.isIdentityTokenSyncRunning(managerId));
}

/**
 * Whether a sync pass is in flight.
 *
 * iOS: `isIdentityTokenSyncing()`. Android: `isIdentityTokenSyncing()`.
 */
export function isIdentityTokenSyncing(managerId: ManagerId): Promise<boolean> {
  return call(() => NativeDashSdkTokens.isIdentityTokenSyncing(managerId));
}

/**
 * Sets the loop's interval; Rust clamps it to at least one second.
 *
 * iOS: `setIdentityTokenSyncInterval(seconds:)`. Android:
 * `setIdentityTokenSyncInterval(seconds)`.
 */
export function setIdentityTokenSyncInterval(managerId: ManagerId, seconds: UInt64String): Promise<void> {
  return call(() => NativeDashSdkTokens.setIdentityTokenSyncInterval(managerId, seconds));
}

/**
 * Unix seconds of the identity's last completed pass; `"0"` before the first.
 *
 * iOS: `lastIdentityTokenSyncUnixSeconds(for:)`. Android:
 * `lastIdentityTokenSyncUnixSeconds(identityId)`.
 */
export function lastIdentityTokenSyncUnixSeconds(managerId: ManagerId, identityId: IdentityId): Promise<UInt64String> {
  return call(() => NativeDashSdkTokens.lastIdentityTokenSyncUnixSeconds(managerId, identityId));
}

/**
 * Runs one pass over every registered identity now, and resolves when it
 * ends. A pass already running is waited for first. Rejects when no pass
 * ran.
 *
 * iOS: `syncIdentityTokensNow()`. Android: `syncIdentityTokensNow()`.
 */
export function syncIdentityTokensNow(managerId: ManagerId): Promise<void> {
  return call(() => NativeDashSdkTokens.syncIdentityTokensNow(managerId));
}

/**
 * Adds or replaces the identity's row in the sync registry, watching
 * `tokenIds` (32-byte token ids, hex, as {@link calculateTokenId} gives
 * them). An empty list stops its watches.
 *
 * iOS: `registerIdentityForTokenSync(identityId:tokenIds:)`. Android:
 * `registerIdentityForTokenSync(identityId, tokenIds)`.
 */
export function registerIdentityForTokenSync(
  managerId: ManagerId,
  identityId: IdentityId,
  tokenIds: Hex[],
): Promise<void> {
  return call(() => NativeDashSdkTokens.registerIdentityForTokenSync(managerId, identityId, tokenIds));
}

/**
 * Removes the identity from the sync registry.
 *
 * iOS: `unregisterIdentityForTokenSync(identityId:)`. Android:
 * `unregisterIdentityForTokenSync(identityId)`.
 */
export function unregisterIdentityForTokenSync(managerId: ManagerId, identityId: IdentityId): Promise<void> {
  return call(() => NativeDashSdkTokens.unregisterIdentityForTokenSync(managerId, identityId));
}

/**
 * Replaces the watched tokens of an identity already registered; does
 * nothing for one that is not.
 *
 * iOS: `updateWatchedTokensForTokenSync(identityId:tokenIds:)`. Android:
 * `updateWatchedTokensForTokenSync(identityId, tokenIds)`.
 */
export function updateWatchedTokensForTokenSync(
  managerId: ManagerId,
  identityId: IdentityId,
  tokenIds: Hex[],
): Promise<void> {
  return call(() => NativeDashSdkTokens.updateWatchedTokensForTokenSync(managerId, identityId, tokenIds));
}

/**
 * The sync's cached rows of one identity, or `null` when it has none.
 *
 * iOS: `identityTokenSyncState(for:)`. Android:
 * `identityTokenSyncState(identityId)`.
 */
export function identityTokenSyncState(
  managerId: ManagerId,
  identityId: IdentityId,
): Promise<IdentityTokenSyncSnapshot | null> {
  return call(() => NativeDashSdkTokens.identityTokenSyncState(managerId, identityId));
}

/**
 * The sync's cached rows of every identity.
 *
 * iOS: `allIdentityTokenSyncRows()`. Android: `allIdentityTokenSyncRows()`.
 */
export function allIdentityTokenSyncRows(managerId: ManagerId): Promise<IdentityTokenSyncRow[]> {
  return call(() => NativeDashSdkTokens.allIdentityTokenSyncRows(managerId));
}

// ---------------------------------------------------------------------------
// Stored rows
// ---------------------------------------------------------------------------

/**
 * The token rows the SDK stores for the manager's network, read only.
 *
 * iOS: the `PersistentToken` rows whose contract is on the network
 * (`dataContract.networkRaw`), from the manager's model container. Android:
 * `TokenDao.getTokensByNetwork(networkRaw)`.
 */
export function storedTokens(managerId: ManagerId): Promise<StoredToken[]> {
  return call(() => NativeDashSdkTokens.storedTokens(managerId));
}

/**
 * The token balance rows the SDK stores for one identity on the manager's
 * network, read only.
 *
 * iOS: the `PersistentTokenBalance` rows of the identity and network.
 * Android: `TokenDao.observeBalancesByIdentity(identityId)`, first value,
 * rows of the network.
 */
export function storedTokenBalances(managerId: ManagerId, identityId: IdentityId): Promise<StoredTokenBalance[]> {
  return call(() => NativeDashSdkTokens.storedTokenBalances(managerId, identityId));
}

/**
 * The token history rows the SDK stores for one token row
 * ({@link StoredToken.rowId}) on the manager's network, read only.
 *
 * Each SDK's network-scoped stored-history query returns the rows only
 * when the token row's contract is on the manager's network, the network
 * {@link storedTokens} selects by; a token row of another network gives no
 * rows.
 *
 * iOS: `PersistentTokenHistoryEvent.historyFetchDescriptor(tokenRowId:network:)`.
 * Android: `TokenDao.observeHistoryByTokenOnNetwork(tokenId, networkRaw)`,
 * first value.
 */
export function storedTokenHistoryEvents(managerId: ManagerId, tokenRowId: Hex): Promise<StoredTokenHistoryEvent[]> {
  return call(() => NativeDashSdkTokens.storedTokenHistoryEvents(managerId, tokenRowId));
}

// ---------------------------------------------------------------------------
// Token ids
// ---------------------------------------------------------------------------

/**
 * The token id of the token at `position` of the contract `contractId`,
 * computed by Rust (no network). Resolves `null` on Android when the Kotlin
 * SDK returns none.
 *
 * iOS: `SDK.calculateTokenId(contractId:position:)`. Android:
 * `Sdk.tokenQueries.calculateTokenId(contractId, position)`.
 */
export function calculateTokenId(managerId: ManagerId, contractId: Hex, position: number): Promise<Hex | null> {
  return call(() => NativeDashSdkTokens.calculateTokenId(managerId, contractId, position));
}

// ---------------------------------------------------------------------------
// Token actions
// ---------------------------------------------------------------------------

/**
 * Transfers `amount` of the token from the acting identity to `recipientId`.
 * Resolves with the balances the broadcast proved (sender and recipient for
 * a standard transfer); Android resolves `null` where the Kotlin SDK returns
 * none.
 *
 * iOS: `ManagedPlatformWallet.tokenTransfer(...)`. Android:
 * `ManagedPlatformWallet.tokens.transfer(...)`.
 */
export function tokenTransfer(
  managerId: ManagerId,
  walletId: WalletId,
  args: TokenTransferArgs,
): Promise<TokenBalances | null> {
  return call(() => NativeDashSdkTokens.tokenTransfer(managerId, walletId, args)) as Promise<TokenBalances | null>;
}

/**
 * {@link tokenTransfer}, returning the proved balances with the evidence of
 * the write's wait: one `waited` step, `token_transfer`.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see {@link WalletWriteEvidenceResult}), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `ManagedPlatformWallet.tokenTransferWithWaitResult`. Android:
 * `tokens.transferWithWaitResult`.
 */
export function tokenTransferWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  args: TokenTransferArgs,
): Promise<WalletWriteResult<TokenBalances | null>> {
  return call(
    () => NativeDashSdkTokens.tokenTransferWithWaitResult(
        managerId,
        walletId,
        args,
      ) as Promise<WalletWriteResult<TokenBalances | null>>,
  );
}

/**
 * Mints `amount` of the token. Resolves with the proved balances (empty for
 * a group proposal); Android resolves `null` where the Kotlin SDK returns
 * none.
 *
 * iOS: `tokenMint(...)`. Android: `tokens.mint(...)`.
 */
export function tokenMint(
  managerId: ManagerId,
  walletId: WalletId,
  args: TokenMintArgs,
): Promise<TokenBalances | null> {
  return call(() => NativeDashSdkTokens.tokenMint(managerId, walletId, args)) as Promise<TokenBalances | null>;
}

/**
 * {@link tokenMint}, returning the proved balances with the evidence of the
 * write's wait: one `waited` step, `token_mint`, a group proposal's too.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see {@link WalletWriteEvidenceResult}), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `tokenMintWithWaitResult`. Android: `tokens.mintWithWaitResult`.
 */
export function tokenMintWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  args: TokenMintArgs,
): Promise<WalletWriteResult<TokenBalances | null>> {
  return call(
    () => NativeDashSdkTokens.tokenMintWithWaitResult(
        managerId,
        walletId,
        args,
      ) as Promise<WalletWriteResult<TokenBalances | null>>,
  );
}

/**
 * Burns `amount` of the token from the acting identity. Resolves with the
 * proved balance (empty for a group proposal); Android resolves `null` where
 * the Kotlin SDK returns none.
 *
 * iOS: `tokenBurn(...)`. Android: `tokens.burn(...)`.
 */
export function tokenBurn(
  managerId: ManagerId,
  walletId: WalletId,
  args: TokenBurnArgs,
): Promise<TokenBalances | null> {
  return call(() => NativeDashSdkTokens.tokenBurn(managerId, walletId, args)) as Promise<TokenBalances | null>;
}

/**
 * {@link tokenBurn}, returning the proved balance with the evidence of the
 * write's wait: one `waited` step, `token_burn`, a group proposal's too.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see {@link WalletWriteEvidenceResult}), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `tokenBurnWithWaitResult`. Android: `tokens.burnWithWaitResult`.
 */
export function tokenBurnWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  args: TokenBurnArgs,
): Promise<WalletWriteResult<TokenBalances | null>> {
  return call(
    () => NativeDashSdkTokens.tokenBurnWithWaitResult(
        managerId,
        walletId,
        args,
      ) as Promise<WalletWriteResult<TokenBalances | null>>,
  );
}

/**
 * Freezes the whole balance of `frozenIdentityId`.
 *
 * iOS: `tokenFreeze(...)`. Android: `tokens.freeze(...)`.
 */
export function tokenFreeze(managerId: ManagerId, walletId: WalletId, args: TokenFrozenIdentityArgs): Promise<void> {
  return call(() => NativeDashSdkTokens.tokenFreeze(managerId, walletId, args));
}

/**
 * {@link tokenFreeze}, resolving with the evidence of the write's wait alone
 * (the plain form returns nothing): one `waited` step, `token_freeze`.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see {@link WalletWriteEvidenceResult}), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `tokenFreezeWithWaitResult`. Android: `tokens.freezeWithWaitResult`.
 */
export function tokenFreezeWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  args: TokenFrozenIdentityArgs,
): Promise<WalletWriteEvidenceResult> {
  return call(
    () => NativeDashSdkTokens.tokenFreezeWithWaitResult(
        managerId,
        walletId,
        args,
      ) as Promise<WalletWriteEvidenceResult>,
  );
}

/**
 * Unfreezes the frozen balance of `frozenIdentityId`.
 *
 * iOS: `tokenUnfreeze(...)`. Android: `tokens.unfreeze(...)`.
 */
export function tokenUnfreeze(managerId: ManagerId, walletId: WalletId, args: TokenFrozenIdentityArgs): Promise<void> {
  return call(() => NativeDashSdkTokens.tokenUnfreeze(managerId, walletId, args));
}

/**
 * {@link tokenUnfreeze}, resolving with the evidence of the write's wait alone:
 * one `waited` step, `token_unfreeze`.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see {@link WalletWriteEvidenceResult}), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `tokenUnfreezeWithWaitResult`. Android: `tokens.unfreezeWithWaitResult`.
 */
export function tokenUnfreezeWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  args: TokenFrozenIdentityArgs,
): Promise<WalletWriteEvidenceResult> {
  return call(
    () => NativeDashSdkTokens.tokenUnfreezeWithWaitResult(
        managerId,
        walletId,
        args,
      ) as Promise<WalletWriteEvidenceResult>,
  );
}

/**
 * Destroys the whole frozen balance of `frozenIdentityId`.
 *
 * iOS: `tokenDestroyFrozenFunds(...)`. Android: `tokens.destroyFrozenFunds(...)`.
 */
export function tokenDestroyFrozenFunds(
  managerId: ManagerId,
  walletId: WalletId,
  args: TokenFrozenIdentityArgs,
): Promise<void> {
  return call(() => NativeDashSdkTokens.tokenDestroyFrozenFunds(managerId, walletId, args));
}

/**
 * {@link tokenDestroyFrozenFunds}, resolving with the evidence of the write's
 * wait alone: one `waited` step, `token_destroy_frozen_funds`.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see {@link WalletWriteEvidenceResult}), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `tokenDestroyFrozenFundsWithWaitResult`. Android:
 * `tokens.destroyFrozenFundsWithWaitResult`.
 */
export function tokenDestroyFrozenFundsWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  args: TokenFrozenIdentityArgs,
): Promise<WalletWriteEvidenceResult> {
  return call(
    () => NativeDashSdkTokens.tokenDestroyFrozenFundsWithWaitResult(
        managerId,
        walletId,
        args,
      ) as Promise<WalletWriteEvidenceResult>,
  );
}

/**
 * Pauses every operation of the token (an emergency action).
 *
 * iOS: `tokenPause(...)`. Android: `tokens.pause(...)`.
 */
export function tokenPause(managerId: ManagerId, walletId: WalletId, args: TokenEmergencyActionArgs): Promise<void> {
  return call(() => NativeDashSdkTokens.tokenPause(managerId, walletId, args));
}

/**
 * {@link tokenPause}, resolving with the evidence of the write's wait alone:
 * one `waited` step, `token_pause`.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see {@link WalletWriteEvidenceResult}), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `tokenPauseWithWaitResult`. Android: `tokens.pauseWithWaitResult`.
 */
export function tokenPauseWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  args: TokenEmergencyActionArgs,
): Promise<WalletWriteEvidenceResult> {
  return call(
    () => NativeDashSdkTokens.tokenPauseWithWaitResult(
        managerId,
        walletId,
        args,
      ) as Promise<WalletWriteEvidenceResult>,
  );
}

/**
 * Resumes the token's operations (an emergency action).
 *
 * iOS: `tokenResume(...)`. Android: `tokens.resume(...)`.
 */
export function tokenResume(managerId: ManagerId, walletId: WalletId, args: TokenEmergencyActionArgs): Promise<void> {
  return call(() => NativeDashSdkTokens.tokenResume(managerId, walletId, args));
}

/**
 * {@link tokenResume}, resolving with the evidence of the write's wait alone:
 * one `waited` step, `token_resume`.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see {@link WalletWriteEvidenceResult}), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `tokenResumeWithWaitResult`. Android: `tokens.resumeWithWaitResult`.
 */
export function tokenResumeWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  args: TokenEmergencyActionArgs,
): Promise<WalletWriteEvidenceResult> {
  return call(
    () => NativeDashSdkTokens.tokenResumeWithWaitResult(
        managerId,
        walletId,
        args,
      ) as Promise<WalletWriteEvidenceResult>,
  );
}

/**
 * Claims a payout of `distributionType` for the acting identity.
 *
 * iOS: `tokenClaim(...)`. Android: `tokens.claim(...)`.
 */
export function tokenClaim(managerId: ManagerId, walletId: WalletId, args: TokenClaimArgs): Promise<void> {
  return call(() => NativeDashSdkTokens.tokenClaim(managerId, walletId, args));
}

/**
 * {@link tokenClaim}, resolving with the evidence of the write's wait alone:
 * one `waited` step, `token_claim`.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see {@link WalletWriteEvidenceResult}), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `tokenClaimWithWaitResult`. Android: `tokens.claimWithWaitResult`.
 */
export function tokenClaimWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  args: TokenClaimArgs,
): Promise<WalletWriteEvidenceResult> {
  return call(
    () => NativeDashSdkTokens.tokenClaimWithWaitResult(
        managerId,
        walletId,
        args,
      ) as Promise<WalletWriteEvidenceResult>,
  );
}

/**
 * Sets one direct-purchase price for every amount; `"0"` switches direct
 * purchase off.
 *
 * iOS: `tokenSetPrice(...)`. Android: `tokens.setPrice(...)`.
 */
export function tokenSetPrice(managerId: ManagerId, walletId: WalletId, args: TokenSetPriceArgs): Promise<void> {
  return call(() => NativeDashSdkTokens.tokenSetPrice(managerId, walletId, args));
}

/**
 * {@link tokenSetPrice}, resolving with the evidence of the write's wait alone:
 * one `waited` step, `token_set_price`.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see {@link WalletWriteEvidenceResult}), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `tokenSetPriceWithWaitResult`. Android: `tokens.setPriceWithWaitResult`.
 */
export function tokenSetPriceWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  args: TokenSetPriceArgs,
): Promise<WalletWriteEvidenceResult> {
  return call(
    () => NativeDashSdkTokens.tokenSetPriceWithWaitResult(
        managerId,
        walletId,
        args,
      ) as Promise<WalletWriteEvidenceResult>,
  );
}

/**
 * Sets a tiered direct-purchase price.
 *
 * iOS: `tokenSetPriceTiers(...)`. Android: `tokens.setPriceTiers(...)`.
 */
export function tokenSetPriceTiers(
  managerId: ManagerId,
  walletId: WalletId,
  args: TokenSetPriceTiersArgs,
): Promise<void> {
  return call(() => NativeDashSdkTokens.tokenSetPriceTiers(managerId, walletId, args));
}

/**
 * {@link tokenSetPriceTiers}, resolving with the evidence of the write's wait
 * alone: one `waited` step, `token_set_price`.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see {@link WalletWriteEvidenceResult}), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `tokenSetPriceTiersWithWaitResult`. Android: `tokens.setPriceTiersWithWaitResult`.
 */
export function tokenSetPriceTiersWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  args: TokenSetPriceTiersArgs,
): Promise<WalletWriteEvidenceResult> {
  return call(
    () => NativeDashSdkTokens.tokenSetPriceTiersWithWaitResult(
        managerId,
        walletId,
        args,
      ) as Promise<WalletWriteEvidenceResult>,
  );
}

/**
 * Buys `amount` of the token at its direct-purchase price for
 * `expectedTotalCost` credits.
 *
 * iOS: `tokenPurchase(...)`. Android: `tokens.purchase(...)`.
 */
export function tokenPurchase(managerId: ManagerId, walletId: WalletId, args: TokenPurchaseArgs): Promise<void> {
  return call(() => NativeDashSdkTokens.tokenPurchase(managerId, walletId, args));
}

/**
 * {@link tokenPurchase}, resolving with the evidence of the write's wait
 * alone: one `waited` step, `token_direct_purchase`.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see {@link WalletWriteEvidenceResult}), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `tokenPurchaseWithWaitResult`. Android: `tokens.purchaseWithWaitResult`.
 */
export function tokenPurchaseWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  args: TokenPurchaseArgs,
): Promise<WalletWriteEvidenceResult> {
  return call(
    () => NativeDashSdkTokens.tokenPurchaseWithWaitResult(
        managerId,
        walletId,
        args,
      ) as Promise<WalletWriteEvidenceResult>,
  );
}

/**
 * Changes one item of the token's configuration and resolves with what the
 * update did.
 *
 * iOS: `tokenUpdateConfig(identityId:contractId:tokenPosition:change:publicNote:groupAction:signer:)`.
 * Android: `tokens.updateConfig(...)`.
 */
export function tokenUpdateConfig(
  managerId: ManagerId,
  walletId: WalletId,
  args: TokenUpdateConfigArgs,
): Promise<TokenConfigUpdateOutcome> {
  return call(() => {
    // A `null` in the change removes a setting: name it so iOS sees it.
    const sent = withNullFieldsIn(args, 'change');
    return NativeDashSdkTokens.tokenUpdateConfig(managerId, walletId, sent);
  }) as Promise<TokenConfigUpdateOutcome>;
}

/**
 * {@link tokenUpdateConfig}, returning what the update did with the evidence
 * of the write's wait: one `waited` step, `token_config_update`. Its `null` fields
 * are named for iOS as the plain form names them.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see {@link WalletWriteEvidenceResult}), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `tokenUpdateConfigWithWaitResult(identityId:contractId:tokenPosition:change:publicNote:groupAction:signer:)`.
 * Android: `tokens.updateConfigWithWaitResult(...)`.
 */
export function tokenUpdateConfigWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  args: TokenUpdateConfigArgs,
): Promise<WalletWriteResult<TokenConfigUpdateOutcome>> {
  return call(() => {
    // A `null` in the change removes a setting: name it so iOS sees it.
    const sent = withNullFieldsIn(args, 'change');
    return NativeDashSdkTokens.tokenUpdateConfigWithWaitResult(managerId, walletId, sent);
  }) as Promise<WalletWriteResult<TokenConfigUpdateOutcome>>;
}

/**
 * Signs a configuration change another group member proposed, as a member
 * who did not propose it.
 *
 * iOS: `tokenUpdateConfig(identityId:contractId:tokenPosition:proposedChange:publicNote:groupPosition:actionId:signer:)`.
 * Android: `tokens.updateConfig(..., proposedChange, ..., groupPosition, actionId, ...)`.
 */
export function tokenCoSignConfigUpdate(
  managerId: ManagerId,
  walletId: WalletId,
  args: TokenCoSignConfigUpdateArgs,
): Promise<TokenConfigUpdateOutcome> {
  return call(() => NativeDashSdkTokens.tokenCoSignConfigUpdate(managerId, walletId, args)) as Promise<
    TokenConfigUpdateOutcome
  >;
}

/**
 * {@link tokenCoSignConfigUpdate}, returning what the update did with the
 * evidence of the write's wait: one `waited` step, `token_config_update`.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see {@link WalletWriteEvidenceResult}), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `tokenUpdateConfigWithWaitResult(identityId:contractId:tokenPosition:proposedChange:publicNote:groupPosition:actionId:signer:)`.
 * Android: `tokens.updateConfigWithWaitResult(..., proposedChange, ..., groupPosition, actionId, ...)`.
 */
export function tokenCoSignConfigUpdateWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  args: TokenCoSignConfigUpdateArgs,
): Promise<WalletWriteResult<TokenConfigUpdateOutcome>> {
  return call(
    () => NativeDashSdkTokens.tokenCoSignConfigUpdateWithWaitResult(
        managerId,
        walletId,
        args,
      ) as Promise<WalletWriteResult<TokenConfigUpdateOutcome>>,
  );
}

/**
 * Stores the proved balances a token action returned in the SDK's token
 * balance rows, as SwiftExampleApp does after a transfer, mint or burn. An
 * empty map stores nothing.
 *
 * iOS: `SDK.persistProvenTokenBalances(contractId:tokenPosition:tokenRelationshipKey:balances:in:)`
 * with the manager's main model context. Android:
 * `Sdk.persistProvenTokenBalances(database, contractId, tokenPosition, tokenRowId, balances)`
 * with the manager's database.
 */
export function persistProvenTokenBalances(managerId: ManagerId, args: PersistProvenTokenBalancesArgs): Promise<void> {
  return call(() => NativeDashSdkTokens.persistProvenTokenBalances(managerId, args));
}

// ---------------------------------------------------------------------------
// Group actions
// ---------------------------------------------------------------------------

/**
 * The group action proposals of the group at `groupContractPosition` of the
 * contract, with the given status.
 *
 * iOS: `ManagedPlatformWallet.tokenPendingGroupActions(...)`. Android:
 * `ManagedPlatformWallet.groups.pendingActions(...)`, its JSON read into
 * this shape.
 */
export function tokenPendingGroupActions(
  managerId: ManagerId,
  walletId: WalletId,
  args: TokenPendingGroupActionsArgs,
): Promise<TokenGroupAction[]> {
  return call(() => NativeDashSdkTokens.tokenPendingGroupActions(managerId, walletId, args));
}

/**
 * The signers of one proposal.
 *
 * iOS: `tokenGroupActionSigners(...)`. Android: `groups.actionSigners(...)`,
 * its JSON read into this shape.
 */
export function tokenGroupActionSigners(
  managerId: ManagerId,
  walletId: WalletId,
  args: TokenGroupActionSignersArgs,
): Promise<TokenGroupActionSigner[]> {
  return call(() => NativeDashSdkTokens.tokenGroupActionSigners(managerId, walletId, args));
}

// ---------------------------------------------------------------------------
// Token history
// ---------------------------------------------------------------------------

/**
 * One page of the token's events of one kind, newest first.
 *
 * iOS: `ManagedPlatformWallet.tokenHistory(tokenId:kind:startAfter:limit:)`.
 * Android: `ManagedPlatformWallet.tokens.history(tokenId, kind, startAfter, limit)`.
 */
export function tokenHistory(
  managerId: ManagerId,
  walletId: WalletId,
  args: TokenHistoryArgs,
): Promise<TokenHistoryPage> {
  return call(() => NativeDashSdkTokens.tokenHistory(managerId, walletId, args)) as Promise<TokenHistoryPage>;
}

/**
 * One page of the token's events of one kind that an identity caused
 * (`actor`) or that name it (`subject`), newest first.
 *
 * iOS: `tokenHistory(tokenId:kind:role:identityId:startAfter:limit:)`.
 * Android: `tokens.history(tokenId, kind, role, identityId, startAfter, limit)`.
 */
export function tokenHistoryByIdentity(
  managerId: ManagerId,
  walletId: WalletId,
  args: TokenHistoryByIdentityArgs,
): Promise<TokenHistoryPage> {
  return call(() => NativeDashSdkTokens.tokenHistoryByIdentity(managerId, walletId, args)) as Promise<TokenHistoryPage>;
}

/**
 * One page of the token's pauses or resumptions, newest first.
 *
 * iOS: `tokenEmergencyActionHistory(...)`. Android:
 * `tokens.emergencyActionHistory(...)`.
 */
export function tokenEmergencyActionHistory(
  managerId: ManagerId,
  walletId: WalletId,
  args: TokenEmergencyActionHistoryArgs,
): Promise<TokenHistoryPage> {
  return call(() => NativeDashSdkTokens.tokenEmergencyActionHistory(managerId, walletId, args)) as Promise<
    TokenHistoryPage
  >;
}

/**
 * One page of the updates of one configuration item, newest first.
 *
 * iOS: `tokenConfigUpdateHistory(...)`. Android:
 * `tokens.configUpdateHistory(...)`.
 */
export function tokenConfigUpdateHistory(
  managerId: ManagerId,
  walletId: WalletId,
  args: TokenConfigUpdateHistoryArgs,
): Promise<TokenHistoryPage> {
  return call(() => NativeDashSdkTokens.tokenConfigUpdateHistory(managerId, walletId, args)) as Promise<
    TokenHistoryPage
  >;
}

/**
 * Which history reads have an index for `kind`: Rust's answer.
 *
 * iOS: `TokenHistoryKind.isIndexedByDate()` and `isIndexed(byIdentityAs:)`.
 * Android: `TokenHistoryKind.isIndexedByDate()` and `isIndexedByIdentity(role)`.
 */
export function tokenHistoryKindIndexes(kind: TokenHistoryKind): Promise<TokenHistoryKindIndexes> {
  return call(() => NativeDashSdkTokens.tokenHistoryKindIndexes(kind));
}

// ---------------------------------------------------------------------------
// Token and group queries
// ---------------------------------------------------------------------------

/**
 * The identity's balances of `tokenIds`, as JSON text: an object of base58
 * token id to balance. The Swift SDK leaves out tokens it read no balance
 * for; the Kotlin SDK's text is Rust's.
 *
 * iOS: `SDK.getIdentityTokenBalances(identityId:tokenIds:)`. Android:
 * `Sdk.tokenQueries.identityTokenBalances(identityId, tokenIds)`.
 */
export function getIdentityTokenBalances(
  managerId: ManagerId,
  identityId: IdentityId,
  tokenIds: Hex[],
): Promise<string | null> {
  return call(() => NativeDashSdkTokens.getIdentityTokenBalances(managerId, identityId, tokenIds));
}

/**
 * Several identities' balances of one token, as JSON text: an object of
 * base58 identity id to balance.
 *
 * iOS: `SDK.getIdentitiesTokenBalances(identityIds:tokenId:)`, which leaves out
 * identities that never held the token. Android:
 * `tokenQueries.identitiesTokenBalances(identityIds, tokenId)`, Rust's text,
 * with `null` for them.
 */
export function getIdentitiesTokenBalances(
  managerId: ManagerId,
  identityIds: IdentityId[],
  tokenId: Hex,
): Promise<string | null> {
  return call(() => NativeDashSdkTokens.getIdentitiesTokenBalances(managerId, identityIds, tokenId));
}

/**
 * The identity's token infos (frozen or not), as JSON text.
 *
 * iOS: `SDK.getIdentityTokenInfos(identityId:tokenIds:limit:offset:)`.
 * Android: `tokenQueries.identityTokenInfos(identityId, tokenIds)`. Both
 * refuse a `limit` or `offset` (see {@link GetIdentityTokenInfosArgs.limit}).
 */
export function getIdentityTokenInfos(managerId: ManagerId, args: GetIdentityTokenInfosArgs): Promise<string | null> {
  return call(() => NativeDashSdkTokens.getIdentityTokenInfos(managerId, args));
}

/**
 * Several identities' infos of one token, as JSON text.
 *
 * iOS: `SDK.getIdentitiesTokenInfos(identityIds:tokenId:)`. Android:
 * `tokenQueries.identitiesTokenInfos(identityIds, tokenId)`.
 */
export function getIdentitiesTokenInfos(
  managerId: ManagerId,
  identityIds: IdentityId[],
  tokenId: Hex,
): Promise<string | null> {
  return call(() => NativeDashSdkTokens.getIdentitiesTokenInfos(managerId, identityIds, tokenId));
}

/**
 * The tokens' statuses (paused or not), as JSON text.
 *
 * iOS: `SDK.getTokenStatuses(tokenIds:)`. Android: `tokenQueries.statuses(tokenIds)`.
 */
export function getTokenStatuses(managerId: ManagerId, tokenIds: Hex[]): Promise<string | null> {
  return call(() => NativeDashSdkTokens.getTokenStatuses(managerId, tokenIds));
}

/**
 * The tokens' direct-purchase prices, as JSON text.
 *
 * iOS: `SDK.getTokenDirectPurchasePrices(tokenIds:)`. Android:
 * `tokenQueries.directPurchasePrices(tokenIds)`.
 */
export function getTokenDirectPurchasePrices(managerId: ManagerId, tokenIds: Hex[]): Promise<string | null> {
  return call(() => NativeDashSdkTokens.getTokenDirectPurchasePrices(managerId, tokenIds));
}

/**
 * The identity's last perpetual-distribution claim of the token, as JSON
 * text. With no claim the Swift SDK's answer is `{}` and the Kotlin SDK's
 * `null`.
 *
 * iOS: `SDK.getTokenPerpetualDistributionLastClaim(identityId:tokenId:)`.
 * Android: `tokenQueries.perpetualDistributionLastClaim(tokenId, identityId)`.
 */
export function getTokenPerpetualDistributionLastClaim(
  managerId: ManagerId,
  identityId: IdentityId,
  tokenId: Hex,
): Promise<string | null> {
  return call(() => NativeDashSdkTokens.getTokenPerpetualDistributionLastClaim(managerId, identityId, tokenId));
}

/**
 * The token's total supply in raw units, as a decimal string (not JSON).
 *
 * iOS: `SDK.getTokenTotalSupply(tokenId:)`. Android: `tokenQueries.totalSupply(tokenId)`.
 */
export function getTokenTotalSupply(managerId: ManagerId, tokenId: Hex): Promise<UInt64String | null> {
  return call(() => NativeDashSdkTokens.getTokenTotalSupply(managerId, tokenId));
}

/**
 * One page of the token's pre-programmed distributions, as JSON text: an
 * array of `{ timestamp, distributions: [{ recipient_id, amount }] }`.
 *
 * iOS: `SDK.getTokenPreProgrammedDistributions(...)`. Android:
 * `tokenQueries.preProgrammedDistributions(...)`.
 */
export function getTokenPreProgrammedDistributions(
  managerId: ManagerId,
  args: GetTokenPreProgrammedDistributionsArgs,
): Promise<string | null> {
  return call(() => NativeDashSdkTokens.getTokenPreProgrammedDistributions(managerId, args));
}

/**
 * The group at `groupContractPosition` of the contract (required power and
 * members), as JSON text. The SDK rejects a `groupContractPosition` above
 * 65535.
 *
 * iOS: `SDK.getGroupInfo(contractId:groupContractPosition:)`. Android:
 * `Sdk.groups.info(contractId, groupContractPosition)`.
 */
export function getGroupInfo(
  managerId: ManagerId,
  contractId: Hex,
  groupContractPosition: number,
): Promise<string | null> {
  return call(() => NativeDashSdkTokens.getGroupInfo(managerId, contractId, groupContractPosition));
}

/**
 * One page of the contract's groups, as JSON text: an array of
 * `{ group_contract_position, required_power, members: [{ id, power }] }`
 * in ascending position.
 *
 * `[]` when the page holds no group.
 *
 * iOS: `SDK.getGroupInfos(...)`. Android: `Sdk.groups.infos(...)`.
 */
export function getGroupInfos(managerId: ManagerId, args: GetGroupInfosArgs): Promise<string | null> {
  return call(() => NativeDashSdkTokens.getGroupInfos(managerId, args));
}

/**
 * The group's actions with the given status, as JSON text.
 *
 * iOS: `SDK.getGroupActions(...)` (status `ACTIVE` or `CLOSED`). Android:
 * `groups.actions(...)` (status 0 or 1).
 */
export function getGroupActions(managerId: ManagerId, args: GetGroupActionsArgs): Promise<string | null> {
  return call(() => NativeDashSdkTokens.getGroupActions(managerId, args));
}

/**
 * The signers of one group action, as JSON text.
 *
 * iOS: `SDK.getGroupActionSigners(...)`. Android: `groups.actionSigners(...)`.
 */
export function getGroupActionSigners(managerId: ManagerId, args: GetGroupActionSignersArgs): Promise<string | null> {
  return call(() => NativeDashSdkTokens.getGroupActionSigners(managerId, args));
}

/**
 * A contract group's owner, admins, name and description, read with a
 * proof. Where the proof shows no such group, Android resolves `null` and
 * iOS rejects (`SDKError.notFound`), as the SDKs do.
 *
 * iOS: `SDK.getContractGroupInfo(contractGroupId:)`. Android:
 * `groups.contractGroupInfo(contractGroupId)`.
 */
export function getContractGroupInfo(managerId: ManagerId, contractGroupId: Hex): Promise<ContractGroupInfo | null> {
  return call(() => NativeDashSdkTokens.getContractGroupInfo(managerId, contractGroupId));
}

// ---------------------------------------------------------------------------
// Batch transactions
// ---------------------------------------------------------------------------

/** Who pays a document item's gas fees (Swift `BatchItem.GasFeesPaidBy`, Kotlin `GasFeesPaidBy`). */
export type BatchGasFeesPaidBy = 'documentOwner' | 'contractOwner' | 'preferContractOwner';

/** The token payment a document item agrees to (`BatchItem.TokenPaymentInfo`, Kotlin `TokenPaymentInfo`). */
export interface BatchTokenPayment {
  tokenContractPosition: number;
  /** The contract of the paying token; omitted or `null` for the document's own contract. */
  paymentTokenContractId?: Hex | null;
  minimumTokenCost?: UInt64String | null;
  maximumTokenCost?: UInt64String | null;
  /** Omitted: the SDKs' default, `documentOwner`. */
  gasFeesPaidBy?: BatchGasFeesPaidBy;
}

/**
 * A group action a token item takes part in (Swift
 * `BatchItem.GroupActionInfo`, Kotlin `GroupActionInfo`): propose a new
 * action of the group at `position` (Rust computes its id), or confirm the
 * action `actionId`.
 */
export type BatchGroupAction =
  | { kind: 'propose'; position: number }
  | { kind: 'confirm'; position: number; actionId: Hex };

/** A token's direct purchase price: one price per token, or a price per token for each tier. */
export type BatchTokenPricing =
  | { kind: 'singlePrice'; price: UInt64String }
  | { kind: 'setPrices'; tiers: TokenPriceTier[] };

/** The document an item other than a create acts on. */
interface BatchDocumentTarget {
  contractId: Hex;
  documentType: string;
  documentId: Hex;
  payment?: BatchTokenPayment | null;
  /** What the signer agrees to pay in action fees; see {@link DocumentActionFeeAgreement}. */
  actionFeeAgreement?: DocumentActionFeeAgreement | null;
}

/** The token an item acts on. */
interface BatchTokenTarget {
  contractId: Hex;
  tokenPosition: number;
}

/**
 * One item of an atomic batch (Swift `BatchItem`, Kotlin
 * `org.dashfoundation.dashsdk.batch.BatchItem`), with the inputs its
 * single-item call takes. Ids are hex; native passes them to the SDKs in
 * their own forms. The contract nonce is never an input: Rust reserves the
 * nonces of a batch as one range. Rust and Platform judge every input.
 *
 * `properties` is the document's properties as JSON object text, which the
 * SDK reads (Swift `BatchJSONValue.object(json:)`, Kotlin
 * `JsonObject`), so that 64-bit integers keep every digit.
 */
export type BatchItem =
  | {
      kind: 'documentCreate';
      contractId: Hex;
      documentType: string;
      properties: string;
      /** 32 bytes that fix the document id; omitted or `null`: Rust draws them at random. */
      entropy?: Hex | null;
      payment?: BatchTokenPayment | null;
      /** The most a contested document pays into the contest it joins. */
      contestFund?: UInt64String | null;
      /** As on the other document items. */
      actionFeeAgreement?: DocumentActionFeeAgreement | null;
    }
  | ({ kind: 'documentReplace'; properties: string } & BatchDocumentTarget)
  | ({ kind: 'documentDelete' } & BatchDocumentTarget)
  | ({ kind: 'documentTransfer'; recipientId: IdentityId } & BatchDocumentTarget)
  | ({ kind: 'documentUpdatePrice'; price: UInt64String } & BatchDocumentTarget)
  | ({ kind: 'documentPurchase'; price: UInt64String } & BatchDocumentTarget)
  | ({
      kind: 'tokenMint';
      amount: UInt64String;
      /** Omitted or `null`: the signer, or the token's new-tokens destination. */
      recipientId?: IdentityId | null;
      publicNote?: string | null;
      group?: BatchGroupAction | null;
    } & BatchTokenTarget)
  | ({
      kind: 'tokenBurn';
      amount: UInt64String;
      publicNote?: string | null;
      group?: BatchGroupAction | null;
    } & BatchTokenTarget)
  | ({
      kind: 'tokenTransfer';
      amount: UInt64String;
      recipientId: IdentityId;
      publicNote?: string | null;
    } & BatchTokenTarget)
  | ({
      kind: 'tokenFreeze' | 'tokenUnfreeze' | 'tokenDestroyFrozenFunds';
      /** The identity whose balance is frozen, unfrozen or destroyed (the SDKs' `identityId`). */
      frozenIdentityId: IdentityId;
      publicNote?: string | null;
      group?: BatchGroupAction | null;
    } & BatchTokenTarget)
  | ({
      kind: 'tokenClaim';
      distribution: TokenDistributionType;
      publicNote?: string | null;
    } & BatchTokenTarget)
  | ({
      kind: 'tokenEmergencyAction';
      action: 'pause' | 'resume';
      publicNote?: string | null;
      group?: BatchGroupAction | null;
    } & BatchTokenTarget)
  | ({
      kind: 'tokenSetPrice';
      /** Required; `null` stops direct purchases. */
      pricing: BatchTokenPricing | null;
      publicNote?: string | null;
      group?: BatchGroupAction | null;
    } & BatchTokenTarget)
  | ({
      kind: 'tokenDirectPurchase';
      amount: UInt64String;
      /** The most the buyer pays in total, in credits. */
      totalAgreedPrice: UInt64String;
    } & BatchTokenTarget);

/** Arguments of {@link executeBatch}. */
export interface ExecuteBatchArgs {
  /** The signing identity, held by the wallet the call names. */
  identityId: IdentityId;
  /** The batch, in wire order: all of it goes to Rust as one list. */
  items: BatchItem[];
  /** The fee increase for the whole batch. Omitted: the SDKs' default, 0. */
  userFeeIncrease?: number;
}

/** Whether a group action is still collecting signatures. */
export type BatchGroupActionStatus = { type: 'active' } | { type: 'closed' } | BatchOtherValue;

/**
 * The kind of an item result (`BatchItemKind`): the typed kinds by name, or
 * a kind this SDK version does not model. A batch result can name kinds an
 * item list cannot (an index-only delete, the pool kinds).
 */
export type BatchItemKind =
  | {
      type:
        | 'documentCreate'
        | 'documentReplace'
        | 'documentDelete'
        | 'documentTransfer'
        | 'documentUpdatePrice'
        | 'documentPurchase'
        | 'documentIndexOnlyDelete'
        | 'documentErase'
        | 'tokenBurn'
        | 'tokenMint'
        | 'tokenTransfer'
        | 'tokenFreeze'
        | 'tokenUnfreeze'
        | 'tokenDestroyFrozenFunds'
        | 'tokenClaim'
        | 'tokenEmergencyAction'
        | 'tokenConfigUpdate'
        | 'tokenDirectPurchase'
        | 'tokenSetPriceForDirectPurchase'
        | 'tokenShield'
        | 'tokenUnshield'
        | 'tokenShieldedTransfer'
        | 'tokenMintToPool'
        | 'tokenBurnFromPool'
        | 'tokenClaimToPool'
        | 'tokenDirectPurchaseToPool';
    }
  | BatchOtherValue;

/** What an entry's key is, in domain terms (`StateKey`). Ids are hex. */
export type BatchStateKey =
  | { type: 'document'; contractId: Hex; documentType: string; documentId: Hex; contested: boolean }
  /** An `indexOnly` document's index entry: its path segments and key, hex. */
  | { type: 'indexOnly'; contractId: Hex; documentType: string; path: Hex[]; key: Hex }
  | { type: 'tokenBalance'; tokenId: Hex; identityId: IdentityId }
  | { type: 'tokenInfo'; tokenId: Hex; identityId: IdentityId }
  | { type: 'tokenHistoryDocument'; tokenId: Hex; documentType: string; documentId: Hex }
  | { type: 'tokenDirectPurchasePrice'; tokenId: Hex }
  | { type: 'tokenPoolNullifier'; tokenId: Hex; nullifier: Hex }
  | { type: 'tokenPoolState'; tokenId: Hex }
  | {
      type: 'groupActionSigner';
      contractId: Hex;
      groupPosition: number;
      actionId: Hex;
      status: BatchGroupActionStatus;
      signerId: IdentityId;
    }
  | { type: 'groupActionStatus'; contractId: Hex; groupPosition: number; actionId: Hex }
  | { type: 'identityCreditBalance'; identityId: IdentityId }
  | { type: 'identityRevision'; identityId: IdentityId }
  /** A Platform address in its storage form: the type byte, then the hash, hex. */
  | { type: 'addressBalance'; address: Hex }
  /** A nullifier of the shielded credit pool: present once its note is spent. */
  | { type: 'creditPoolNullifier'; nullifier: Hex }
  | BatchOtherValue;

/** A token's direct purchase price as the proof shows it. */
export type BatchPricingSchedule =
  | { type: 'singlePrice'; price: UInt64String }
  | { type: 'setPrices'; tiers: TokenPriceTier[] }
  | BatchOtherValue;

/** A value read from the proof (`StateValue`). */
export type BatchStateValue =
  /** A document, as the SDK's JSON text. */
  | { type: 'document'; json: string }
  | { type: 'credits'; credits: UInt64String }
  | { type: 'tokenAmount'; amount: UInt64String }
  | { type: 'tokenInfo'; frozen: boolean }
  | { type: 'tokenPricingSchedule'; pricing: BatchPricingSchedule }
  /** A group member's power, and the group's total when the proof authenticates it. */
  | { type: 'groupSignerPower'; memberPower: number; totalPower: number | null }
  | { type: 'groupActionStatus'; status: BatchGroupActionStatus }
  | { type: 'rawBytes'; bytes: Hex }
  | { type: 'revision'; revision: UInt64String }
  /** What a Platform address holds: the nonce of its last spend and its credits. */
  | { type: 'addressFunds'; nonce: number; balance: UInt64String }
  | BatchOtherValue;

/** What the proof shows at an entry's key (`EntryState`). */
export type BatchEntryState =
  | { type: 'value'; value: BatchStateValue }
  | { type: 'absent' }
  /** The key stores a commitment: the stored one, and whether it equals the item's own. */
  | { type: 'commitment'; stored: Hex; matchesItem: boolean }
  | BatchOtherValue;

/** One key the merged proof names, and what it shows there. */
export interface BatchStateEntry {
  key: BatchStateKey;
  state: BatchEntryState;
}

/** The final state the proof shows for one item. */
export interface BatchItemResult {
  /** The item's position in the batch as signed. */
  itemIndex: number;
  kind: BatchItemKind;
  entries: BatchStateEntry[];
}

/**
 * The response metadata of a proof. The quorum signature binds its height,
 * time, protocol version, Core chain locked height and chain id; `epoch` is
 * reported by the node and is not covered by it.
 */
export interface BatchResponseMetadata {
  /** The height the final state speaks for. */
  height: UInt64String;
  coreChainLockedHeight: number;
  epoch: number;
  timeMs: UInt64String;
  protocolVersion: number;
  chainId: string;
}

/**
 * An identity's balance and revision at the block before, as the state
 * before a credit transfer, a top-up or a credit withdrawal holds them;
 * `null` when the identity had no balance yet, or the kind does not read its
 * revision.
 */
export interface BatchIdentityStateBeforeBlock {
  identityId: IdentityId;
  balance: UInt64String | null;
  revision: UInt64String | null;
}

/**
 * What the node's answer says of the state the transition's keys held at
 * the block before the one the outcome's `metadata` names
 * (`StateBeforeBlockVerification`). The native SDK verified it; a missing or
 * unread before side is an ordinary result.
 *
 * - `notInResponse`: the node did not prove it (the wait reached the node
 *   after the block was finalized, the node was at its limits, it was not
 *   asked for, or the protocol version is before 16).
 * - `notReadable`: the answer carried a proof the native SDK has no reader
 *   for; nothing of it was verified.
 * - `verified`: a batch of document and token items, in the shape of the
 *   batch outcome's final state.
 * - `verifiedBalanceTransfer`: a credit transfer between two identities.
 * - `verifiedIdentity`: a top-up or a credit withdrawal of an identity.
 * - `verifiedEntries`: every other kind read, one entry per key the proof
 *   names.
 *
 * Each verified shape is verified against its own block's quorum
 * signature; its `metadata` is of that block, whose height is one below the
 * outcome's.
 */
export type BatchStateBeforeBlock =
  | { type: 'notInResponse' }
  | { type: 'notReadable' }
  | {
      type: 'verified';
      items: BatchItemResult[];
      batchEntries: BatchStateEntry[];
      ownerBalance: UInt64String | null;
      metadata: BatchResponseMetadata;
    }
  | {
      type: 'verifiedBalanceTransfer';
      sender: BatchIdentityStateBeforeBlock;
      recipient: BatchIdentityStateBeforeBlock;
      ownerBalance: UInt64String | null;
      metadata: BatchResponseMetadata;
    }
  | {
      type: 'verifiedIdentity';
      identity: BatchIdentityStateBeforeBlock;
      ownerBalance: UInt64String | null;
      metadata: BatchResponseMetadata;
    }
  | {
      type: 'verifiedEntries';
      entries: BatchStateEntry[];
      ownerBalance: UInt64String | null;
      metadata: BatchResponseMetadata;
    }
  | BatchOtherValue;

/**
 * The evidence of a typed write's wait (`WaitEvidence`): what the native SDK
 * established beside the value the write returns. The proofs and the receipt
 * are verified; the metadata's `epoch` is reported by the node and is not
 * covered by the quorum signature. A vote's `...WithWaitResult` form resolves
 * with it in a {@link WaitEvidenceResult}, and a wallet write's waited step
 * holds it.
 */
export interface WaitEvidence {
  /** What the proof of the write's value establishes. */
  guarantee: { type: 'executionProved' } | { type: 'affectedState' } | BatchOtherValue;
  /** The proof binds the execution, or a verified receipt reports code 0. */
  executionProved: boolean;
  /** The owner's credit balance at `metadata`'s block, when the proof carries it. */
  ownerBalance: UInt64String | null;
  /** The block the proof of the write's value authenticates. */
  metadata: BatchResponseMetadata;
  /** The receipt of the block holding the transition, `null` when the node sent none. */
  receipt: BatchReceipt | null;
  /** What the transition's keys held at the block before `metadata`'s. */
  stateBeforeBlock: BatchStateBeforeBlock;
}

/**
 * Why a successful step of a wallet write holds no result of a wait, as Rust
 * gives it (`platform_wallet::AbsentWait`; Swift `WalletWriteAbsentWait`,
 * Kotlin `AbsentWait`). The writes named below are the ones this package has
 * a `...WithWaitResult` form for. The wallet gives these reasons to more
 * writes, which the Swift and Kotlin SDKs document.
 *
 * - `earlierResultAdopted`: an earlier call sent the step's transition. This
 *   call found its result with a proved read and took it over: it sent
 *   nothing and waited for nothing. These writes give it today: a resumed
 *   registration (`resumeIdentityWithAssetLock` and
 *   `reclaimInvitationAsNewIdentity`, when an earlier attempt with the same
 *   lock registered the identity), a DPNS registration for its
 *   `dpns_preorder` step (`registerDpnsNameWithWaitResult`, when it revealed
 *   a pending preorder an earlier registration left), and a wallet drain or
 *   a resume of a drain's lock for its `shield_from_asset_lock` step
 *   (`shieldedFundFromWalletDrainWithWaitResult`,
 *   `shieldedResumeFundFromAssetLockWithWaitResult`, when Platform proved the
 *   drain's lock consumed by an earlier attempt before anything was priced,
 *   proved or sent). A DashPay send or accept gives it for its
 *   `dashpay_contact_request` step when a proved read of the same call
 *   returned the very request (the same sender, recipient, account reference
 *   and kind) and the call took it over: `sendContactRequestWithWaitResult`,
 *   `sendContactRequestFromQrWithWaitResult`,
 *   `acceptPublicContactRequestWithWaitResult`, and of the writes paid from
 *   the shielded pool `sendPrivateContactRequestWithWaitResult`,
 *   `acceptPrivateContactRequestWithWaitResult` and
 *   `acceptContactRequestThroughKeyExchangeWithWaitResult`; the read shows a
 *   `contactRequest` document on Platform, not which transition created it.
 *   An invitation claim (`claimInvitationWithWaitResult`) gives it for its
 *   `identity_create` step when Platform refused this call's one submission
 *   because the voucher is spent and a proved read found, at the
 *   invitation's id, an identity carrying exactly the keys submitted. A
 *   resumed top-up never does: the wallet refuses a lock that was already
 *   used.
 * - `provedByLaterRead`: this call sent the transition and its wait returned
 *   no verified result (it failed, or the node that refused the transition
 *   was not waited on), and a proved read made afterwards pins this call's
 *   own transition: a proved block holds exactly the transition this call
 *   sent, with result code 0. It executed, and no other transition can be
 *   meant. These writes give it today: a credit transfer, between identities
 *   (`transferCreditsWithWaitResult`) or to Platform addresses
 *   (`transferCreditsToAddressesWithWaitResult`), whose only later-read reason
 *   it is, a credit withdrawal (`withdrawCreditsWithWaitResult`), a shield
 *   from an identity (`shieldFromIdentityWithWaitResult`), and an identity
 *   registration paid by an asset lock
 *   (`registerIdentityWithFundingWithWaitResult`,
 *   `resumeIdentityWithAssetLockWithWaitResult`,
 *   `reclaimInvitationAsNewIdentityWithWaitResult`).
 * - `effectProvedByLaterRead`: this call sent the transition and its wait
 *   returned no verified result, and proved reads made afterwards show the
 *   state the transition writes. They cannot tell this call's transition
 *   from another that writes the same state, such as another device with
 *   the same seed or an earlier attempt: the effect is proved, which
 *   transition caused it is not. These writes give it today, each with what
 *   its read shows:
 *   - a credit withdrawal: the nonce it signed is used, and Platform stores a
 *     withdrawal document with its amount and script;
 *   - a shield from an identity: the nonce it signed is used, and the pool
 *     records the nullifiers of its bundle as spent;
 *   - an identity registration paid by an asset lock: an identity at the
 *     lock's id holds a key this call signed, which another registration the
 *     same lock paid for would leave as well; and, for a resume or reclaim
 *     that signed an open registration again, a proved block too, which can
 *     hold an attempt an earlier call sent;
 *   - an identity create from the shielded pool
 *     (`shieldedIdentityCreateFromPoolWithWaitResult`, whose only later-read
 *     reason it is): an identity at the id the create derives holds every
 *     submitted key; another device with the same seed spending the same
 *     notes for the same keys makes the same identity;
 *   - a wallet drain or a resume of a drain's lock
 *     (`shieldedFundFromWalletDrainWithWaitResult`,
 *     `shieldedResumeFundFromAssetLockWithWaitResult`): a node refused this
 *     call's submission as spending a lock that is already consumed, and a
 *     proved read showed the lock consumed, by this submission or by an
 *     earlier attempt's;
 *   - an invitation claim the wallet adopted after a submission of this call
 *     whose result is not known (`claimInvitationWithWaitResult`): Platform
 *     refused a later submission because the voucher is spent, and a proved
 *     read found an identity carrying exactly the submitted keys at the
 *     invitation's id, which an earlier call's claim leaves as well.
 * - `other`: a reason this version of the SDK does not know, passed on as it
 *   came (see {@link BatchOtherValue}).
 *
 * Every other write with a `...WithWaitResult` form gives `waited` steps
 * only today. The exceptions are those named above: the `dpns_preorder` step
 * of a DPNS registration that revealed an earlier preorder, the identity
 * registrations paid by an asset lock, the credit transfers and withdrawal,
 * the shield from an identity, the identity create from the shielded pool, a
 * wallet drain or a resume of a drain's lock, the DashPay sends and accepts
 * that took a request over, and the invitation claim. A later version of the
 * wallet may give any step a reason, so a host handles `absent` for every
 * step.
 */
export type WalletWriteAbsentWait =
  | { type: 'earlierResultAdopted' }
  | { type: 'provedByLaterRead' }
  | { type: 'effectProvedByLaterRead' }
  | BatchOtherValue;

/**
 * What a wallet write's call knows of the wait for one of its state
 * transitions (Rust's `platform_wallet::StepWait`): `waited`, with what the
 * wait established, or `absent`, with why this call holds no result of a
 * wait for it. Either way the step succeeded.
 */
export type WalletWriteStepWait =
  | { kind: 'waited'; evidence: WaitEvidence }
  | { kind: 'absent'; reason: WalletWriteAbsentWait };

/** One state transition of a wallet write and what the call knows of the wait for it. */
export interface WalletWriteStepEvidence {
  /**
   * Which of the write's transitions this is, by the name Rust writes for it
   * (`platform_wallet::WriteStep::name`), passed on as written, also when
   * this version does not know it. The writes with a `...WithWaitResult`
   * form name:
   *
   * - identity credits: `identity_create`, `identity_create_from_addresses`,
   *   `identity_top_up`, `identity_top_up_from_addresses`,
   *   `identity_credit_transfer`, `identity_credit_transfer_to_addresses`,
   *   `identity_credit_withdrawal`;
   * - documents: `document_create`, `document_replace`, `document_delete`,
   *   `document_erase`, `document_transfer`, `document_set_price`,
   *   `document_purchase`;
   * - tokens: `token_transfer`, `token_mint`, `token_burn`, `token_freeze`,
   *   `token_unfreeze`, `token_destroy_frozen_funds`, `token_pause`,
   *   `token_resume`, `token_claim`, `token_set_price` (one price and price
   *   tiers), `token_direct_purchase`, `token_config_update`;
   * - contracts: `data_contract_create`, `data_contract_update`,
   *   `contract_fee_claim`;
   * - identity keys: `identity_update`, `identity_key_limits_update`;
   * - DPNS: `dpns_expiring_preorder_delete`, `dpns_preorder`, `dpns_domain`
   *   (a registration, up to three steps), `dpns_name_delete`,
   *   `dpns_name_tombstone` (a give-up); a name's sale, delist, transfer and
   *   purchase are document writes and name `document_set_price`,
   *   `document_transfer` or `document_purchase`;
   * - proposals: `document_create` (a proposal or a choice entered),
   *   `document_replace` (an edit);
   * - moderation: `contract_user_moderation`, for all six moderation writes;
   * - masternodes: `masternode_vote`, `identity_credit_withdrawal` (both
   *   withdrawals);
   * - fee shares: `fee_share_transfer`, `fee_share_offer`,
   *   `fee_share_offer_withdrawal`, `fee_share_purchase`;
   * - shielded: `shielded_transfer` (a tip too), `unshield`,
   *   `shielded_withdrawal`, `identity_top_up_from_shielded_pool`,
   *   `identity_create_from_shielded_pool`, `shield_from_identity`;
   * - asset-lock shielded writes: `shield_from_asset_lock` (a funding from an
   *   asset lock, its resume and a wallet drain, one step each; a seed pool
   *   run, one step per batch);
   * - token pools: `token_shielded_transfer_with_shielded_fee`,
   *   `token_unshield_with_shielded_fee` and
   *   `token_purchase_from_shielded_pool` (paid from the credit pool),
   *   `token_shielded_transfer`, `token_unshield`, `token_burn_from_pool`,
   *   `token_shield`, `token_direct_purchase_to_pool` and `token_mint_to_pool`
   *   (signed by an identity);
   * - Platform addresses: `address_funding_from_asset_lock` (a funding and its
   *   resume);
   * - DashPay: `dashpay_contact_request` (a public request or reply, and one a
   *   send or accept took over), `dashpay_contact_info_create`,
   *   `dashpay_contact_info_replace`, `dashpay_profile_create`,
   *   `dashpay_profile_replace`, `identity_create` (an invitation claim);
   *   paid from the shielded pool: `dashpay_private_contact_request` (a private
   *   request or reply), `dashpay_key_exchange_contact_request` (a request
   *   through a key exchange or its accept, with the key exchange where the
   *   request starts one: one step) and `private_document_create` (a private
   *   document entry).
   *
   * Find a step by this name, never by its position in `steps`: a write may
   * send more than one transition, and how many can differ between calls (a
   * DPNS registration sends the expiring-preorder delete only when it had
   * one to delete). The step names within one write usually differ. A seed
   * pool run (`seedShieldedPoolNotesWithWaitResult`) is the exception: every
   * batch is a `shield_from_asset_lock` step, in the order the batches were
   * sent, so read its whole list; a lookup by name finds the first batch
   * only. The wallet names more steps than these, for writes this package has
   * no such form of yet.
   */
  step: string;
  wait: WalletWriteStepWait;
}

/**
 * The evidence of a wallet write's waits, or why the call hands out none
 * (Swift `Result<WalletWriteEvidence, WalletWriteEvidenceError>`, Kotlin
 * `WalletWriteEvidenceResult`). It never fails the write: a write whose
 * evidence could not be read still resolves, with its value.
 *
 * - `available`: one entry per state transition the write is made of, in
 *   the order they were sent. Rust verified the proofs and the receipts and
 *   gave every reason; nothing was read from the network again to fill it
 *   in. An empty `steps` is evidence, not missing evidence: this call holds
 *   no result of a wait. It never says that nothing was sent; the write's
 *   value decides whether to make it again. These writes give it today: an
 *   erase that submitted nothing (`eraseDocumentWithWaitResult`), a seed
 *   pool run that found the pool at its target
 *   (`seedShieldedPoolNotesWithWaitResult`), a contact info save that
 *   published nothing (`setContactInfoWithWaitResult`), and a DashPay send
 *   or accept whose request or reply the wallet tracked already (the public
 *   and private sends and accepts, the sends through a key exchange and
 *   their accept). The erase, the seed run and the contact info save are
 *   the writes where empty steps do mean that nothing was sent; a private
 *   document entry never has empty steps.
 * - `notWritten`: the call succeeded and wrote no evidence. Rust writes it
 *   for every successful write, so this is a bug on the Rust side.
 * - `unreadable`: the call succeeded and wrote evidence this version of the
 *   SDK cannot read, or the native module could not convert what the SDK
 *   read; `reason` says what did not read, for people (its text differs
 *   between the platforms).
 *
 * This shape for missing or unreadable evidence is the rule for every wallet
 * write: the value always comes back, with the evidence or the reason there
 * is none (decision D-100 = A).
 */
export type WalletWriteEvidenceResult =
  | { kind: 'available'; steps: WalletWriteStepEvidence[] }
  | { kind: 'notWritten' }
  | { kind: 'unreadable'; reason: string };

/**
 * A wallet write's value with the evidence of its waits (Rust's
 * `platform_wallet::Written`; Swift and Kotlin `WalletWriteResult`), what a
 * wallet `...WithWaitResult` call returns when its plain form returns a
 * value. One whose plain form returns nothing returns the
 * {@link WalletWriteEvidenceResult} alone.
 *
 * A returned result means the write succeeded: `value` is what the plain form
 * returns, whatever `evidence` says. For a token pool write that means
 * submitted with its wait back, not executed: the wallet keeps it pending
 * until a shielded sync settles it, and its step's `executionProved` says
 * whether a verified receipt showed it executed. A rejection is the plain
 * form's, and by itself does not mean that nothing was sent: read its
 * `delivery` (`maybeSent`: never make the write again), `heldAssetLock`
 * (resume from that lock, listed by `trackedAssetLocks`, instead of paying
 * again) and `retryable` (see `DashSdkError`) first. The wallet keeps a credit
 * transfer, a withdrawal or a credit shield whose outcome is not known as a
 * pending operation: read `pendingOperations`. On Android a panic in the native code of one of these writes,
 * plain form and twin alike, rejects too, with `delivery: 'maybeSent'`; the
 * iOS library is built to abort on a panic, which ends the app.
 */
export interface WalletWriteResult<T> {
  value: T;
  evidence: WalletWriteEvidenceResult;
}

/**
 * The evidence of a typed write's wait, or why the call hands out none (Swift
 * `Result<WaitEvidence, WaitEvidenceError>`, Kotlin `WaitEvidenceResult`).
 * The three votes signed with a stored voting key resolve with it
 * (`castDecisionProposalVoteWithWaitResult`,
 * `castMultipleChoiceProposalVoteWithWaitResult`,
 * `castContestedResourceVoteWithWaitResult`): a vote returns no value, so
 * this is the whole result.
 *
 * - `available`: the vote's one wait, as Rust verified it.
 * - `notWritten` and `unreadable`: the two reasons of a wallet write's
 *   {@link WalletWriteEvidenceResult}, which mean the same here. `notWritten`:
 *   the call succeeded and wrote no evidence, a bug on the Rust side, which
 *   logs it. `unreadable`: the call succeeded and wrote evidence this version
 *   of the SDK cannot read, or the native module could not convert what the
 *   SDK read; `reason` says what did not read, for people (its text differs
 *   between the platforms).
 *
 * A resolved promise means the vote went through, whatever this holds: a
 * missing or unreadable evidence never rejects it, and is no reason to vote
 * again (decision D-100 = A). A rejection is the plain form's.
 */
export type WaitEvidenceResult =
  | { kind: 'available'; evidence: WaitEvidence }
  | Exclude<WalletWriteEvidenceResult, { kind: 'available' }>;

/**
 * The verified outcome of an executed batch (`BatchResult`), in two parts
 * that are never folded into one: the final state the merged proof shows at
 * `metadata.height` (one result per item in wire order, the batch's own
 * entries, the proof's guarantee and the signer's balance), which by itself
 * does not show that this batch executed; and the `receipt` that proves the
 * block holding it and its result code, `null` when the answer carried none.
 * Beside them, `stateBeforeBlock` holds what the same keys held at the block
 * before, when the node proved it.
 */
export interface BatchResult {
  items: BatchItemResult[];
  /** Keys of the batch as a whole (the signer's credit balance). */
  batchEntries: BatchStateEntry[];
  /** What the state proof establishes: a batch's merged proof gives `affectedState`. */
  guarantee: { type: 'executionProved' } | { type: 'affectedState' } | BatchOtherValue;
  /** The signer's credit balance the proof shows. */
  ownerBalance: UInt64String | null;
  metadata: BatchResponseMetadata;
  receipt: BatchReceipt | null;
  /**
   * The wallet's record of the batch. Both SDKs return one from the wallet
   * call; `null` only where the SDK's result has none.
   */
  intent: BatchIntent | null;
  /** What the batch's keys held at the block before `metadata.height`, when the node proved it. */
  stateBeforeBlock: BatchStateBeforeBlock;
}

/**
 * What {@link executeBatch} resolves with: the batch's {@link BatchResult}, or
 * why the call hands out none (Swift `Result<BatchResult, WaitEvidenceError>`,
 * Kotlin `BatchOutcome`).
 *
 * - `available`: the batch's `result`, as Rust verified it.
 * - `notWritten` and `unreadable`: the two reasons of a wallet write's
 *   {@link WalletWriteEvidenceResult}, here for the outcome of the batch: the
 *   call wrote none, or this version of the SDK or the native module could not
 *   read it (`reason` is for people). Both are a fault in this package, in its
 *   native SDKs or in Rust, not of the batch.
 *
 * A resolved promise means that the batch was sent, that its wait came back,
 * and that nothing refused it, whatever this holds: never sign its items
 * again (decision D-100 = A). Only `result.receipt` proves execution, so a
 * batch without a readable outcome may still be unresolved:
 * {@link listPendingBatches} shows whether the wallet still holds it.
 */
export type BatchOutcome =
  | { kind: 'available'; result: BatchResult }
  | Exclude<WalletWriteEvidenceResult, { kind: 'available' }>;

/**
 * Signs, sends and waits for one atomic batch of document and token items,
 * signed by `args.identityId`, an identity the wallet holds. All items go to
 * Rust as one list, in order, in one call: the wallet chooses the signing
 * key, reserves the nonces, checks the balance floor, signs once, sends,
 * verifies the outcome and keeps a record of the batch until a proof
 * resolves it. The batch executes all or nothing.
 *
 * **PV16 can execute 2 to 10 items.** A signed batch can succeed or incur
 * a paid refusal that rolls back item writes but still consumes fees and
 * nonces. PV1–15 allow just one item, below this API's minimum.
 *
 * Rust checks the following before signing or sending. These refusals set
 * `batchMayStillExecute` to `false` and `batchIntent` to `null`.
 *
 * - no item at all, or more than 64: the parser's refusal ("a batch takes at
 *   least one item", or the item limit), before any other check;
 * - one item: Rust's "a batch takes at least 2 items; send one item with its
 *   own call" (wallet code 2 on Android; `null` on iOS);
 * - two or more items, on a wallet without a durable pending-batch store
 *   (below): Rust's "Signing a batch needs a durable pending-batch store ..."
 *   (wallet code 110 on Android; `null` on iOS);
 * - more items than the SDK's current protocol version allows, with the
 *   store available: `consensusCode` 10412
 *   (`MaxDocumentsTransitionsExceededError`, kind `basic`), checked before
 *   any contract or document is fetched (wallet code 6 on Android; `null`
 *   on iOS).
 *
 * On iOS the codes are `null` because the Swift SDK's `BatchError` keeps no
 * Rust code (see below). Rust checks the item count.
 *
 * **The wallet needs a durable pending-batch store**, where it keeps a
 * signed batch until a proof resolves it. It is the shielded store the
 * manager opens: call `configureShielded` once per manager, in every
 * process (the stored batches outlive a restart, the open store does not),
 * before `loadWallets`. Every wallet of the manager then has the store,
 * whether it was created or loaded before or after that call, with no
 * `bindShielded` and no seed. A wallet that later binds its shielded
 * account keeps its batches in the same store. Rust can also attach a store
 * directly, in any build, but neither SDK exposes that, so on both
 * platforms `configureShielded` is the only way. While the wallet has no
 * store available it signs nothing and the call rejects as above.
 *
 * It resolves with a {@link BatchOutcome} for every batch that went through:
 * its result, or why that could not be read. It rejects only when the call
 * failed.
 *
 * **A batch that may still execute must never be signed again**, its items
 * neither together nor one by one. A failure rejects with the signed batch
 * in `DashSdkError.batchIntent` (when the SDK read one) and the SDK's
 * verdict in `batchMayStillExecute`; while that is `true`, list the batch
 * with {@link listPendingBatches} and settle it with
 * {@link resolvePendingBatch}, never by signing it again. A `null`
 * `batchIntent` does not show that nothing was signed. A rejection with
 * `batchMayStillExecute` `null` is not a batch error (for example an id that
 * is not hex, refused before the call); after the call started, such an
 * error does not show that nothing was sent either (the Kotlin SDK says any
 * failure during or after submission may mean the batch was sent): read the
 * pending batches before signing anything again.
 *
 * On iOS a batch error other than a failed resolution has no Rust result
 * code and no `delivery` (the Swift SDK's `BatchError` keeps neither), and
 * a refusal's `consensusCode` and `consensusKind` are the node's unproved
 * hint (`BatchRefusal.hint`; `consensusKind` is `null` when the node gave no
 * family the Swift SDK names). On Android the generic fields are those of
 * the SDK error the batch error wraps (`BatchException.underlying`).
 *
 * iOS: `ManagedPlatformWallet.executeBatch(_:identityId:userFeeIncrease:signer:)`
 * with the manager's `KeychainSigner`. Android:
 * `PlatformWalletManager.executeBatch(walletId, identityId, items, userFeeIncrease)`.
 */
export function executeBatch(managerId: ManagerId, walletId: WalletId, args: ExecuteBatchArgs): Promise<BatchOutcome> {
  return call(() => {
    // An item's `null` pricing stops direct purchases: name it so iOS sees it.
    const sent = withNullFieldsInEach(args, 'items');
    return NativeDashSdkTokens.executeBatch(managerId, walletId, sent);
  }) as Promise<BatchOutcome>;
}

/**
 * The batches `identityId` signed that no proof has resolved yet, oldest
 * first, read from the wallet's durable store, also after a restart. Every
 * listed batch may still execute: its nonces stay reserved, and its items
 * must never be signed again until {@link resolvePendingBatch} settles it.
 * Reading the list signs and sends nothing. Read it before signing a new
 * batch, as the reference apps do.
 *
 * It reads the wallet's durable pending-batch store, which the wallet has
 * once `configureShielded` has run on its manager, in every process, with
 * no `bindShielded` (see {@link executeBatch}).
 * Without it the call rejects with wallet code 110
 * (`PendingBatchStoreUnavailable`) on both platforms. After a restart, a
 * PV16 batch signed before shutdown can still appear here with the same
 * intent until a proof resolves it.
 *
 * iOS: `ManagedPlatformWallet.listPendingBatches(identityId:)`. Android:
 * `PlatformWalletManager.listPendingBatches(walletId, identityId)`.
 */
export function listPendingBatches(
  managerId: ManagerId,
  walletId: WalletId,
  identityId: IdentityId,
): Promise<BatchIntent[]> {
  return call(() => NativeDashSdkTokens.listPendingBatches(managerId, walletId, identityId)) as Promise<
    BatchIntent[]
  >;
}

/**
 * Reconciles one stored batch by proof, without signing or sending
 * anything. Call it only after the call that submitted the batch has
 * returned. The returned record's `state` says what was proved: `included`
 * (with the receipt), `firstNonceConsumed`, or `unresolved`, when nothing
 * was proved yet: the batch may still execute, so resolve it again later and
 * **never sign it again**. A resolved record leaves the store, so it is no
 * longer listed.
 *
 * A failure rejects with `batchMayStillExecute` (Rust classes every failed
 * resolution as possibly sent: a missing record does not establish that the
 * batch did not execute) and the stored record in `batchIntent` when Rust
 * returned it.
 *
 * It needs the same durable pending-batch store as {@link listPendingBatches}
 * (`configureShielded` on the manager first, in every process, and no
 * `bindShielded`). Without it the call rejects with wallet code 110
 * (`PendingBatchStoreUnavailable`) on both platforms, and with
 * `batchMayStillExecute` `true` like every failed resolution.
 *
 * iOS: `ManagedPlatformWallet.resolvePendingBatch(identityId:intentId:)`.
 * Android: `PlatformWalletManager.resolvePendingBatch(walletId, identityId, intentId)`.
 */
export function resolvePendingBatch(
  managerId: ManagerId,
  walletId: WalletId,
  identityId: IdentityId,
  intentId: Hex,
): Promise<BatchIntent> {
  return call(() => NativeDashSdkTokens.resolvePendingBatch(managerId, walletId, identityId, intentId)) as Promise<
    BatchIntent
  >;
}
