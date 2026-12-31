import * as wasm from '../wasm.js';
import type { EvoSDK } from '../sdk.js';

export class ContractsFacade {
  private sdk: EvoSDK;

  constructor(sdk: EvoSDK) {
    this.sdk = sdk;
  }

  async fetch(contractId: wasm.IdentifierLike): Promise<wasm.DataContract | undefined> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getDataContract(contractId);
  }

  async fetchWithProof(contractId: wasm.IdentifierLike):
    Promise<wasm.ProofMetadataResponseTyped<wasm.DataContract>> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getDataContractWithProofInfo(contractId);
  }

  async getHistory(query: wasm.DataContractHistoryQuery): Promise<Map<bigint, wasm.DataContract>> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getDataContractHistory(query);
  }

  async getHistoryWithProof(
    query: wasm.DataContractHistoryQuery,
  ): Promise<wasm.ProofMetadataResponseTyped<Map<bigint, wasm.DataContract>>> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getDataContractHistoryWithProofInfo(query);
  }

  async getMany(contractIds: wasm.IdentifierLikeArray): Promise<Map<string, wasm.DataContract | undefined>> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getDataContracts(contractIds);
  }

  async getManyWithProof(
    contractIds: wasm.IdentifierLikeArray,
  ): Promise<wasm.ProofMetadataResponseTyped<
    Map<string, wasm.DataContract | undefined>
  >> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getDataContractsWithProofInfo(contractIds);
  }

  /**
   * One page of every contract on Platform, ordered by ascending contract id.
   * Pass `{}` for the first page and the last key of a page as `startAfter` for the next.
   */
  async getByRange(
    query: wasm.DataContractsByRangeQuery,
  ): Promise<Map<string, wasm.DataContract | undefined>> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getDataContractsByRange(query);
  }

  async getByRangeWithProof(
    query: wasm.DataContractsByRangeQuery,
  ): Promise<wasm.ProofMetadataResponseTyped<
    Map<string, wasm.DataContract | undefined>
  >> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getDataContractsByRangeWithProofInfo(query);
  }

  /**
   * The current versions of contracts: the cheap check that contracts held locally are still
   * current. One entry per requested id, `undefined` for an id no contract has; the contracts
   * themselves come back only with `includeContracts`.
   */
  async getLatestVersions(
    query: wasm.DataContractsLatestVersionsQuery,
  ): Promise<Map<string, wasm.DataContractLatestVersion | undefined>> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getDataContractsLatestVersions(query);
  }

  /**
   * Seed the contract cache with a contract the app already holds (a bundled snapshot, a
   * contract it just published), so queries against it need no fetch. Persisted like a
   * fetched contract. Returns false when the SDK runs without a trusted context. Pair with
   * {@link getLatestVersions}, off the critical path, to learn whether the held contract is
   * still current.
   */
  async addKnown(contract: wasm.DataContract): Promise<boolean> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.addKnownContract(contract);
  }

  async getLatestVersionsWithProof(
    query: wasm.DataContractsLatestVersionsQuery,
  ): Promise<wasm.ProofMetadataResponseTyped<
    Map<string, wasm.DataContractLatestVersion | undefined>
  >> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getDataContractsLatestVersionsWithProofInfo(query);
  }

  /**
   * Publishes a new data contract. The network builds it by the rules of the protocol
   * version it runs. A contract built at another protocol version may hold document types
   * the network builds otherwise, and then refuses proofs the network gives, such as the
   * sum of a summed property. Rebuild it for the network first, at the version a verified
   * response reports:
   *
   * ```ts
   * const { metadata } = await sdk.epoch.currentWithProof();
   * dataContract.rebuildAt(metadata.protocolVersion);
   * ```
   *
   * `sdk.version()` is the version this SDK works at: the one it was pinned to, or the one
   * it started at until a verified response shows the network runs a later one.
   *
   * A contract whose config the network does not register (`$formatVersion: "0"`, from
   * protocol version 12) is refused before it is signed, with an error of kind
   * `DataContractNotWhole` that names `rebuildAt`.
   */
  async publish(options: wasm.ContractPublishOptions): Promise<wasm.DataContract> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.contractPublish(options);
  }

  /**
   * Updates a data contract. One built at another protocol version than the network's,
   * such as one read from saved bytes, may hold document types the network builds
   * otherwise, and then refuses proofs the network gives, such as the sum of a summed
   * property. Rebuild it first, at the version a verified response reports:
   *
   * ```ts
   * const { metadata } = await sdk.epoch.currentWithProof();
   * dataContract.rebuildAt(metadata.protocolVersion);
   * ```
   *
   * `sdk.version()` is the version this SDK works at: the one it was pinned to, or the one
   * it started at until a verified response shows the network runs a later one.
   *
   * A contract whose config the network does not register (`$formatVersion: "0"`, from
   * protocol version 12) is refused before it is signed, with an error of kind
   * `DataContractNotWhole` that names `rebuildAt`.
   */
  async update(options: wasm.ContractUpdateOptions): Promise<void> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.contractUpdate(options);
  }

  /**
   * Puts an identity on a moderated contract's banlist (protocol version 14). Signed by the
   * contract owner or a moderator the contract's config names, with a CRITICAL authentication
   * key. A banned identity cannot act on the contract at the document level. `options.reason`
   * is required and stored with the entry: a free text of at most 1024 bytes, and an optional
   * `code` nothing checks, reserved for ban codes contracts may declare later.
   */
  async banUser(options: wasm.ContractBanOptions): Promise<wasm.ContractModerationResult> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.contractBanUser(options);
  }

  /** Takes an identity off a moderated contract's banlist. */
  async unbanUser(options: wasm.ContractModerationOptions): Promise<wasm.ContractModerationResult> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.contractUnbanUser(options);
  }

  /**
   * Suspends an identity on a moderated contract until the block time `until` (milliseconds),
   * replacing a suspension it already carries. The suspension is swept by the identity's first
   * document transition after it lapses. `options.until` and `options.reason` are required.
   */
  async suspendUser(options: wasm.ContractSuspendOptions): Promise<wasm.ContractModerationResult> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.contractSuspendUser(options);
  }

  /** Takes an identity off a moderated contract's suspension list, lapsed or not. */
  async unsuspendUser(options: wasm.ContractModerationOptions): Promise<wasm.ContractModerationResult> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.contractUnsuspendUser(options);
  }

  /**
   * Warns an identity on a moderated contract: adds a warning, stamped with the block time,
   * to the warnings it carries on the contract's warning list. A warning bars nothing; the
   * warnings accumulate, at most 16 at a time, until they are cleared, and anyone can read
   * them. `options.reason` is required, as for a ban.
   */
  async warnUser(options: wasm.ContractWarnOptions): Promise<wasm.ContractModerationResult> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.contractWarnUser(options);
  }

  /** Takes an identity off a moderated contract's warning list: every warning it carries goes. */
  async clearUserWarnings(options: wasm.ContractModerationOptions): Promise<wasm.ContractModerationResult> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.contractClearUserWarnings(options);
  }

  /**
   * Deletes one document on a moderated contract as a moderator, whoever owns it, except the
   * contract owner and the moderators. The document type must set `moderatorAbilities.delete`;
   * when it also sets `moderatorAbilities.deleteWithin`, the deletion passes up to and including
   * that many seconds after the document's last modification, and is refused (41116) once
   * block time is later than that.
   * Signed like the other moderations. `options.reason` is optional here: left out, no code and
   * an empty text are stored. Resolves with the record the deletion left under the contract, or
   * undefined on a type whose `moderatorAbilities.deleteKeepsRecord` is false; the document's
   * owner gets no storage refund unless the type sets `moderatorAbilities.deleteRefundsOwner`.
   */
  async moderatorDeleteDocument(
    options: wasm.ContractDeleteDocumentOptions,
  ): Promise<wasm.ContractDocumentRemovalResult | undefined> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.contractDeleteDocument(options);
  }

  /**
   * Proposes, as a member of an elected contract's seated moderation team, the deletion of one
   * settled document: one last modified longer ago than its type's
   * `moderatorAbilities.deleteWithin` window, which no moderator deletes alone. The type must
   * say who of the team must approve (`moderatorAbilities.deleteSettled`). A member the leader
   * added proposes only the deletion of documents created after its addition (41212), unless
   * the rule sets `approversPredateDocument: false`. The proposal is the
   * proposer's own approval, kept under the contract as a team action; the other members
   * approve it by its `actionId` with `moderatorApproveTeamAction`, and the approval that meets
   * the rule, the leader among them if it says so, deletes the document as
   * `moderatorDeleteDocument` does. Signed like the other moderations; `options.reason` is
   * required and names a reason document the team's proposal lists. Resolves with the action's
   * `actionId`, what the other members approve, and its `status`: `closed` once the action ran
   * and deleted the document, by this proposal alone or by a later approval, `active`
   * otherwise.
   */
  async moderatorDeleteSettledDocument(
    options: wasm.ContractDeleteSettledDocumentOptions,
  ): Promise<wasm.ContractTeamActionSignatureResult> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.contractDeleteSettledDocument(options);
  }

  /**
   * Approves, as a member of an elected contract's seated moderation team, a team action
   * another member proposed, by its `actionId`: today the deletion of a settled document,
   * which `moderatorDeleteSettledDocument` proposes and `teamActions` lists. What the action
   * does and why are the proposal's. An action that does not exist (41207), one already
   * approved by the signer (41208), one already closed (41210) or one whose document changed
   * since the proposal (41211) is refused, and so is a member the leader added no earlier than
   * the document was created, unless the type's rule sets `approversPredateDocument: false`
   * (41212). Signed like the other moderations. Resolves with
   * the action's `status`: `closed` once the action ran, by this approval or a later one.
   */
  async moderatorApproveTeamAction(
    options: wasm.ContractApproveTeamActionOptions,
  ): Promise<wasm.ContractTeamActionSignatureResult> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.contractApproveTeamAction(options);
  }

  /**
   * Restores, as a moderator, one document a moderator deleted: `options.document` is the
   * document as it was (as fetched before the deletion), which must hash to what its removal
   * record holds, and the restore must come within a week of the deletion (41120). Any current
   * moderator or the contract owner may restore, whoever deleted, except a deletion a seated
   * team approved together past the type's window (`deleteSettled`), which stands (41209).
   * The document goes back
   * through an ordinary insert, so a unique index value another document took meanwhile
   * refuses it (40105). Signed like the other moderations. Resolves with the record of the
   * deletion, now marked restored (`restoredBy`, `restoredAt`); the signer paid for the
   * document's storage, whose refund stays its owner's.
   */
  async moderatorRestoreDocument(
    options: wasm.ContractRestoreDocumentOptions,
  ): Promise<wasm.ContractDocumentRemovalResult> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.contractRestoreDocument(options);
  }

  /**
   * Changes, as a moderator, the fields a document type keeps for its moderators
   * (`moderatorAbilities.changeFields`) on one of its documents, whoever owns it:
   * `options.fields` sets each one, a `null` removing it. A field the type does not keep for
   * its moderators is refused (41123); a document's owner can never write those fields in its
   * own creates and replaces unless it moderates the contract (41124). Every other property,
   * `$updatedAt` among them, stays as its owner wrote it, and `$revision` goes up by one, so a
   * replace its owner built on the earlier revision is refused. Signed like the other
   * moderations; `options.reason` is optional. Resolves with the document as it now stands.
   */
  async moderatorChangeDocumentFields(
    options: wasm.ContractChangeDocumentFieldsOptions,
  ): Promise<wasm.Document> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.contractChangeDocumentFields(options);
  }

  /**
   * One identity's status on a moderated contract: whether it is banned, until when it is
   * suspended, and the warnings it carries. Every list named must be one the contract keeps.
   */
  async moderationStatus(query: wasm.ContractModerationStatusQuery): Promise<wasm.ContractModerationStatus> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getContractModerationStatus(query);
  }

  async moderationStatusWithProof(
    query: wasm.ContractModerationStatusQuery,
  ): Promise<wasm.ProofMetadataResponseTyped<wasm.ContractModerationStatus>> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getContractModerationStatusWithProofInfo(query);
  }

  /**
   * One page of a moderated contract's banlist, suspension list or warning list, in identity
   * id order. Pass the page's `nextStartAfter` as the next query's `startAfter`; a page
   * without one (it holds fewer entries than the limit) is the last.
   */
  async moderationEntries(query: wasm.ContractModerationEntriesQuery): Promise<wasm.ContractModerationEntriesPage> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getContractModerationEntries(query);
  }

  async moderationEntriesWithProof(
    query: wasm.ContractModerationEntriesQuery,
  ): Promise<wasm.ProofMetadataResponseTyped<wasm.ContractModerationEntriesPage>> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getContractModerationEntriesWithProofInfo(query);
  }

  /**
   * The records of the documents a contract's moderators deleted within one document type, in
   * document id order: the records of the `documentIds` named, where a document with no record
   * is left out, or else one page of them all. Pass a page's `nextStartAfter` as the next
   * query's `startAfter`; a page without one (it holds fewer records than the limit) is the last.
   */
  async documentRemovals(query: wasm.ContractDocumentRemovalsQuery): Promise<wasm.ContractDocumentRemovalsPage> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getContractDocumentRemovals(query);
  }

  async documentRemovalsWithProof(
    query: wasm.ContractDocumentRemovalsQuery,
  ): Promise<wasm.ProofMetadataResponseTyped<wasm.ContractDocumentRemovalsPage>> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getContractDocumentRemovalsWithProofInfo(query);
  }

  /**
   * One page of the actions an elected contract's seated moderation team votes on, `active`
   * (still gathering approvals) or `closed` (their approvals met the rule and they ran), in
   * action id order, each with its `approvalCount`. Pass a page's `nextStartAtActionId` as the
   * next query's `startAtActionId`; a page without one (it holds fewer actions than the limit)
   * is the last. An active action's `approvalCount` is an upper bound: a member who left the
   * team is counted until a later approval reads the team. For the exact figure, read the
   * action's `teamActionSigners` and keep those `moderationCharters.team` `contains`: worth it
   * only for an action whose count could meet its rule.
   */
  async teamActions(query: wasm.ContractTeamActionsQuery): Promise<wasm.ContractTeamActionsPage> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getContractTeamActions(query);
  }

  async teamActionsWithProof(
    query: wasm.ContractTeamActionsQuery,
  ): Promise<wasm.ProofMetadataResponseTyped<wasm.ContractTeamActionsPage>> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getContractTeamActionsWithProofInfo(query);
  }

  /**
   * Who approved one of the actions an elected contract's seated moderation team votes on,
   * the proposer among them unless it left the team and its approval was dropped, in identity
   * id order: none when the contract holds no action of that id with the status asked.
   */
  async teamActionSigners(query: wasm.ContractTeamActionSignersQuery): Promise<wasm.ContractTeamActionSigners> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getContractTeamActionSigners(query);
  }

  async teamActionSignersWithProof(
    query: wasm.ContractTeamActionSignersQuery,
  ): Promise<wasm.ProofMetadataResponseTyped<wasm.ContractTeamActionSigners>> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getContractTeamActionSignersWithProofInfo(query);
  }

  /**
   * How many counted moderation actions (bans, suspensions, warnings and document deletions)
   * each member of an elected contract's seated moderation team signed since the moderators pot
   * was last paid out, which resets every count, in identity id order: what the action share
   * of a claim splits by. A preview of what a claim pays each member also needs `feePots` and
   * the team's `submittedCharter` (its `rewardSplit`, whose leader and equal shares are paid
   * first). Only an elected contract keeps counts; the node refuses any other.
   */
  async moderationActionCounts(contractId: wasm.IdentifierLike): Promise<wasm.ContractModerationActionCounts> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getContractModerationActionCounts(contractId);
  }

  async moderationActionCountsWithProof(
    contractId: wasm.IdentifierLike,
  ): Promise<wasm.ProofMetadataResponseTyped<wasm.ContractModerationActionCounts>> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getContractModerationActionCountsWithProofInfo(contractId);
  }

  /**
   * What the document action fees of a contract (the `actionFees` keyword, protocol version
   * 14) have collected for its owner and for its moderation team, and the last claim of each
   * pot: the epoch and the block time it was paid out in, and the identity that claimed it. A
   * contract that charges no fees has two empty pots.
   */
  async feePots(contractId: wasm.IdentifierLike): Promise<wasm.ContractFeePots> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getContractFeePots(contractId);
  }

  async feePotsWithProof(
    contractId: wasm.IdentifierLike,
  ): Promise<wasm.ProofMetadataResponseTyped<wasm.ContractFeePots>> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getContractFeePotsWithProofInfo(contractId);
  }

  /**
   * What one identity holds of a contract's fee shares (the config's `feeShares`), with the
   * credits in the contract's owner fee pot and what the shareholders were paid out of it
   * (protocol version 16). `state.owed(contract)` is what a claim of the `owner` pot would pay
   * the identity, `contract` being the contract as `fetch` returns it: any contract but the one
   * the holding was read for, `state.contractId`, is refused. `holding` is undefined
   * for an identity that holds none, and so is `paidOut` for a contract that declares no fee
   * shares.
   */
  async feeShareHolding(query: wasm.ContractFeeShareHoldingQuery): Promise<wasm.ContractFeeShareHoldingState> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getContractFeeShareHolding(query);
  }

  async feeShareHoldingWithProof(
    query: wasm.ContractFeeShareHoldingQuery,
  ): Promise<wasm.ProofMetadataResponseTyped<wasm.ContractFeeShareHoldingState>> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getContractFeeShareHoldingWithProofInfo(query);
  }

  /**
   * One page of the holders of a contract's fee shares, in identity id order (protocol version
   * 16). Pass the page's `nextStartAfter` as the next query's `startAfter`; a page without one
   * (it holds fewer holders than the limit) is the last. A contract that declares no fee shares
   * has an empty page.
   */
  async feeShareHolders(query: wasm.ContractFeeShareHoldersQuery): Promise<wasm.ContractFeeShareHoldersPage> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getContractFeeShareHolders(query);
  }

  async feeShareHoldersWithProof(
    query: wasm.ContractFeeShareHoldersQuery,
  ): Promise<wasm.ProofMetadataResponseTyped<wasm.ContractFeeShareHoldersPage>> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getContractFeeShareHoldersWithProofInfo(query);
  }

  /**
   * One page of the open offers of a contract's fee shares for sale (protocol version 16),
   * each with its seller, the shares offered and the price of one share in credits. The page
   * is in seller id order, the only order the offers are stored in: it is not sorted by price,
   * so the cheapest offer is found by reading every page. Pass the page's `nextStartAfter` as
   * the next query's `startAfter`; a page without one (it holds fewer offers than the limit)
   * is the last. A contract that declares no fee shares has an empty page.
   */
  async feeShareOffers(query: wasm.ContractFeeShareOffersQuery): Promise<wasm.ContractFeeShareOffersPage> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getContractFeeShareOffers(query);
  }

  async feeShareOffersWithProof(
    query: wasm.ContractFeeShareOffersQuery,
  ): Promise<wasm.ProofMetadataResponseTyped<wasm.ContractFeeShareOffersPage>> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getContractFeeShareOffersWithProofInfo(query);
  }

  /**
   * The offer one identity has open of a contract's fee shares (protocol version 16), or
   * undefined when it has none, proved either way. It is what the network held when it
   * answered: whoever buys from it names the price it agrees to itself.
   */
  async feeShareOffer(query: wasm.ContractFeeShareOfferQuery): Promise<wasm.ContractFeeShareOpenOffer | undefined> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getContractFeeShareOffer(query);
  }

  async feeShareOfferWithProof(
    query: wasm.ContractFeeShareOfferQuery,
  ): Promise<wasm.ProofMetadataResponseTyped<wasm.ContractFeeShareOpenOffer | undefined>> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getContractFeeShareOfferWithProofInfo(query);
  }

  /**
   * Hands fee shares of a contract from the signer to another identity (protocol version 16).
   * The sender keeps what the shares earned up to the transfer, to claim whenever it likes.
   * Signed with a CRITICAL authentication or transfer key. Platform refuses, with a fee, more
   * shares than the sender holds or than its release rule has freed, a recipient that is no
   * identity, and a contract that declares no fee shares or is locked.
   *
   * Resolves to the wait's result. `result` is the state the proof shows at
   * `metadata.height`: the holdings of both identities and the sender's offer, which a
   * transfer lowers when it leaves the sender with fewer free shares than it offers. It is
   * the affected state, not evidence that the transfer executed: `executionProved` says
   * whether it did, from the `receipt` of its transaction.
   *
   * Like the other writes of fee shares, it asks the network for protocol version 16 before
   * anything is signed, and it fails with `isResultUnconfirmed` set when the transfer was
   * sent and nothing proved what became of it: read the holding before sending another.
   */
  async transferFeeShares(
    options: wasm.ContractTransferFeeSharesOptions,
  ): Promise<wasm.ContractTransferFeeSharesResult> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.contractTransferFeeShares(options);
  }

  /**
   * Offers some of the signer's fee shares of a contract for sale, at `pricePerShare` credits
   * each (protocol version 16). It takes the place of the offer the signer has: a seller has
   * one offer for a contract. The offered shares stay in the seller's holding and keep
   * earning. Signed with a CRITICAL authentication key. Platform refuses, with a fee, more
   * shares than the seller holds or than its release rule has freed.
   *
   * Resolves to the wait's result, whose `result` is the seller's offer as the proof shows
   * it: the affected state, with `executionProved` saying whether the offer was set.
   */
  async offerFeeShares(
    options: wasm.ContractOfferFeeSharesOptions,
  ): Promise<wasm.ContractFeeShareOfferResult> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.contractOfferFeeShares(options);
  }

  /**
   * Withdraws the offer the signer has of a contract's fee shares (protocol version 16).
   * Platform refuses it, with a fee, when the signer has none.
   *
   * Resolves to the wait's result, whose `result.offer` is undefined once the offer is gone.
   */
  async withdrawFeeShareOffer(
    options: wasm.ContractWithdrawFeeShareOfferOptions,
  ): Promise<wasm.ContractFeeShareOfferResult> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.contractWithdrawFeeShareOffer(options);
  }

  /**
   * Buys fee shares of a contract from another identity's offer (protocol version 16), for no
   * more than `totalAgreedPrice` credits in all. Signed with a CRITICAL authentication key.
   *
   * The total is the buyer's own limit and is always the caller's number: read the offer with
   * `feeShareOffer`, decide, and pass `BigInt(shares) * offer.pricePerShare` or any other
   * limit. Nothing fills it in from what a node says the offer is. Platform charges the
   * shares at the seller's price when that comes to less, and refuses the purchase, with a
   * fee, when it comes to more, when the seller has no offer, or when the offer covers fewer
   * shares.
   *
   * Resolves to the wait's result. `result` is the state the proof shows: the holdings and
   * the credit balances of the buyer and of the seller, and the seller's offer. It is the
   * affected state and does not say what was charged. `executionProved` says whether the
   * purchase executed, and `stateBeforeBlock.verified`, when the node proved it, is the state
   * its block started from.
   */
  async purchaseFeeShares(
    options: wasm.ContractPurchaseFeeSharesOptions,
  ): Promise<wasm.ContractPurchaseFeeSharesResult> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.contractPurchaseFeeShares(options);
  }

  /**
   * Claims a fee pot of a contract, signed with a CRITICAL authentication key.
   *
   * - The `moderators` pot is paid out in equal shares to the contract's moderation team (by
   *   the proposal's reward split for an elected contract's seated team), any member of which
   *   may claim it for all of them.
   * - The `owner` pot of a contract without fee shares is paid out whole to the contract
   *   owner, who alone may claim it.
   * - The `owner` pot of a contract that declares fee shares (protocol version 16) belongs to
   *   the holders of the shares: a claim pays the identity that signs it what its own holding
   *   is owed, whenever it is owed something. `feeShareHolding` tells what that is before the
   *   claim is sent (`state.owed(contract)`).
   *
   * A pot is paid out whole at most once per epoch, and a claim of nothing is refused.
   *
   * The result is one of two shapes, told apart by `result.sharedOwnerPot`. A pot paid out
   * whole proves the balance of every recipient the contract names, or of the claimant alone
   * for a seated elected team. A contract that shares its owner pot gives the state of that
   * pot and of the claimant's holding (`ContractSharedOwnerPotClaimResult`), with
   * `sharedOwnerPot.payout` saying what the wait established about the payout: `'holding'`,
   * `'wholePotOrHolding'` or `'notEstablished'`. Its three `lastClaim` fields are absent when
   * the pot was never paid out whole. Which shape it is follows from what the network held
   * when it took the claim, not from the contract the caller read.
   *
   * No result names an amount the claim paid: no proof gives one. It is the state the claim
   * left, and `sharedOwnerPot.owed` is what the holding is owed in that state, 0 right after
   * a claim.
   */
  async claimFees(options: wasm.ContractClaimFeesOptions): Promise<wasm.ContractClaimFeesResult> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.contractClaimFees(options);
  }
}
