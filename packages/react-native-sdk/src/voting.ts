/**
 * Voting: masternode votes on contested DPNS names, decision proposals and
 * multiple choice proposals, emergency switches, loading a masternode or
 * evonode identity with its voting key, and the voting queries (the voting
 * screens of the reference apps' Identities tab and Settings > Platform
 * queries).
 *
 * This area's calls go here, over the native module `DashSdkVoting`
 * (`NativeDashSdkVoting.ts`), with its public types; `index.ts` re-exports
 * this file. See "Package layout" in the README for the checklist of a new
 * call.
 *
 * **Ids in this area.** Both SDKs name proposals, choices, contracts and the
 * identities of votes and queries by their base58 string ({@link Base58Id}),
 * so these calls take and return base58 for them; native decodes a base58 id
 * where an SDK takes the 32 bytes (the proposal id of an edit, a description
 * document's ids). Two kinds of id stay hex, as everywhere in this package:
 * the wallet and the identity that sign a wallet write (`walletId`,
 * `ownerIdentityId`), and every masternode value: the pro_tx_hash (32 bytes,
 * **wire order**, the reverse of the hex Core displays), the voting address
 * (20 bytes) and the identity ids of {@link MasternodeVoter} and
 * {@link StoredMasternodeVoter}.
 *
 * **Who votes.** Masternode votes are signed with a masternode's voting key.
 * These calls sign only with a key the SDK stores ({@link MasternodeVoter}),
 * or with the wallet's own HD voting key
 * ({@link castMasternodeContestedResourceVote}). The SDKs' overloads that take
 * a typed voting private key are not exposed: both reference apps offer them
 * only in debug builds.
 *
 * **Stored-key votes.** Store the masternode's identity with its voting key
 * once ({@link loadAndStoreMasternodeIdentity}), then vote with
 * `{ identityId, proTxHash }` on both platforms; the host writes no rows of
 * its own. The Swift SDK reads the key from the Keychain by identity id; the
 * Kotlin SDK signs with the key the identity's Room `identities` row names on
 * the manager's network, the row {@link loadAndStoreMasternodeIdentity}
 * stores. On Android {@link storeMasternodeKey} stores a voting key only for
 * an identity whose row is stored there, and rejects otherwise.
 */
import NativeDashSdkVoting from './NativeDashSdkVoting';
import { call } from './internal/call';
import type { Credits, Hex, IdentityId, ManagerId, UInt64String, WalletId } from './types';
import type { WaitEvidenceResult, WalletWriteResult } from './tokens';

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

/**
 * A Platform identifier as the SDKs write it for votes and proposals: base58,
 * for example `"GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec"`.
 */
export type Base58Id = string;

/**
 * Where one emergency switch stands. Every value is the SDK's: `paused` and
 * `off` are decided in Rust at the time of the block that answered
 * ({@link EmergencySwitchSnapshot.blockTimeMs}), never against the device
 * clock.
 */
export interface EmergencySwitchStatus {
  /** The switch's camelCase name, for example `"stopTransfersToCore"`. */
  emergencySwitch: string;
  id: number;
  /** How many evonodes had flipped it when its status was last advanced. */
  flippedEvonodes: number;
  /** How many evonodes there were then. */
  totalEvonodes: number;
  /** How many pause tiers are spent. */
  pauseTiersFired: number;
  /** The end of the last pause, milliseconds since the Unix epoch; `null` when never paused. */
  pausedUntilMs: UInt64String | null;
  /** Whether the feature is paused at the block that answered; `false` once `off`. */
  paused: boolean;
  /** When it turned off, milliseconds since the Unix epoch; `null` while not off. */
  offSinceMs: UInt64String | null;
  /** Whether it is off for good. */
  off: boolean;
}

/** Every emergency switch, as of the block that answered the read (protocol version 16). */
export interface EmergencySwitchSnapshot {
  protocolVersion: number;
  blockHeight: UInt64String;
  /** Milliseconds since the Unix epoch. */
  blockTimeMs: UInt64String;
  /** In id order. A switch nobody voted on has the default status. */
  switches: EmergencySwitchStatus[];
}

/**
 * A decision proposal (protocol version 15): a yes/no question an identity
 * put to the masternodes. It passes when yes is strictly more than
 * `passPercent` percent of yes plus no and yes plus no reaches
 * `minimumTurnoutPercent` percent of the total voting power when voting
 * closes.
 */
export interface DecisionProposal {
  id: Base58Id;
  /** The proposer's identity. */
  ownerId: Base58Id;
  /** `null` when the document does not carry it. */
  revision: UInt64String | null;
  /** Milliseconds since the Unix epoch; `null` when the document does not carry it. */
  createdAtMs: UInt64String | null;
  updatedAtMs: UInt64String | null;
  title: string;
  description: string;
  url: string | null;
  passPercent: number;
  minimumTurnoutPercent: number;
  /** When voting closes, milliseconds since the Unix epoch. */
  endDateMs: UInt64String;
}

/** Paging of a proposal listing. Each omitted field takes the SDK's default. */
export interface ProposalPageArgs {
  /** The most proposals to return; omitted: Platform's cap (100). */
  limit?: number;
  /** The id of the last proposal of the previous page; omitted for the first page. */
  startAfter?: Base58Id;
}

/** Arguments of {@link listDecisionProposalsByEndDate}. */
export interface DecisionProposalsByEndDateArgs extends ProposalPageArgs {
  /** The earliest end date listed, included, milliseconds since the Unix epoch; omitted: no lower bound. Now lists the open proposals. */
  fromMs?: UInt64String;
  /** The end date the listing stops before; omitted: no upper bound. */
  toMs?: UInt64String;
}

/** A block, as a poll records when it opened and when it closed. */
export interface ProposalBlockInfo {
  height: UInt64String;
  coreHeight: number;
  /** Milliseconds since the Unix epoch. */
  timeMs: UInt64String;
  epoch: number;
}

/** How a share of the total voting power rounds to a whole voting power (rs-dpp `VotingPowerRounding`). */
export type VotingPowerRounding = 'down' | 'up' | 'downPlusOne' | 'upMinusOne';

/** The least yes plus no voting power a yes/no poll needs to pass. */
export type YesNoMinimumVotingPower =
  | { kind: 'absolute'; votingPower: UInt64String }
  | { kind: 'fractionOfTotal'; numerator: number; denominator: number; rounding: VotingPowerRounding };

/** What a yes/no poll decides. */
export type YesNoVotePollPurpose = { kind: 'decisionProposal'; documentId: Base58Id };

/** A yes/no poll as it was opened, rule included. */
export interface YesNoVotePoll {
  purpose: YesNoVotePollPurpose;
  supermajorityNumerator: number;
  supermajorityDenominator: number;
  minimumVotingPower: YesNoMinimumVotingPower;
}

/** The record a finished yes/no poll keeps. */
export interface YesNoVotePollResult {
  passed: boolean;
  yesVotingPower: UInt64String;
  noVotingPower: UInt64String;
  abstainVotingPower: UInt64String;
  requiredVotingPower: UInt64String;
  startBlock: ProposalBlockInfo;
  finalizationBlock: ProposalBlockInfo;
}

/** Whether a yes/no poll is open (`started`) or has finished. */
export type YesNoVotePollStatus =
  | { kind: 'started'; startBlock: ProposalBlockInfo }
  | { kind: 'finished'; result: YesNoVotePollResult };

/**
 * The status and tallies of a decision proposal's poll. Voting powers count a
 * masternode 1 and an evonode 4; the three tallies read 0 once the poll
 * finished (read the result then).
 */
export interface YesNoVotePollState {
  votePoll: YesNoVotePoll;
  status: YesNoVotePollStatus;
  yesVotingPower: UInt64String;
  noVotingPower: UInt64String;
  abstainVotingPower: UInt64String;
}

/** A masternode's answer on a yes/no poll. */
export type YesNoAbstainVoteChoice = 'yes' | 'no' | 'abstain';

/** A masternode's answer on a decision proposal. */
export interface MasternodeYesNoVote {
  choice: YesNoAbstainVoteChoice;
  /** How many times it has voted on the poll, the first vote included. */
  timesVoted: number;
}

/** The question and rule of a new decision proposal. Platform judges every value. */
export interface DecisionProposalParams {
  title: string;
  description: string;
  /** Where it is discussed; omitted for none. */
  url?: string;
  passPercent: number;
  minimumTurnoutPercent: number;
  /** When voting closes, milliseconds since the Unix epoch: pass {@link decisionProposalEndDate}'s answer. */
  endDateMs: UInt64String;
}

/** What an edit does to a field a proposal may not have: keep it, set it, or remove it. */
export type ProposalFieldChange<T> = { kind: 'keep' } | { kind: 'set'; value: T } | { kind: 'remove' };

/** New text for a decision proposal. An omitted field keeps its value. */
export interface DecisionProposalEdit {
  title?: string;
  description?: string;
  /** Omitted: `{ kind: 'keep' }`. */
  url?: ProposalFieldChange<string>;
}

/** A proposal or choice document Platform confirmed. */
export interface CreatedProposalDocument {
  /** Its id: the id the reads and votes take. */
  id: Base58Id;
  /** The confirmed document's canonical JSON, as the SDK's document create returns it. */
  documentJson: string;
}

/** The document a multiple choice proposal points at for what is being decided. */
export interface ProposalDescriptionDocument {
  id: Base58Id;
  contractId: Base58Id;
  documentType: string;
}

/** A multiple choice proposal (protocol version 15): a question answered by the choices entered for it. */
export interface MultipleChoiceProposal {
  id: Base58Id;
  ownerId: Base58Id;
  revision: UInt64String | null;
  createdAtMs: UInt64String | null;
  updatedAtMs: UInt64String | null;
  title: string;
  descriptionDocument: ProposalDescriptionDocument | null;
  url: string | null;
  /** Whether anyone may enter choices; only the proposer may when `false`. */
  open: boolean;
}

/** A choice entered for a multiple choice proposal. */
export interface ProposalChoice {
  /** The choice's document id: the id a vote for it names. */
  id: Base58Id;
  ownerId: Base58Id;
  proposalId: Base58Id;
  revision: UInt64String | null;
  createdAtMs: UInt64String | null;
  updatedAtMs: UInt64String | null;
  title: string;
  description: string | null;
}

/** One choice in the vote among a proposal's choices. */
export interface ProposalChoiceInVote {
  id: Base58Id;
  /** `null` once the vote ended: read the kept one with {@link multipleChoiceProposalKeptChoice}. */
  choice: ProposalChoice | null;
  /** `null` when Platform does not report it. */
  voteTally: number | null;
}

/** How a finished vote among a proposal's choices ended. */
export interface MultipleChoiceProposalVoteResult {
  outcome: 'keptChoice' | 'noneOfTheChoices' | 'noWinner';
  /** Set only for `keptChoice`. */
  keptChoiceId: Base58Id | null;
  finalizationBlock: ProposalBlockInfo;
}

/** The vote among a multiple choice proposal's choices. */
export interface MultipleChoiceProposalVote {
  /** Ordered by choice id; empty for a proposal no choice was entered for. */
  choices: ProposalChoiceInVote[];
  abstainVoteTally: number | null;
  noneOfTheChoicesVoteTally: number | null;
  /** `null` while the vote runs. */
  result: MultipleChoiceProposalVoteResult | null;
}

/** A masternode's answer among a proposal's choices. */
export type MultipleChoiceVoteChoice =
  | { kind: 'choice'; choiceId: Base58Id }
  | { kind: 'noneOfTheChoices' }
  | { kind: 'abstain' };

/** The question of a new multiple choice proposal. Platform judges every value. */
export interface MultipleChoiceProposalParams {
  title: string;
  /** Omitted for none. */
  descriptionDocument?: ProposalDescriptionDocument;
  /** Omitted for none. */
  url?: string;
  /** Whether anyone may enter choices. It never changes. */
  open: boolean;
}

/** What a multiple choice proposal changes to. An omitted field keeps its value. */
export interface MultipleChoiceProposalEdit {
  title?: string;
  /** Omitted: `{ kind: 'keep' }`. */
  descriptionDocument?: ProposalFieldChange<ProposalDescriptionDocument>;
  /** Omitted: `{ kind: 'keep' }`. */
  url?: ProposalFieldChange<string>;
}

/** An answer to enter for a multiple choice proposal. */
export interface ProposalChoiceParams {
  title: string;
  /** Omitted for none. */
  description?: string;
}

/**
 * The masternode a stored-key vote is cast for, and the loaded identity
 * whose stored voting key signs it: the `identityId` and `proTxHash`
 * {@link loadAndStoreMasternodeIdentity} stored, or a
 * {@link StoredMasternodeVoter} row's. Both SDKs reject a refused key and
 * check an unchecked or inconclusive key once before signing. If Platform
 * cannot determine the result, the vote can proceed and the next use checks
 * again. A failed check call or save stops the vote.
 *
 * iOS signs with `KeychainSigner.withStoredMasternodeVotingKey(identityId:proTxHash:sdk:)`;
 * Android with `PlatformWalletManager.withStoredMasternodeVotingKey(identityId)`,
 * which signs with the key the identity's row on the manager's network names
 * and rejects when there is none.
 */
export interface MasternodeVoter {
  /** The loaded masternode or evonode identity that holds the voting key. */
  identityId: IdentityId;
  /** The masternode's 32-byte pro_tx_hash, wire order. */
  proTxHash: Hex;
}

/** A masternode vote on a contested resource. */
export type ContestedResourceVoteChoice =
  | { kind: 'towardsIdentity'; identityId: Base58Id }
  | { kind: 'abstain' }
  | { kind: 'lock' };

/** The vote poll of a contested resource. For a DPNS name: the DPNS contract, `domain`, `parentNameAndLabel` and `["dash", label]`. */
export interface ContestedResourcePoll {
  dataContractId: Base58Id;
  documentTypeName: string;
  indexName: string;
  /**
   * The poll's index values, each already encoded as the SDKs read them:
   * text through {@link contestedIndexValueText} (a normalized label such as
   * `0xf0rd` must cross as `\0xf0rd`), bytes as `0x` and hex.
   */
  indexValues: string[];
}

/** Arguments of {@link castContestedResourceVote}. */
export interface CastContestedResourceVoteArgs extends ContestedResourcePoll {
  choice: ContestedResourceVoteChoice;
  voter: MasternodeVoter;
}

/** Arguments of {@link castMasternodeContestedResourceVote}. */
export interface CastMasternodeContestedResourceVoteArgs extends ContestedResourcePoll {
  /** The wallet's masternode, 32 bytes, wire order. */
  proTxHash: Hex;
  choice: ContestedResourceVoteChoice;
  /** A `ProviderVotingKeys` index already known for this key; verified in Rust. Omitted: the wallet scans its pool. */
  votingKeyIndexHint?: number;
}

/** One contender of a DPNS contest. */
export interface ContestContender {
  identityId: IdentityId;
  voteTally: number;
}

/** How a DPNS contest stands: still open (`none`), won, or locked. */
export type ContestWinner = { kind: 'none' } | { kind: 'wonByIdentity'; identityId: IdentityId } | { kind: 'locked' };

/** A DPNS contest's vote state, as the iOS wallet reads it. */
export interface ContestVoteState {
  label: string;
  /** When voting ends, milliseconds since the Unix epoch. */
  endTimeMs: UInt64String;
  /** Ascending by identity id, as Rust returns them. */
  contenders: ContestContender[];
  abstainVotes: number;
  lockVotes: number;
  winner: ContestWinner;
}

/**
 * Whether a voting key can vote for a masternode, as Platform's state proves
 * it. `message` is worded in Rust.
 *
 * - `valid`: the masternode's voter identity holds this enabled voting key.
 * - `invalid`: Platform proves it cannot vote (not a masternode, not its key,
 *   or rotated away).
 * - `undetermined`: the voter identity could not be fetched; nothing is known.
 */
export type MasternodeVotingKeyCheck =
  | { kind: 'valid' }
  | { kind: 'invalid'; message: string }
  | { kind: 'undetermined'; message: string };

/**
 * Which identity to store to vote for a masternode, as Rust decides it
 * (rs-sdk `load_masternode_for_voting`).
 *
 * - `loaded`: its owner identity (`role: 'owner'`, whose id is the pro_tx_hash
 *   as Platform names it), or, for a masternode with no owner identity, its
 *   voter identity (`role: 'voter'`). `identityJson` is the identity as the
 *   SDK's identity fetch returns it; `votingKeyCheck` is set when a voting
 *   address was given.
 * - `refused`: nothing to store; `message` says why. `votingKeyRefusedFor` is
 *   the voter identity a refused voting key was refused for, if any.
 */
export type MasternodeVotingLoad =
  | {
      kind: 'loaded';
      role: 'owner' | 'voter';
      identityId: IdentityId;
      identityJson: string;
      votingKeyCheck: MasternodeVotingKeyCheck | null;
    }
  | { kind: 'refused'; message: string; votingKeyRefusedFor: IdentityId | null };

/**
 * A stored masternode or evonode identity row that holds a masternode voting
 * key, as the SDK's store keeps it (SwiftData `PersistentIdentity` on iOS,
 * Room `IdentityEntity` on Android). Read only.
 */
export interface StoredMasternodeVoter {
  identityId: IdentityId;
  /** As stored: `"Masternode"` or `"Evonode"`. */
  identityType: string;
  alias: string | null;
  /** The stored key's identifier (`votingPrivateKeyIdentifier`). */
  votingKeyIdentifier: string;
  /** The masternode's pro_tx_hash, wire order; `null` when the row records none. */
  masternodeProTxHash: Hex | null;
  /** As stored: `"owner"` or `"voter"`; `null` when none is recorded. */
  masternodeRole: string | null;
  /** The recorded check of the stored key, as stored (`votingKeyCheckRaw`); `null` for none. */
  votingKeyCheck: string | null;
  votingKeyCheckMessage: string | null;
  /** The voting address the recorded check was made of. */
  votingKeyCheckAddress: Hex | null;
}

/**
 * The slot of a masternode identity's special key. Android has the `voting`
 * slot only (see {@link storeMasternodeKey}).
 */
export type MasternodeKeyType = 'voting' | 'owner' | 'payout';

/**
 * What {@link storeMasternodeKey} did (Swift
 * `KeychainManager.SpecialKeyStoreOutcome`).
 *
 * - `stored`: the slot was empty and now holds the key.
 * - `alreadyStored`: it held these exact bytes; nothing was written.
 * - `conflicting`: it holds a different key, which was kept;
 *   `storedKeyDigest` is the SHA-256 of that key.
 * - `failed`: the slot could not be read or written.
 * - `changedSinceConfirmation`: not returned by this call (the Swift type's
 *   replace-only case).
 */
export type MasternodeKeyStoreOutcome =
  | { kind: 'stored'; identifier: string }
  | { kind: 'alreadyStored'; identifier: string }
  | { kind: 'conflicting'; storedKeyDigest: Hex }
  | { kind: 'failed' }
  | { kind: 'changedSinceConfirmation' };

/** Arguments of {@link loadAndStoreMasternodeIdentity}. */
export interface LoadAndStoreMasternodeIdentityArgs {
  /** The masternode's 32-byte pro_tx_hash, wire order. Recorded on the row. */
  proTxHash: Hex;
  /** The row's identity type: a masternode or an evonode. */
  identityType: 'masternode' | 'evonode';
  /** The masternode's voting private key, 64 hex characters or compressed WIF. A secret: never log it. */
  votingPrivateKey: string;
  /** The row's alias. Omitted: a stored row keeps its alias, a new row has none. */
  alias?: string;
}

/**
 * What {@link loadAndStoreMasternodeIdentity} did.
 *
 * - `saved`: Rust loaded the masternode's identity (`role` and `identityId`
 *   as in {@link MasternodeVotingLoad}), its row is stored on the manager's
 *   network, and `key` says what became of the voting key (as
 *   {@link storeMasternodeKey} reports it: `stored`, `alreadyStored`,
 *   `conflicting` with the kept key's digest, or `failed`). `votingKeyCheck`
 *   is the load's check of the key. `checkRecorded` is true when that check
 *   was recorded as Rust says on the row naming the entered key (and on the
 *   masternode's other rows); it is false when the key was not stored
 *   (`conflicting`, `failed`) or the record could not be written, and a later
 *   load of the stored key writes it. Only `stored` and `alreadyStored` make
 *   the entered key the one a {@link MasternodeVoter} vote signs with.
 * - `keyRefused`: Rust's rules refused the voting key the load checked
 *   (`message` is the check's reason). Neither the key nor the row was
 *   stored; what Rust says to record for the same key already stored is
 *   recorded. `checkRecorded` is false when that could not be done because
 *   the stored key could not be read (on iOS, a locked device): unlock and
 *   load again.
 * - `refused`: the load refused, as {@link loadMasternodeForVoting} does. No
 *   row or key was stored. When the key was refused for a voter identity
 *   (`votingKeyRefusedFor`) whose row on the manager's network holds this
 *   same key, what Rust says to record for the refusal is written on that
 *   row, so a key Platform no longer accepts is not left recorded as valid.
 *   `checkRecorded` is false as for `keyRefused`.
 */
export type MasternodeIdentityStore =
  | {
      kind: 'saved';
      role: 'owner' | 'voter';
      identityId: IdentityId;
      votingKeyCheck: MasternodeVotingKeyCheck | null;
      key: MasternodeKeyStoreOutcome;
      checkRecorded: boolean;
    }
  | {
      kind: 'keyRefused';
      role: 'owner' | 'voter';
      identityId: IdentityId;
      message: string;
      checkRecorded: boolean;
    }
  | { kind: 'refused'; message: string; votingKeyRefusedFor: IdentityId | null; checkRecorded: boolean };

/** Arguments of {@link contestedResources}. */
export interface ContestedResourcesArgs {
  dataContractId: Base58Id;
  documentTypeName: string;
  indexName: string;
  /** Encoded as {@link ContestedResourcePoll.indexValues}. For DPNS names: `["dash"]`. */
  startIndexValues?: string[];
  endIndexValues?: string[];
  /** Omitted: the SDK's default. */
  limit?: number;
  orderAscending: boolean;
}

/** The result kinds of a contested resource vote state read. */
export type ContestedResourceResultType = 'documents' | 'vote_tally' | 'documents_and_vote_tally';

/** Arguments of {@link contestedResourceVoteState}. */
export interface ContestedResourceVoteStateArgs extends ContestedResourcePoll {
  resultType: ContestedResourceResultType;
  allowIncludeLockedAndAbstainingVoteTally: boolean;
  /** Omitted: the SDK's default. */
  count?: number;
}

/** Arguments of {@link contestedResourceVotersForIdentity}. */
export interface ContestedResourceVotersForIdentityArgs extends ContestedResourcePoll {
  contestantId: Base58Id;
  /** Omitted: the SDK's default. */
  count?: number;
  orderAscending: boolean;
}

/** Arguments of {@link contestedResourceIdentityVotes}. */
export interface ContestedResourceIdentityVotesArgs {
  identityId: Base58Id;
  /** Omitted: the SDK's default. */
  limit?: number;
  /** The vote poll id the page starts after: the `vote_poll_id` of the last vote of the page before. Omitted: the first page. */
  startAfter?: Base58Id;
  orderAscending: boolean;
}

/**
 * Arguments of {@link votePollsByEndDate}. Bounds are milliseconds since the Unix epoch, included.
 *
 * To read the next page, pass the `timestamp` of the last entry as
 * `startTimeMs` (as `endTimeMs` when `orderAscending` is false) and skip the
 * polls you already have: `limit` counts polls, so a page can end between two
 * polls with the same end time. If a full page holds a single end time, ask
 * again with a larger `limit`. A node takes no more than its own cap, 100 by
 * default: polls beyond that with one end time can not be read this way.
 */
export interface VotePollsByEndDateArgs {
  /** Omitted: no lower bound. */
  startTimeMs?: UInt64String;
  /** Omitted: no upper bound. */
  endTimeMs?: UInt64String;
  /** The most vote polls to return, counted over all entries. Omitted: the SDK's default. */
  limit?: number;
  orderAscending: boolean;
}

// ---------------------------------------------------------------------------
// Emergency switches
// ---------------------------------------------------------------------------

/**
 * Where every emergency switch stands (protocol version 16; a lower network
 * refuses the query).
 *
 * iOS: `SDK.emergencySwitches()`. Android: `Sdk.emergencySwitches.snapshot()`.
 */
export function fetchEmergencySwitches(managerId: ManagerId): Promise<EmergencySwitchSnapshot> {
  return call(() => NativeDashSdkVoting.fetchEmergencySwitches(managerId) as Promise<EmergencySwitchSnapshot>);
}

// ---------------------------------------------------------------------------
// Decision proposals
// ---------------------------------------------------------------------------

/**
 * The decision proposal `proposalId`, or `null` when there is none.
 *
 * iOS: `SDK.decisionProposal(id:)`. Android: `Sdk.decisionProposals.fetch(proposalId)`.
 */
export function fetchDecisionProposal(managerId: ManagerId, proposalId: Base58Id): Promise<DecisionProposal | null> {
  return call(() => {
    const result = NativeDashSdkVoting.fetchDecisionProposal(managerId, proposalId);
    return result;
  });
}

/**
 * One page of the decision proposals whose end date is within the bounds,
 * closing soonest first. A page shorter than `limit` is the last. On iOS the
 * bounds cross as `Date`s.
 *
 * iOS: `SDK.decisionProposalsByEndDate(from:to:limit:startAfter:)`.
 * Android: `Sdk.decisionProposals.listByEndDate(...)`.
 */
export function listDecisionProposalsByEndDate(
  managerId: ManagerId,
  args: DecisionProposalsByEndDateArgs,
): Promise<DecisionProposal[]> {
  return call(() => NativeDashSdkVoting.listDecisionProposalsByEndDate(managerId, args) as Promise<DecisionProposal[]>);
}

/**
 * One page of `ownerId`'s decision proposals, in the order it filed them.
 *
 * iOS: `SDK.decisionProposalsByOwner(ownerId:limit:startAfter:)`.
 * Android: `Sdk.decisionProposals.listByOwner(...)`.
 */
export function listDecisionProposalsByOwner(
  managerId: ManagerId,
  ownerId: Base58Id,
  args: ProposalPageArgs,
): Promise<DecisionProposal[]> {
  return call(() => {
    const result = NativeDashSdkVoting.listDecisionProposalsByOwner(managerId, ownerId, args);
    return result;
  });
}

/**
 * One page of every decision proposal, newest first.
 *
 * iOS: `SDK.decisionProposalsByCreatedAt(limit:startAfter:)`.
 * Android: `Sdk.decisionProposals.listByCreatedAt(...)`.
 */
export function listDecisionProposalsByCreatedAt(
  managerId: ManagerId,
  args: ProposalPageArgs,
): Promise<DecisionProposal[]> {
  return call(() => {
    const result = NativeDashSdkVoting.listDecisionProposalsByCreatedAt(managerId, args);
    return result;
  });
}

/**
 * The end date to create a proposal with when the user asked for
 * `requestedEndDateMs` now: rs-sdk moves an end date within an hour of either
 * edge of Platform's window (one to four weeks after the creating block) an
 * hour inside it, and returns any other unchanged. Milliseconds since the Unix
 * epoch. On iOS the dates cross as `Date`s.
 *
 * iOS: `SDK.decisionProposalEndDate(requested:)`. Android: `Sdk.decisionProposals.endDate(...)`.
 */
export function decisionProposalEndDate(managerId: ManagerId, requestedEndDateMs: UInt64String): Promise<UInt64String> {
  return call(() => NativeDashSdkVoting.decisionProposalEndDate(managerId, requestedEndDateMs));
}

/**
 * The id of the yes/no poll a decision proposal opens, the id
 * {@link votePollsByEndDate} lists it under.
 *
 * iOS: `SDK.decisionProposalVotePollId(proposalId:)`. Android: `Sdk.decisionProposals.votePollId(...)`.
 */
export function decisionProposalVotePollId(managerId: ManagerId, proposalId: Base58Id): Promise<Base58Id> {
  return call(() => NativeDashSdkVoting.decisionProposalVotePollId(managerId, proposalId));
}

/**
 * The status and tallies of a decision proposal's poll, or `null` when the
 * poll was never opened.
 *
 * iOS: `SDK.decisionProposalVotePollState(proposalId:)`. Android: `Sdk.decisionProposals.votePollState(...)`.
 */
export function decisionProposalVotePollState(
  managerId: ManagerId,
  proposalId: Base58Id,
): Promise<YesNoVotePollState | null> {
  return call(() => {
    const result = NativeDashSdkVoting.decisionProposalVotePollState(managerId, proposalId);
    return result as Promise<YesNoVotePollState | null>;
  });
}

/**
 * A masternode's answer on a decision proposal, or `null` when it has not
 * voted on it or the poll has finished. Needs only the pro_tx_hash.
 *
 * iOS: `SDK.decisionProposalMasternodeVote(proposalId:proTxHash:)`.
 * Android: `Sdk.decisionProposals.masternodeVote(proTxHash, proposalId)`.
 */
export function decisionProposalMasternodeVote(
  managerId: ManagerId,
  proposalId: Base58Id,
  proTxHash: Hex,
): Promise<MasternodeYesNoVote | null> {
  return call(() => {
    const result = NativeDashSdkVoting.decisionProposalMasternodeVote(
        managerId,
        proposalId,
        proTxHash,
      );
    return result as Promise<MasternodeYesNoVote | null>;
  });
}

/**
 * Creates and broadcasts a decision proposal of `ownerIdentityId`, signed with
 * a key the wallet picks, and returns it once Platform confirmed it. The
 * create pays the decision proposal fund (0.5 Dash) on top of the fees.
 *
 * iOS: `ManagedPlatformWallet.createDecisionProposal(ownerIdentityId:params:signer:)`
 * with a `KeychainSigner`. Android: `PlatformWalletManager.decisionProposals.create(
 * walletHandle, ownerId, params, signerHandle)`.
 */
export function createDecisionProposal(
  managerId: ManagerId,
  walletId: WalletId,
  ownerIdentityId: IdentityId,
  params: DecisionProposalParams,
): Promise<CreatedProposalDocument> {
  return call(() => NativeDashSdkVoting.createDecisionProposal(managerId, walletId, ownerIdentityId, params));
}

/**
 * {@link createDecisionProposal}, returning the proposal with the evidence of
 * the write's wait: one `waited` step, `document_create` (a proposal is a
 * document).
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see `WalletWriteEvidenceResult`), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `ManagedPlatformWallet.createDecisionProposalWithWaitResult`.
 * Android: `PlatformWalletManager.decisionProposals.createWithWaitResult`.
 */
export function createDecisionProposalWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  ownerIdentityId: IdentityId,
  params: DecisionProposalParams,
): Promise<WalletWriteResult<CreatedProposalDocument>> {
  return call(
    () => NativeDashSdkVoting.createDecisionProposalWithWaitResult(
        managerId,
        walletId,
        ownerIdentityId,
        params,
      ) as Promise<WalletWriteResult<CreatedProposalDocument>>,
  );
}

/**
 * Gives the decision proposal `proposalId` the text `edit` sets and
 * broadcasts the replace; returns the confirmed document's canonical JSON.
 * rs-sdk refuses an edit that changes nothing; Platform refuses one more than
 * a day after the proposal was created, and one that lost a race with
 * another edit (consensus code 40106).
 *
 * iOS: `ManagedPlatformWallet.editDecisionProposal(ownerIdentityId:proposalId:edit:signer:)`.
 * Android: `PlatformWalletManager.decisionProposals.edit(...)`.
 */
export function editDecisionProposal(
  managerId: ManagerId,
  walletId: WalletId,
  ownerIdentityId: IdentityId,
  proposalId: Base58Id,
  edit: DecisionProposalEdit,
): Promise<string> {
  return call(() => NativeDashSdkVoting.editDecisionProposal(managerId, walletId, ownerIdentityId, proposalId, edit));
}

/**
 * {@link editDecisionProposal}, returning the confirmed document's canonical
 * JSON with the evidence of the write's wait: one `waited` step,
 * `document_replace`.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see `WalletWriteEvidenceResult`), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `ManagedPlatformWallet.editDecisionProposalWithWaitResult`.
 * Android: `PlatformWalletManager.decisionProposals.editWithWaitResult`.
 */
export function editDecisionProposalWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  ownerIdentityId: IdentityId,
  proposalId: Base58Id,
  edit: DecisionProposalEdit,
): Promise<WalletWriteResult<string>> {
  return call(
    () => NativeDashSdkVoting.editDecisionProposalWithWaitResult(
        managerId,
        walletId,
        ownerIdentityId,
        proposalId,
        edit,
      ) as Promise<WalletWriteResult<string>>,
  );
}

/**
 * Votes on a decision proposal for a masternode, signed with its stored
 * voting key, and waits for Platform's response. A masternode may vote 5
 * times on a proposal, never repeating the answer it gave.
 *
 * iOS: inside `KeychainSigner.withStoredMasternodeVotingKey(identityId:proTxHash:sdk:)`,
 * `SDK.castDecisionProposalVote(proposalId:choice:proTxHash:votingAddress:signer:)`.
 * Android: inside `PlatformWalletManager.withStoredMasternodeVotingKey(identityId)`,
 * `Sdk.decisionProposals.castVote(proposalId, choice, proTxHash, voter)`.
 */
export function castDecisionProposalVote(
  managerId: ManagerId,
  proposalId: Base58Id,
  choice: YesNoAbstainVoteChoice,
  voter: MasternodeVoter,
): Promise<void> {
  return call(() => NativeDashSdkVoting.castDecisionProposalVote(managerId, proposalId, choice, voter));
}

/**
 * {@link castDecisionProposalVote}, resolving with the evidence of the
 * vote's wait ({@link WaitEvidenceResult}): `available` with what the native
 * SDK verified (the receipt, the proof's guarantee and the state before the
 * vote's block), or the reason there is none, `notWritten` or `unreadable`.
 * A vote returns no value, so that is the whole result.
 *
 * A resolved promise means the vote went through, whatever it holds: a
 * missing or unreadable evidence never rejects it, and is no reason to vote
 * again (decision D-100 = A). It votes and fails exactly as the plain form
 * does: a rejection is the plain form's, and does not by itself mean that the
 * vote was not sent (see `DashSdkError`'s `delivery`).
 *
 * iOS: inside `KeychainSigner.withStoredMasternodeVotingKey(identityId:proTxHash:sdk:)`,
 * `SDK.castDecisionProposalVoteWithWaitResult(proposalId:choice:proTxHash:votingAddress:signer:)`.
 * Android: inside `PlatformWalletManager.withStoredMasternodeVotingKey(identityId)`,
 * `Sdk.decisionProposals.castVoteWithWaitResult(proposalId, choice, proTxHash, voter)`.
 */
export function castDecisionProposalVoteWithWaitResult(
  managerId: ManagerId,
  proposalId: Base58Id,
  choice: YesNoAbstainVoteChoice,
  voter: MasternodeVoter,
): Promise<WaitEvidenceResult> {
  return call(
    () => NativeDashSdkVoting.castDecisionProposalVoteWithWaitResult(
        managerId,
        proposalId,
        choice,
        voter,
      ) as Promise<WaitEvidenceResult>,
  );
}

// ---------------------------------------------------------------------------
// Multiple choice proposals
// ---------------------------------------------------------------------------

/**
 * The multiple choice proposal `proposalId`, or `null` when there is none.
 *
 * iOS: `SDK.multipleChoiceProposal(id:)`. Android: `Sdk.multipleChoiceProposals.fetch(proposalId)`.
 */
export function fetchMultipleChoiceProposal(
  managerId: ManagerId,
  proposalId: Base58Id,
): Promise<MultipleChoiceProposal | null> {
  return call(() => {
    const result = NativeDashSdkVoting.fetchMultipleChoiceProposal(managerId, proposalId);
    return result;
  });
}

/**
 * One page of `ownerId`'s multiple choice proposals, in the order it filed them.
 *
 * iOS: `SDK.multipleChoiceProposalsByOwner(ownerId:limit:startAfter:)`.
 * Android: `Sdk.multipleChoiceProposals.listByOwner(...)`.
 */
export function listMultipleChoiceProposalsByOwner(
  managerId: ManagerId,
  ownerId: Base58Id,
  args: ProposalPageArgs,
): Promise<MultipleChoiceProposal[]> {
  return call(
    () => NativeDashSdkVoting.listMultipleChoiceProposalsByOwner(managerId, ownerId, args) as Promise<
        MultipleChoiceProposal[]
      >,
  );
}

/**
 * One page of every multiple choice proposal, newest first.
 *
 * iOS: `SDK.multipleChoiceProposalsByCreatedAt(limit:startAfter:)`.
 * Android: `Sdk.multipleChoiceProposals.listByCreatedAt(...)`.
 */
export function listMultipleChoiceProposalsByCreatedAt(
  managerId: ManagerId,
  args: ProposalPageArgs,
): Promise<MultipleChoiceProposal[]> {
  return call(() => {
    const result = NativeDashSdkVoting.listMultipleChoiceProposalsByCreatedAt(managerId, args);
    return result;
  });
}

/**
 * The vote among a multiple choice proposal's choices: every choice with its
 * tally while the vote runs, and how it ended once it did.
 *
 * iOS: `SDK.multipleChoiceProposalVote(proposalId:)`. Android: `Sdk.multipleChoiceProposals.vote(proposalId)`.
 */
export function multipleChoiceProposalVote(
  managerId: ManagerId,
  proposalId: Base58Id,
): Promise<MultipleChoiceProposalVote> {
  return call(() => {
    const result = NativeDashSdkVoting.multipleChoiceProposalVote(managerId, proposalId);
    return result as Promise<MultipleChoiceProposalVote>;
  });
}

/**
 * The choice the finished vote kept, or `null` while it runs, when it kept
 * none, and for a proposal no choice was entered for.
 *
 * iOS: `SDK.multipleChoiceProposalKeptChoice(proposalId:)`. Android: `Sdk.multipleChoiceProposals.keptChoice(...)`.
 */
export function multipleChoiceProposalKeptChoice(
  managerId: ManagerId,
  proposalId: Base58Id,
): Promise<ProposalChoice | null> {
  return call(() => NativeDashSdkVoting.multipleChoiceProposalKeptChoice(managerId, proposalId));
}

/**
 * A masternode's answer among a proposal's choices, or `null` when it has not
 * voted or the vote has ended.
 *
 * iOS: `SDK.multipleChoiceProposalMasternodeVote(proposalId:proTxHash:)`.
 * Android: `Sdk.multipleChoiceProposals.masternodeVote(proTxHash, proposalId)`.
 */
export function multipleChoiceProposalMasternodeVote(
  managerId: ManagerId,
  proposalId: Base58Id,
  proTxHash: Hex,
): Promise<MultipleChoiceVoteChoice | null> {
  return call(() => {
    const result = NativeDashSdkVoting.multipleChoiceProposalMasternodeVote(
        managerId,
        proposalId,
        proTxHash,
      );
    return result as Promise<MultipleChoiceVoteChoice | null>;
  });
}

/**
 * What creating one multiple choice proposal adds to its processing fee, in
 * credits, charged to the proposer on top of the fees.
 *
 * iOS: `SDK.multipleChoiceProposalProcessingFee()`. Android: `Sdk.multipleChoiceProposals.processingFee()`.
 */
export function multipleChoiceProposalProcessingFee(managerId: ManagerId): Promise<Credits> {
  return call(() => NativeDashSdkVoting.multipleChoiceProposalProcessingFee(managerId));
}

/**
 * The fund, in credits, a choice entered now for `proposalId` states; the
 * entry reads and states it itself, this is for showing it beforehand.
 *
 * iOS: `SDK.multipleChoiceProposalChoiceFundToJoin(proposalId:)`.
 * Android: `Sdk.multipleChoiceProposals.choiceFundToJoin(proposalId)`.
 */
export function multipleChoiceProposalChoiceFundToJoin(managerId: ManagerId, proposalId: Base58Id): Promise<Credits> {
  return call(() => NativeDashSdkVoting.multipleChoiceProposalChoiceFundToJoin(managerId, proposalId));
}

/**
 * Creates and broadcasts a multiple choice proposal of `ownerIdentityId`.
 * Platform charges the processing fee on top of the fees.
 *
 * iOS: `ManagedPlatformWallet.createMultipleChoiceProposal(ownerIdentityId:params:signer:)`.
 * Android: `PlatformWalletManager.multipleChoiceProposals.create(...)`.
 */
export function createMultipleChoiceProposal(
  managerId: ManagerId,
  walletId: WalletId,
  ownerIdentityId: IdentityId,
  params: MultipleChoiceProposalParams,
): Promise<CreatedProposalDocument> {
  return call(() => NativeDashSdkVoting.createMultipleChoiceProposal(managerId, walletId, ownerIdentityId, params));
}

/**
 * {@link createMultipleChoiceProposal}, returning the proposal with the
 * evidence of the write's wait: one `waited` step, `document_create`.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see `WalletWriteEvidenceResult`), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `ManagedPlatformWallet.createMultipleChoiceProposalWithWaitResult`.
 * Android: `PlatformWalletManager.multipleChoiceProposals.createWithWaitResult`.
 */
export function createMultipleChoiceProposalWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  ownerIdentityId: IdentityId,
  params: MultipleChoiceProposalParams,
): Promise<WalletWriteResult<CreatedProposalDocument>> {
  return call(
    () => NativeDashSdkVoting.createMultipleChoiceProposalWithWaitResult(
        managerId,
        walletId,
        ownerIdentityId,
        params,
      ) as Promise<WalletWriteResult<CreatedProposalDocument>>,
  );
}

/**
 * Gives a multiple choice proposal what `edit` changes and broadcasts the
 * replace; returns the confirmed document's canonical JSON. Platform refuses
 * an edit more than two hours after the proposal was created, and one that
 * leaves it with neither a description document nor a url.
 *
 * iOS: `ManagedPlatformWallet.editMultipleChoiceProposal(ownerIdentityId:proposalId:edit:signer:)`.
 * Android: `PlatformWalletManager.multipleChoiceProposals.edit(...)`.
 */
export function editMultipleChoiceProposal(
  managerId: ManagerId,
  walletId: WalletId,
  ownerIdentityId: IdentityId,
  proposalId: Base58Id,
  edit: MultipleChoiceProposalEdit,
): Promise<string> {
  return call(() => {
    const result = NativeDashSdkVoting.editMultipleChoiceProposal(
      managerId,
      walletId,
      ownerIdentityId,
      proposalId,
      edit,
    );
    return result;
  });
}

/**
 * {@link editMultipleChoiceProposal}, returning the confirmed document's
 * canonical JSON with the evidence of the write's wait: one `waited` step,
 * `document_replace`.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see `WalletWriteEvidenceResult`), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `ManagedPlatformWallet.editMultipleChoiceProposalWithWaitResult`.
 * Android: `PlatformWalletManager.multipleChoiceProposals.editWithWaitResult`.
 */
export function editMultipleChoiceProposalWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  ownerIdentityId: IdentityId,
  proposalId: Base58Id,
  edit: MultipleChoiceProposalEdit,
): Promise<WalletWriteResult<string>> {
  return call(
    () => NativeDashSdkVoting.editMultipleChoiceProposalWithWaitResult(
        managerId,
        walletId,
        ownerIdentityId,
        proposalId,
        edit,
      ) as Promise<WalletWriteResult<string>>,
  );
}

/**
 * Enters a choice owned by `ownerIdentityId` for `proposalId` and broadcasts
 * it. The entry pays the choice fund ({@link multipleChoiceProposalChoiceFundToJoin})
 * on top of the fees; the first choice opens the vote.
 *
 * iOS: `ManagedPlatformWallet.enterMultipleChoiceProposalChoice(ownerIdentityId:proposalId:params:signer:)`.
 * Android: `PlatformWalletManager.multipleChoiceProposals.enterChoice(...)`.
 */
export function enterMultipleChoiceProposalChoice(
  managerId: ManagerId,
  walletId: WalletId,
  ownerIdentityId: IdentityId,
  proposalId: Base58Id,
  params: ProposalChoiceParams,
): Promise<CreatedProposalDocument> {
  return call(() => {
    const result = NativeDashSdkVoting.enterMultipleChoiceProposalChoice(
      managerId,
      walletId,
      ownerIdentityId,
      proposalId,
      params,
    );
    return result;
  });
}

/**
 * {@link enterMultipleChoiceProposalChoice}, returning the choice with the
 * evidence of the write's wait: one `waited` step, `document_create` (a
 * choice is a document).
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see `WalletWriteEvidenceResult`), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `ManagedPlatformWallet.enterMultipleChoiceProposalChoiceWithWaitResult`.
 * Android: `PlatformWalletManager.multipleChoiceProposals.enterChoiceWithWaitResult`.
 */
export function enterMultipleChoiceProposalChoiceWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  ownerIdentityId: IdentityId,
  proposalId: Base58Id,
  params: ProposalChoiceParams,
): Promise<WalletWriteResult<CreatedProposalDocument>> {
  return call(
    () => NativeDashSdkVoting.enterMultipleChoiceProposalChoiceWithWaitResult(
        managerId,
        walletId,
        ownerIdentityId,
        proposalId,
        params,
      ) as Promise<WalletWriteResult<CreatedProposalDocument>>,
  );
}

/**
 * Votes among a proposal's choices for a masternode, signed with its stored
 * voting key, and waits for Platform's response.
 *
 * iOS: inside `KeychainSigner.withStoredMasternodeVotingKey(identityId:proTxHash:sdk:)`,
 * `SDK.castMultipleChoiceProposalVote(proposalId:choice:proTxHash:votingAddress:signer:)`.
 * Android: inside `PlatformWalletManager.withStoredMasternodeVotingKey(identityId)`,
 * `Sdk.multipleChoiceProposals.castVote(proposalId, choice, proTxHash, voter)`.
 */
export function castMultipleChoiceProposalVote(
  managerId: ManagerId,
  proposalId: Base58Id,
  choice: MultipleChoiceVoteChoice,
  voter: MasternodeVoter,
): Promise<void> {
  return call(() => NativeDashSdkVoting.castMultipleChoiceProposalVote(managerId, proposalId, choice, voter));
}

/**
 * {@link castMultipleChoiceProposalVote}, resolving with the evidence of the
 * vote's wait ({@link WaitEvidenceResult}): `available` with what the native
 * SDK verified, or the reason there is none, `notWritten` or `unreadable`. A
 * vote returns no value, so that is the whole result.
 *
 * A resolved promise means the vote went through, whatever it holds: a
 * missing or unreadable evidence never rejects it, and is no reason to vote
 * again (decision D-100 = A). It votes and fails exactly as the plain form
 * does: a rejection is the plain form's, and does not by itself mean that the
 * vote was not sent (see `DashSdkError`'s `delivery`).
 *
 * iOS: inside `KeychainSigner.withStoredMasternodeVotingKey(identityId:proTxHash:sdk:)`,
 * `SDK.castMultipleChoiceProposalVoteWithWaitResult(proposalId:choice:proTxHash:votingAddress:signer:)`.
 * Android: inside `PlatformWalletManager.withStoredMasternodeVotingKey(identityId)`,
 * `Sdk.multipleChoiceProposals.castVoteWithWaitResult(proposalId, choice, proTxHash, voter)`.
 */
export function castMultipleChoiceProposalVoteWithWaitResult(
  managerId: ManagerId,
  proposalId: Base58Id,
  choice: MultipleChoiceVoteChoice,
  voter: MasternodeVoter,
): Promise<WaitEvidenceResult> {
  return call(
    () => NativeDashSdkVoting.castMultipleChoiceProposalVoteWithWaitResult(
        managerId,
        proposalId,
        choice,
        voter,
      ) as Promise<WaitEvidenceResult>,
  );
}

// ---------------------------------------------------------------------------
// Contested resources (DPNS contests)
// ---------------------------------------------------------------------------

/**
 * Homograph-normalizes a DPNS label as Platform does before indexing it
 * (`"Alice"` becomes `"a11ce"`). Every read and vote that names a contest by
 * label uses this form.
 *
 * iOS: `SDK.dpnsNormalizeLabel(_:)`. Android: `Sdk.dpns.normalizeLabel(label)`.
 */
export function normalizeDpnsLabel(managerId: ManagerId, label: string): Promise<string> {
  return call(() => NativeDashSdkVoting.normalizeDpnsLabel(managerId, label));
}

/**
 * Encodes a text index value as the contested-resource calls read it: one
 * backslash in front of a value that starts with `0x` or a backslash.
 *
 * iOS: `ContestedIndexValue.text(_:)`. Android: `ContestedIndexValue.text(value)`.
 */
export function contestedIndexValueText(value: string): Promise<string> {
  return call(() => NativeDashSdkVoting.contestedIndexValueText(value));
}

/**
 * The vote state of the DPNS contest for `label` (normalized) that
 * `identityId`, held by the wallet, contends in. Only running contests are read:
 * the winner is always `none`, and `null` means that the identity contends in no
 * running contest of that name, an ended one included. A contest whose vote
 * state could not be read is left out too, so `null` is no proof that there is
 * none.
 *
 * iOS: `ManagedPlatformWallet.fetchContestVoteState(identityId:label:)`.
 * Android: `ManagedPlatformWallet.fetchContestVoteState(identityId, label)`.
 */
export function fetchContestVoteState(
  managerId: ManagerId,
  walletId: WalletId,
  identityId: IdentityId,
  label: string,
): Promise<ContestVoteState | null> {
  return call(() => {
    const result = NativeDashSdkVoting.fetchContestVoteState(
        managerId,
        walletId,
        identityId,
        label,
      );
    return result as Promise<ContestVoteState | null>;
  });
}

/**
 * Casts a masternode vote on a contested resource, signed with the
 * masternode's stored voting key, and waits for Platform's response.
 *
 * iOS: inside `KeychainSigner.withStoredMasternodeVotingKey(identityId:proTxHash:sdk:)`,
 * `SDK.castContestedResourceVote(dataContractId:documentTypeName:indexName:indexValues:choice:proTxHash:votingAddress:signer:)`.
 * Android: inside `PlatformWalletManager.withStoredMasternodeVotingKey(identityId)`,
 * `PlatformWalletManager.voteCasting.castVote(sdk, ..., voter)`.
 */
export function castContestedResourceVote(managerId: ManagerId, args: CastContestedResourceVoteArgs): Promise<void> {
  return call(() => NativeDashSdkVoting.castContestedResourceVote(managerId, args));
}

/**
 * {@link castContestedResourceVote}, resolving with the evidence of the
 * vote's wait ({@link WaitEvidenceResult}): `available` with what the native
 * SDK verified, or the reason there is none, `notWritten` or `unreadable`. A
 * vote returns no value, so that is the whole result.
 *
 * A resolved promise means the vote went through, whatever it holds: a
 * missing or unreadable evidence never rejects it, and is no reason to vote
 * again (decision D-100 = A). It votes and fails exactly as the plain form
 * does: a rejection is the plain form's, and does not by itself mean that the
 * vote was not sent (see `DashSdkError`'s `delivery`).
 *
 * iOS: inside `KeychainSigner.withStoredMasternodeVotingKey(identityId:proTxHash:sdk:)`,
 * `SDK.castContestedResourceVoteWithWaitResult(dataContractId:documentTypeName:indexName:indexValues:choice:proTxHash:votingAddress:signer:)`.
 * Android: inside `PlatformWalletManager.withStoredMasternodeVotingKey(identityId)`,
 * `PlatformWalletManager.voteCasting.castVoteWithWaitResult(sdk, ..., voter)`.
 */
export function castContestedResourceVoteWithWaitResult(
  managerId: ManagerId,
  args: CastContestedResourceVoteArgs,
): Promise<WaitEvidenceResult> {
  return call(
    () => NativeDashSdkVoting.castContestedResourceVoteWithWaitResult(managerId, args) as Promise<WaitEvidenceResult>,
  );
}

/**
 * Casts the vote of one of the wallet's own masternodes, signed in Rust with
 * the wallet's HD voting key that the masternode registered, and returns that
 * key's `ProviderVotingKeys` index. Asks nothing of the user: a host that
 * wants authentication before a vote does it first. A rejection with
 * `delivery` `maybeSent` may have been recorded: read the tallies before
 * voting again.
 *
 * iOS: `PlatformWalletManager.castMasternodeContestedResourceVote(walletId:proTxHash:...)`.
 * Android: `PlatformWalletManager.castMasternodeContestedResourceVote(walletId, proTxHash, ...)`.
 */
export function castMasternodeContestedResourceVote(
  managerId: ManagerId,
  walletId: WalletId,
  args: CastMasternodeContestedResourceVoteArgs,
): Promise<number> {
  return call(() => NativeDashSdkVoting.castMasternodeContestedResourceVote(managerId, walletId, args));
}

/**
 * {@link castMasternodeContestedResourceVote}, returning the index of the
 * key that signed with the evidence of the vote's wait: one `waited` step,
 * `masternode_vote`. Unlike {@link castContestedResourceVoteWithWaitResult},
 * which resolves with the vote's {@link WaitEvidenceResult} alone, this is a
 * wallet write and resolves with a {@link WalletWriteResult}.
 *
 * It signs, sends and fails exactly as the plain form does; only what it
 * resolves with differs. A broken or missing evidence never rejects a write
 * that succeeded (see `WalletWriteEvidenceResult`), and a rejection
 * does not by itself mean that nothing was sent (see {@link WalletWriteResult}).
 *
 * iOS: `PlatformWalletManager.castMasternodeContestedResourceVoteWithWaitResult`.
 * Android: `PlatformWalletManager.castMasternodeContestedResourceVoteWithWaitResult`.
 */
export function castMasternodeContestedResourceVoteWithWaitResult(
  managerId: ManagerId,
  walletId: WalletId,
  args: CastMasternodeContestedResourceVoteArgs,
): Promise<WalletWriteResult<number>> {
  return call(
    () => NativeDashSdkVoting.castMasternodeContestedResourceVoteWithWaitResult(
        managerId,
        walletId,
        args,
      ) as Promise<WalletWriteResult<number>>,
  );
}

// ---------------------------------------------------------------------------
// Masternode voting keys
// ---------------------------------------------------------------------------

/**
 * The 20-byte voting address of a voting private key typed as 64 hex
 * characters or compressed WIF (Rust reads the text). `privateKey` is a
 * secret: never log it. Only the address comes back.
 *
 * iOS: `KeyValidation.privateKeyBytes(fromText:)`, then
 * `SDK.masternodeVotingAddress(privateKey:)`. Android:
 * `MasternodeVotingKeyStore.privateKeyBytesFromText(text)`, then `votingAddress(privateKey)`.
 */
export function masternodeVotingAddress(managerId: ManagerId, privateKey: string): Promise<Hex> {
  return call(() => NativeDashSdkVoting.masternodeVotingAddress(managerId, privateKey));
}

/**
 * Which identity to store to vote for the masternode `proTxHash` (wire
 * order), with the voting key of `votingAddress` when one is given. Rejects
 * when nothing could be proved.
 *
 * iOS: `SDK.loadMasternodeForVoting(proTxHash:votingAddress:)`.
 * Android: `Sdk.voting.loadMasternodeForVoting(wireOrderProTxHash, votingAddress)`.
 */
export function loadMasternodeForVoting(
  managerId: ManagerId,
  proTxHash: Hex,
  votingAddress: Hex | null,
): Promise<MasternodeVotingLoad> {
  return call(() => {
    const result = NativeDashSdkVoting.loadMasternodeForVoting(managerId, proTxHash, votingAddress);
    return result as Promise<MasternodeVotingLoad>;
  });
}

/**
 * Whether the voting key with `votingAddress` can vote for the masternode
 * `proTxHash` (wire order). A failed fetch is `undetermined`, not a rejection.
 *
 * iOS: `SDK.checkMasternodeVotingKey(proTxHash:votingAddress:)`.
 * Android: `Sdk.voting.checkMasternodeVotingKey(wireOrderProTxHash, votingAddress)`.
 */
export function checkMasternodeVotingKey(
  managerId: ManagerId,
  proTxHash: Hex,
  votingAddress: Hex,
): Promise<MasternodeVotingKeyCheck> {
  return call(() => {
    const result = NativeDashSdkVoting.checkMasternodeVotingKey(
        managerId,
        proTxHash,
        votingAddress,
      );
    return result as Promise<MasternodeVotingKeyCheck>;
  });
}

/**
 * Loads the masternode `args.proTxHash` (wire order) with its voting key and
 * stores what Rust loaded: the identity's row on the manager's network (as
 * {@link storedMasternodeVoters} lists it) and the voting key, into an empty
 * slot only. After it the stored-key votes ({@link MasternodeVoter}) sign on
 * both platforms, with no row written by the host. A different key already
 * stored is kept and reported as `conflicting`. Rejects when nothing could be
 * proved, as {@link loadMasternodeForVoting} does. A {@link closeManager}
 * while the call runs: on iOS the call rejects and stores nothing; on Android
 * the close waits for the call to end. `votingPrivateKey` is a secret: never
 * log it.
 *
 * Native reads the key text, forms its voting address, loads the masternode
 * with it and stores the loaded identity in the same call, so the check that
 * decides whether the key is stored is the one made of this key, on this
 * manager's network. Rust decides which identity is loaded, whether the key
 * is stored and what is recorded for it; the SDKs persist that.
 *
 * iOS: `KeyValidation.privateKeyBytes(fromText:)`,
 * `SDK.masternodeVotingAddress(privateKey:)`,
 * `SDK.loadMasternodeForVoting(proTxHash:votingAddress:)`, then
 * `KeychainManager.storeLoadedIdentity(_:proTxHash:identityType:network:votingPrivateKey:alias:in:)`
 * (or, for a refused load, `KeychainManager.recordRefusedLoad`) with a context
 * of the manager's `modelContainer`.
 * Android: `MasternodeVotingKeyStore.privateKeyBytesFromText(text)`, then
 * `PlatformWalletManager.loadAndStoreMasternodeIdentity(proTxHash, identityType, key, alias)`,
 * which runs the load and `MasternodeVotingKeyStore.storeLoadedIdentity` (or,
 * for a refused load, `recordRefusedLoad`) as one operation the manager's
 * close waits for.
 * The key is zeroed on both.
 *
 * Owner and payout keys are not stored here; on iOS
 * {@link storeMasternodeKey} stores them.
 */
export function loadAndStoreMasternodeIdentity(
  managerId: ManagerId,
  args: LoadAndStoreMasternodeIdentityArgs,
): Promise<MasternodeIdentityStore> {
  return call(() => {
    const result = NativeDashSdkVoting.loadAndStoreMasternodeIdentity(managerId, args);
    return result as Promise<MasternodeIdentityStore>;
  });
}

/**
 * The stored masternode and evonode identity rows of the manager's network
 * that hold a masternode voting key, oldest first on iOS, as the reference
 * apps' voter pickers read them (identity type `"Masternode"` or
 * `"Evonode"`, a voting key identifier set). Read only: rows are written by
 * {@link loadAndStoreMasternodeIdentity} (or by a native host, as both
 * reference apps load masternodes through the same SDK calls).
 *
 * iOS: the SwiftData `PersistentIdentity` rows with a
 * `votingPrivateKeyIdentifier` and an `identityType` of
 * `IdentityType.masternode` or `.evonode`, through the manager's
 * `modelContainer`. Android: the Room `IdentityEntity` rows of
 * `identityDao().observeByNetwork` with a `votingPrivateKeyIdentifier` and an
 * `identityType` of `"Masternode"` or `"Evonode"`.
 */
export function storedMasternodeVoters(managerId: ManagerId): Promise<StoredMasternodeVoter[]> {
  return call(() => NativeDashSdkVoting.storedMasternodeVoters(managerId));
}

/**
 * The voting address of the voting key stored for `voter`, without making
 * the key signable: what {@link checkMasternodeVotingKey} takes to check a
 * stored key.
 *
 * iOS: `KeychainSigner.storedMasternodeVotingAddress(identityId:)`, which
 * reads the key (and rejects when none is stored or the Keychain is locked).
 * Android: `MasternodeVotingKeyStore.votingAddressOfIdentifier` of the
 * identifier `MasternodeVotingKeyStore.storedIdentifierOf(database, identityId, network)`
 * finds on the voter's row (rejects when the row names none); no key is read.
 */
export function storedMasternodeVotingAddress(managerId: ManagerId, voter: MasternodeVoter): Promise<Hex> {
  return call(() => NativeDashSdkVoting.storedMasternodeVotingAddress(managerId, voter));
}

/**
 * Stores a masternode identity's voting, owner or payout private key (64 hex
 * characters or compressed WIF) into its empty Keychain slot. A stored key is
 * never replaced. The voting key stored this way is the one the stored-key
 * votes sign with on iOS. `privateKey` is a secret: never log it.
 *
 * iOS: `KeyValidation.privateKeyBytes(fromText:)`, then
 * `KeychainManager.shared.storeSpecialKeyIfAbsent(_:identityId:keyType:)`.
 * Android, for a voting key: `MasternodeVotingKeyStore.privateKeyBytesFromText(text)`,
 * then `storeIfAbsent(database, identityId, networkRaw, key)`, the port of
 * `storeSpecialKeyIfAbsent` with `.voting`; it rejects when no row of the
 * identity is stored on the manager's network, where the Kotlin SDK records
 * the key: store the identity first with
 * {@link loadAndStoreMasternodeIdentity}, which stores the voting key too.
 * Owner and payout keys are not available on Android, as the Kotlin SDK has
 * no slot for them; the call rejects with a `bridge` error. That is decided,
 * not pending (decision D-48): Android keeps only the voting key, while the
 * iOS slots and the `owner` and `payout` kinds of {@link MasternodeKeyType}
 * stay. Neither reference app stores those two keys (SwiftExampleApp stopped
 * importing them in dashpay/platform#7680). To withdraw with an owner or
 * payout key on either platform, pass it for the one call to
 * `trackedMasternodeWithdraw` (`sync.ts`), which stores nothing.
 */
export function storeMasternodeKey(
  managerId: ManagerId,
  identityId: IdentityId,
  keyType: MasternodeKeyType,
  privateKey: string,
): Promise<MasternodeKeyStoreOutcome> {
  return call(() => {
    const result = NativeDashSdkVoting.storeMasternodeKey(
        managerId,
        identityId,
        keyType,
        privateKey,
      );
    return result as Promise<MasternodeKeyStoreOutcome>;
  });
}

// ---------------------------------------------------------------------------
// Voting queries
// ---------------------------------------------------------------------------

/**
 * Contested resources of a contract, document type and index: the values of
 * the first index property `startIndexValues` does not fix. For DPNS names
 * pass `startIndexValues: ["dash"]`. Returns the SDK's JSON as text: an
 * array of objects, each carrying `id` and `index_values`, already encoded.
 * When the SDK has no data, iOS returns `"[]"` and Android `null`.
 *
 * iOS: `SDK.getContestedResources(...)`, whose parsed array is written back
 * as JSON text. Android: `Sdk.voting.contestedResources(...)`, its text
 * unchanged.
 */
export function contestedResources(managerId: ManagerId, args: ContestedResourcesArgs): Promise<string | null> {
  return call(() => NativeDashSdkVoting.contestedResources(managerId, args));
}

/**
 * The vote state (contenders and tallies) of a contested resource, as the
 * SDK's JSON text: an object in which every field except `contenders` may be
 * absent. When the SDK has no data, iOS returns `"{}"` and Android `null`.
 *
 * iOS: `SDK.getContestedResourceVoteState(...)`, which takes `resultType` by
 * name; its parsed object is written back as JSON text. Android:
 * `Sdk.voting.contestedResourceVoteState(...)`, which takes it as its number
 * (`documents` 0, `vote_tally` 1, `documents_and_vote_tally` 2); its text
 * unchanged.
 */
export function contestedResourceVoteState(
  managerId: ManagerId,
  args: ContestedResourceVoteStateArgs,
): Promise<string | null> {
  return call(() => NativeDashSdkVoting.contestedResourceVoteState(managerId, args));
}

/**
 * The masternodes that voted for `contestantId` in a contest that is still
 * running (a finished contest's live votes are removed, so an empty array
 * does not mean nobody voted), as the SDK's JSON text: an array of objects.
 * When the SDK has no data, iOS returns `"[]"` and Android `null`.
 *
 * iOS: `SDK.getContestedResourceVotersForIdentity(...)`, its parsed array
 * written back as JSON text.
 * Android: `Sdk.voting.contestedResourceVotersForIdentity(...)`, its text
 * unchanged.
 */
export function contestedResourceVotersForIdentity(
  managerId: ManagerId,
  args: ContestedResourceVotersForIdentityArgs,
): Promise<string | null> {
  return call(() => NativeDashSdkVoting.contestedResourceVotersForIdentity(managerId, args));
}

/**
 * One page of the contested-resource votes a masternode identity cast, in
 * the order of their vote poll ids, as the SDK's JSON text: an array of
 * objects, each carrying `vote_poll_id`, `resource_vote_choice` and
 * `vote_count`. To read the next page, pass the last `vote_poll_id` as
 * `startAfter`. When the SDK has no data, iOS
 * returns `"[]"` and Android `null`.
 *
 * iOS: `SDK.getContestedResourceIdentityVotes(...)`, its parsed array
 * written back as JSON text.
 * Android: `Sdk.voting.contestedResourceIdentityVotes(...)`, its text
 * unchanged.
 */
export function contestedResourceIdentityVotes(
  managerId: ManagerId,
  args: ContestedResourceIdentityVotesArgs,
): Promise<string | null> {
  return call(() => NativeDashSdkVoting.contestedResourceIdentityVotes(managerId, args));
}

/**
 * Vote polls whose end date is within the bounds, both included, as the
 * SDK's JSON text: an array of objects (`timestamp` and `vote_polls`). An
 * omitted bound is no bound, on both platforms. When the SDK has no data, iOS
 * returns `"[]"` and Android `null`.
 *
 * iOS: `SDK.getVotePollsByEndDate(startTimeMs:endTimeMs:limit:orderAscending:)`,
 * its parsed array written back as JSON text.
 * Android: `Sdk.voting.votePollsByEndDate(...)`, its text unchanged.
 */
export function votePollsByEndDate(managerId: ManagerId, args: VotePollsByEndDateArgs): Promise<string | null> {
  return call(() => NativeDashSdkVoting.votePollsByEndDate(managerId, args));
}
