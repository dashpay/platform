/**
 * Turbo Module spec of the native module `DashSdkVoting`: the voting area
 * (`voting.ts`). Codegen generates the Objective-C++ protocol
 * `NativeDashSdkVotingSpec` and the Java base class
 * `org.dashfoundation.dashsdk.reactnative.NativeDashSdkVotingSpec`, which
 * `ios/DashSdkVoting.mm` and `DashSdkVotingModule.kt` implement.
 *
 * The rules of `NativeDashSdk.ts` apply: object arguments are
 * `UnsafeObject`, required numbers are nullable (native refuses `null`),
 * results are plain shapes, and every promise rejects with code
 * `NATIVE_ERROR_CODE` and the `DashSdkErrorInfo` fields. Codegen accepts no
 * unions of object types, so a tagged union of `voting.ts` is one object here
 * with a `kind` string and every variant's fields optional. A method name is
 * unique across all the specs, and the function `voting.ts` exports for it
 * has the same name. A `...WithWaitResult` method resolves with a
 * `WaitEvidenceResult` (a vote of `Sdk`) or a `WalletWriteResult` (a wallet
 * write) of `tokens.ts`. Both hold tagged unions codegen cannot declare, so
 * both results are an `UnsafeObject`.
 */
import type { CodegenTypes, TurboModule } from 'react-native';
import { TurboModuleRegistry } from 'react-native';

/** Plain shape of `EmergencySwitchStatus`. */
export type NativeEmergencySwitchStatus = {
  emergencySwitch: string;
  id: number;
  flippedEvonodes: number;
  totalEvonodes: number;
  pauseTiersFired: number;
  pausedUntilMs: string | null;
  paused: boolean;
  offSinceMs: string | null;
  off: boolean;
};

/** Plain shape of `EmergencySwitchSnapshot`. */
export type NativeEmergencySwitchSnapshot = {
  protocolVersion: number;
  blockHeight: string;
  blockTimeMs: string;
  switches: Array<NativeEmergencySwitchStatus>;
};

/** Plain shape of `DecisionProposal`. */
export type NativeDecisionProposal = {
  id: string;
  ownerId: string;
  revision: string | null;
  createdAtMs: string | null;
  updatedAtMs: string | null;
  title: string;
  description: string;
  url: string | null;
  passPercent: number;
  minimumTurnoutPercent: number;
  endDateMs: string;
};

/** Plain shape of `ProposalBlockInfo`. */
export type NativeProposalBlockInfo = {
  height: string;
  coreHeight: number;
  timeMs: string;
  epoch: number;
};

/** Plain shape of `YesNoMinimumVotingPower`: `kind` is `absolute` (with `votingPower`) or `fractionOfTotal` (with the other three). */
export type NativeYesNoMinimumVotingPower = {
  kind: string;
  votingPower?: string;
  numerator?: number;
  denominator?: number;
  rounding?: string;
};

/** Plain shape of `YesNoVotePollPurpose`: `kind` is `decisionProposal`. */
export type NativeYesNoVotePollPurpose = {
  kind: string;
  documentId?: string;
};

/** Plain shape of `YesNoVotePoll`. */
export type NativeYesNoVotePoll = {
  purpose: NativeYesNoVotePollPurpose;
  supermajorityNumerator: number;
  supermajorityDenominator: number;
  minimumVotingPower: NativeYesNoMinimumVotingPower;
};

/** Plain shape of `YesNoVotePollResult`. */
export type NativeYesNoVotePollResult = {
  passed: boolean;
  yesVotingPower: string;
  noVotingPower: string;
  abstainVotingPower: string;
  requiredVotingPower: string;
  startBlock: NativeProposalBlockInfo;
  finalizationBlock: NativeProposalBlockInfo;
};

/** Plain shape of `YesNoVotePollStatus`: `kind` is `started` (with `startBlock`) or `finished` (with `result`). */
export type NativeYesNoVotePollStatus = {
  kind: string;
  startBlock?: NativeProposalBlockInfo;
  result?: NativeYesNoVotePollResult;
};

/** Plain shape of `YesNoVotePollState`. */
export type NativeYesNoVotePollState = {
  votePoll: NativeYesNoVotePoll;
  status: NativeYesNoVotePollStatus;
  yesVotingPower: string;
  noVotingPower: string;
  abstainVotingPower: string;
};

/** Plain shape of `MasternodeYesNoVote`. */
export type NativeMasternodeYesNoVote = {
  choice: string;
  timesVoted: number;
};

/** Plain shape of `CreatedProposalDocument`. */
export type NativeCreatedProposalDocument = {
  id: string;
  documentJson: string;
};

/** Plain shape of `ProposalDescriptionDocument`. */
export type NativeProposalDescriptionDocument = {
  id: string;
  contractId: string;
  documentType: string;
};

/** Plain shape of `MultipleChoiceProposal`. */
export type NativeMultipleChoiceProposal = {
  id: string;
  ownerId: string;
  revision: string | null;
  createdAtMs: string | null;
  updatedAtMs: string | null;
  title: string;
  descriptionDocument: NativeProposalDescriptionDocument | null;
  url: string | null;
  open: boolean;
};

/** Plain shape of `ProposalChoice`. */
export type NativeProposalChoice = {
  id: string;
  ownerId: string;
  proposalId: string;
  revision: string | null;
  createdAtMs: string | null;
  updatedAtMs: string | null;
  title: string;
  description: string | null;
};

/** Plain shape of `ProposalChoiceInVote`. */
export type NativeProposalChoiceInVote = {
  id: string;
  choice: NativeProposalChoice | null;
  voteTally: number | null;
};

/** Plain shape of `MultipleChoiceProposalVoteResult`. */
export type NativeMultipleChoiceProposalVoteResult = {
  outcome: string;
  keptChoiceId: string | null;
  finalizationBlock: NativeProposalBlockInfo;
};

/** Plain shape of `MultipleChoiceProposalVote`. */
export type NativeMultipleChoiceProposalVote = {
  choices: Array<NativeProposalChoiceInVote>;
  abstainVoteTally: number | null;
  noneOfTheChoicesVoteTally: number | null;
  result: NativeMultipleChoiceProposalVoteResult | null;
};

/** Plain shape of `MultipleChoiceVoteChoice`: `kind` is `choice` (with `choiceId`), `noneOfTheChoices` or `abstain`. */
export type NativeMultipleChoiceVoteChoice = {
  kind: string;
  choiceId?: string;
};

/** Plain shape of `ContestContender`. */
export type NativeContestContender = {
  identityId: string;
  voteTally: number;
};

/** Plain shape of `ContestWinner`: `kind` is `none`, `wonByIdentity` (with `identityId`) or `locked`. */
export type NativeContestWinner = {
  kind: string;
  identityId?: string;
};

/** Plain shape of `ContestVoteState`. */
export type NativeContestVoteState = {
  label: string;
  endTimeMs: string;
  contenders: Array<NativeContestContender>;
  abstainVotes: number;
  lockVotes: number;
  winner: NativeContestWinner;
};

/** Plain shape of `MasternodeVotingKeyCheck`: `kind` is `valid`, `invalid` or `undetermined`; `message` for the last two. */
export type NativeMasternodeVotingKeyCheck = {
  kind: string;
  message?: string;
};

/**
 * Plain shape of `MasternodeVotingLoad`: `kind` is `loaded` (with `role`,
 * `identityId`, `identityJson` and `votingKeyCheck`) or `refused` (with
 * `message` and `votingKeyRefusedFor`).
 */
export type NativeMasternodeVotingLoad = {
  kind: string;
  role?: string;
  identityId?: string;
  identityJson?: string;
  votingKeyCheck?: NativeMasternodeVotingKeyCheck | null;
  message?: string;
  votingKeyRefusedFor?: string | null;
};

/** Plain shape of `StoredMasternodeVoter`. */
export type NativeStoredMasternodeVoter = {
  identityId: string;
  identityType: string;
  alias: string | null;
  votingKeyIdentifier: string;
  masternodeProTxHash: string | null;
  masternodeRole: string | null;
  votingKeyCheck: string | null;
  votingKeyCheckMessage: string | null;
  votingKeyCheckAddress: string | null;
};

/**
 * Plain shape of `MasternodeKeyStoreOutcome`: `kind` is `stored` or
 * `alreadyStored` (with `identifier`), `conflicting` (with
 * `storedKeyDigest`), `failed` or `changedSinceConfirmation`.
 */
export type NativeMasternodeKeyStoreOutcome = {
  kind: string;
  identifier?: string;
  storedKeyDigest?: string;
};

/**
 * Plain shape of `MasternodeIdentityStore`: `kind` is `saved` (with `role`,
 * `identityId`, `votingKeyCheck`, `key` and `checkRecorded`), `keyRefused`
 * (with `role`, `identityId`, `message` and `checkRecorded`) or `refused`
 * (with `message`, `votingKeyRefusedFor` and `checkRecorded`).
 */
export type NativeMasternodeIdentityStore = {
  kind: string;
  role?: string;
  identityId?: string;
  votingKeyCheck?: NativeMasternodeVotingKeyCheck | null;
  key?: NativeMasternodeKeyStoreOutcome;
  checkRecorded?: boolean;
  message?: string;
  votingKeyRefusedFor?: string | null;
};

export interface Spec extends TurboModule {
  // Emergency switches
  fetchEmergencySwitches(managerId: string): Promise<NativeEmergencySwitchSnapshot>;

  // Decision proposals
  fetchDecisionProposal(managerId: string, proposalId: string): Promise<NativeDecisionProposal | null>;
  listDecisionProposalsByEndDate(
    managerId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<Array<NativeDecisionProposal>>;
  listDecisionProposalsByOwner(
    managerId: string,
    ownerId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<Array<NativeDecisionProposal>>;
  listDecisionProposalsByCreatedAt(
    managerId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<Array<NativeDecisionProposal>>;
  decisionProposalEndDate(managerId: string, requestedEndDateMs: string): Promise<string>;
  decisionProposalVotePollId(managerId: string, proposalId: string): Promise<string>;
  decisionProposalVotePollState(managerId: string, proposalId: string): Promise<NativeYesNoVotePollState | null>;
  decisionProposalMasternodeVote(
    managerId: string,
    proposalId: string,
    proTxHash: string,
  ): Promise<NativeMasternodeYesNoVote | null>;
  createDecisionProposal(
    managerId: string,
    walletId: string,
    ownerIdentityId: string,
    params: CodegenTypes.UnsafeObject,
  ): Promise<NativeCreatedProposalDocument>;
  createDecisionProposalWithWaitResult(
    managerId: string,
    walletId: string,
    ownerIdentityId: string,
    params: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
  editDecisionProposal(
    managerId: string,
    walletId: string,
    ownerIdentityId: string,
    proposalId: string,
    edit: CodegenTypes.UnsafeObject,
  ): Promise<string>;
  editDecisionProposalWithWaitResult(
    managerId: string,
    walletId: string,
    ownerIdentityId: string,
    proposalId: string,
    edit: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
  castDecisionProposalVote(
    managerId: string,
    proposalId: string,
    choice: string,
    voter: CodegenTypes.UnsafeObject,
  ): Promise<void>;
  castDecisionProposalVoteWithWaitResult(
    managerId: string,
    proposalId: string,
    choice: string,
    voter: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;

  // Multiple choice proposals
  fetchMultipleChoiceProposal(managerId: string, proposalId: string): Promise<NativeMultipleChoiceProposal | null>;
  listMultipleChoiceProposalsByOwner(
    managerId: string,
    ownerId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<Array<NativeMultipleChoiceProposal>>;
  listMultipleChoiceProposalsByCreatedAt(
    managerId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<Array<NativeMultipleChoiceProposal>>;
  multipleChoiceProposalVote(managerId: string, proposalId: string): Promise<NativeMultipleChoiceProposalVote>;
  multipleChoiceProposalKeptChoice(managerId: string, proposalId: string): Promise<NativeProposalChoice | null>;
  multipleChoiceProposalMasternodeVote(
    managerId: string,
    proposalId: string,
    proTxHash: string,
  ): Promise<NativeMultipleChoiceVoteChoice | null>;
  multipleChoiceProposalProcessingFee(managerId: string): Promise<string>;
  multipleChoiceProposalChoiceFundToJoin(managerId: string, proposalId: string): Promise<string>;
  createMultipleChoiceProposal(
    managerId: string,
    walletId: string,
    ownerIdentityId: string,
    params: CodegenTypes.UnsafeObject,
  ): Promise<NativeCreatedProposalDocument>;
  createMultipleChoiceProposalWithWaitResult(
    managerId: string,
    walletId: string,
    ownerIdentityId: string,
    params: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
  editMultipleChoiceProposal(
    managerId: string,
    walletId: string,
    ownerIdentityId: string,
    proposalId: string,
    edit: CodegenTypes.UnsafeObject,
  ): Promise<string>;
  editMultipleChoiceProposalWithWaitResult(
    managerId: string,
    walletId: string,
    ownerIdentityId: string,
    proposalId: string,
    edit: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
  enterMultipleChoiceProposalChoice(
    managerId: string,
    walletId: string,
    ownerIdentityId: string,
    proposalId: string,
    params: CodegenTypes.UnsafeObject,
  ): Promise<NativeCreatedProposalDocument>;
  enterMultipleChoiceProposalChoiceWithWaitResult(
    managerId: string,
    walletId: string,
    ownerIdentityId: string,
    proposalId: string,
    params: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
  castMultipleChoiceProposalVote(
    managerId: string,
    proposalId: string,
    choice: CodegenTypes.UnsafeObject,
    voter: CodegenTypes.UnsafeObject,
  ): Promise<void>;
  castMultipleChoiceProposalVoteWithWaitResult(
    managerId: string,
    proposalId: string,
    choice: CodegenTypes.UnsafeObject,
    voter: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;

  // Contested resources (DPNS contests)
  normalizeDpnsLabel(managerId: string, label: string): Promise<string>;
  contestedIndexValueText(value: string): Promise<string>;
  fetchContestVoteState(
    managerId: string,
    walletId: string,
    identityId: string,
    label: string,
  ): Promise<NativeContestVoteState | null>;
  castContestedResourceVote(managerId: string, args: CodegenTypes.UnsafeObject): Promise<void>;
  castContestedResourceVoteWithWaitResult(
    managerId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;
  castMasternodeContestedResourceVote(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<number>;
  castMasternodeContestedResourceVoteWithWaitResult(
    managerId: string,
    walletId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<CodegenTypes.UnsafeObject>;

  // Masternode voting keys
  masternodeVotingAddress(managerId: string, privateKey: string): Promise<string>;
  loadMasternodeForVoting(
    managerId: string,
    proTxHash: string,
    votingAddress: string | null,
  ): Promise<NativeMasternodeVotingLoad>;
  checkMasternodeVotingKey(
    managerId: string,
    proTxHash: string,
    votingAddress: string,
  ): Promise<NativeMasternodeVotingKeyCheck>;
  loadAndStoreMasternodeIdentity(
    managerId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<NativeMasternodeIdentityStore>;
  storedMasternodeVoters(managerId: string): Promise<Array<NativeStoredMasternodeVoter>>;
  storedMasternodeVotingAddress(managerId: string, voter: CodegenTypes.UnsafeObject): Promise<string>;
  storeMasternodeKey(
    managerId: string,
    identityId: string,
    keyType: string,
    privateKey: string,
  ): Promise<NativeMasternodeKeyStoreOutcome>;

  // Voting queries: the SDK's JSON as text, `null` when Android's SDK has no data.
  contestedResources(
    managerId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<string | null>;
  contestedResourceVoteState(
    managerId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<string | null>;
  contestedResourceVotersForIdentity(
    managerId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<string | null>;
  contestedResourceIdentityVotes(
    managerId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<string | null>;
  votePollsByEndDate(
    managerId: string,
    args: CodegenTypes.UnsafeObject,
  ): Promise<string | null>;
}

export default TurboModuleRegistry.getEnforcing<Spec>('DashSdkVoting');
