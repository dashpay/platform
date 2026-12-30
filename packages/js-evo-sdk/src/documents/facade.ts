import * as wasm from '../wasm.js';
import type { EvoSDK } from '../sdk.js';

export class DocumentsFacade {
  private sdk: EvoSDK;

  constructor(sdk: EvoSDK) {
    this.sdk = sdk;
  }

  // Query many documents
  async query(query: wasm.DocumentsQuery): Promise<Map<string, wasm.Document | undefined>> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getDocuments(query);
  }

  async queryWithProof(
    query: wasm.DocumentsQuery,
  ): Promise<wasm.ProofMetadataResponseTyped<
    Map<string, wasm.Document | undefined>
  >> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getDocumentsWithProofInfo(query);
  }

  /**
   * Chained document query — a provable semi-join:
   * `SELECT * FROM <outerDocumentType> WHERE $id IN
   *   (SELECT <joinProperty> FROM <innerDocumentType> WHERE ...)`.
   *
   * "Posts I liked" in one verified round trip: inner `like` through
   * its byLiker-style index, join `postId`, outer `post`. Both halves
   * ride ONE merged proof — a single quorum-signed state root by
   * construction — and the outer query is re-derived and checked
   * against the proven inner values, so the responding node cannot
   * steer the join. Paginate on the inner query with a range clause on
   * the join property.
   */
  async chained(query: wasm.ChainedDocumentsQuery): Promise<wasm.ChainedDocumentsResult> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getChainedDocuments(query);
  }

  async chainedWithProof(
    query: wasm.ChainedDocumentsQuery,
  ): Promise<wasm.ProofMetadataResponseTyped<wasm.ChainedDocumentsResult>> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getChainedDocumentsWithProofInfo(query);
  }

  /**
   * Composite document query: a page plus the sub-queries derived from
   * it (by-id joins, indexed lookups, grouped counts, siblings), in ONE
   * verified round trip.
   *
   * A feed page in a single call: the posts, their like counts, the
   * posts they quote, their authors' profiles, and the viewer's own
   * likes on them. Everything rides ONE merged proof under one
   * quorum-signed state root, and every sub-query is re-derived from
   * the proven page, so the responding node cannot substitute, omit,
   * or inject a sub-result. Paginate with a range clause on the page's
   * ordering property.
   */
  async composite(query: wasm.CompositeDocumentsQuery): Promise<wasm.CompositeDocumentsResult> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getCompositeDocuments(query);
  }

  async compositeWithProof(
    query: wasm.CompositeDocumentsQuery,
  ): Promise<wasm.ProofMetadataResponseTyped<wasm.CompositeDocumentsResult>> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getCompositeDocumentsWithProofInfo(query);
  }

  /**
   * A page of a document's history, at most `limit` entries. A query without a selector
   * starts at the first retained revision, as `startAtMs: 0` does. Below Platform protocol
   * version 15 only a `startAtMs` query is served, and the result has no `lifecycle`.
   */
  async history(query: wasm.DocumentHistoryQuery): Promise<wasm.DocumentHistoryResult> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getDocumentHistory(query);
  }

  async historyWithProof(
    query: wasm.DocumentHistoryQuery,
  ): Promise<wasm.ProofMetadataResponseTyped<wasm.DocumentHistoryResult>> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getDocumentHistoryWithProofInfo(query);
  }

  async get(contractId: wasm.IdentifierLike, type: string, documentId: wasm.IdentifierLike):
    Promise<wasm.Document | undefined> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getDocument(contractId, type, documentId);
  }

  /**
   * Fetch a document with the values Platform draws for it at random
   * (`generatedFrom: sys.random`), as soon as they can be known. That is
   * before the next block writes them: the values are computed here from the
   * seed the quorum signed, and both are verified. Call it as soon as the
   * document was created: asked later about one that lost its values, it can
   * only tell if the document says when it was created (`$createdAt` or
   * `$createdAtBlockHeight`).
   *
   * Values given early hold once the next block is committed, which writes the
   * same ones into the document, or none at all where it cannot. Do not show
   * them as final before that: fetch the document again (`get`) once that block
   * is there and compare it.
   *
   * Rejects when they cannot be read within `timeoutMs`, when the document lost
   * them (an error of the name `RandomValuesNotWritten`), and when they are not
   * written yet and the network runs a protocol version newer than this SDK
   * knows.
   */
  async waitForRandomValues(
    contractId: wasm.IdentifierLike,
    type: string,
    documentId: wasm.IdentifierLike,
    timeoutMs: number,
  ): Promise<wasm.Document> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.waitForRandomValues(contractId, type, documentId, timeoutMs);
  }

  async getWithProof(
    contractId: wasm.IdentifierLike,
    type: string,
    documentId: wasm.IdentifierLike,
  ): Promise<wasm.ProofMetadataResponseTyped<wasm.Document | undefined>> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getDocumentWithProofInfo(contractId, type, documentId);
  }

  /**
   * Creates a document and resolves to the confirmed Document as Platform
   * committed it, consensus-populated system fields included — keep this
   * instance when you later intend to delete an indexOnly document whose
   * type requires `$createdAt`. A document of a contested index joins a
   * contest: `options.contestFund` is the most, in credits, it pays into it.
   * For an indexOnly type the proof shows the document's entry at the proof's
   * block, not that this create wrote it: no stronger proof exists for one.
   */
  async create(options: wasm.DocumentCreateOptions): Promise<wasm.Document> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.documentCreate(options);
  }

  /**
   * The prefunded voting balance a create of `document` states to join the
   * contest it enters (a DPNS name, a moderation charter): the contested index
   * and the fund to join it now, which from protocol version 14 doubles once
   * the contest holds 250 contenders and again for every 50 more. Undefined
   * when the document joins no contest. {@link create} states it itself; a
   * transition built by hand passes it as `prefundedVotingBalance` to
   * `new DocumentCreateTransition`. Its `credits` alone is what the Rust SDK's
   * `contest_fund_to_join` returns; this is its `prefunded_voting_balance_to_join`.
   */
  async contestFundToJoin(
    document: wasm.Document,
  ): Promise<wasm.PrefundedVotingBalance | undefined> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getContestFundToJoin(document);
  }

  /**
   * Replaces a document with new data and resolves once Platform confirms it.
   *
   * Pass the document with its `revision` already increased by one: the
   * revision this replace writes is the stored revision + 1, and the SDK
   * sends the revision as given. A document from {@link get} carries the
   * stored revision. One still at revision 1 is sent as a create instead:
   * the create derives a new document ID, so it can succeed and leave the
   * original unchanged.
   *
   * @example
   * const document = await sdk.documents.get(contractId, 'card', documentId);
   * if (document?.revision === undefined) throw new Error('no stored revision');
   * document.revision += 1n;
   * document.properties = { ...document.properties, name: 'New name' };
   * await sdk.documents.replace({ document, identityKey, signer });
   *
   * To write a document another identity owns, where the document type's
   * `permissions` grant it the action, pass `signerIdentityId` with that
   * identity's `identityKey` and `signer`.
   */
  async replace(options: wasm.DocumentReplaceOptions): Promise<void> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.documentReplace(options);
  }

  /**
   * Deletes a document and resolves once the proof shows it gone at the
   * proof's block. It does not show that this delete removed it: an earlier
   * delete, or a document that never existed, leaves the same proof.
   * A delete carries no revision: pass the document as fetched.
   *
   * To write a document another identity owns, where the document type's
   * `permissions` grant it the action, pass `signerIdentityId` with that
   * identity's `identityKey` and `signer`.
   */
  async delete(options: wasm.DocumentDeleteOptions): Promise<void> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.documentDelete(options);
  }

  /**
   * Erases a chunk of the retained revisions of an already deleted document.
   *
   * A document with more retained revisions than one transition may remove
   * needs several calls. The first must be signed by the document's owner, or
   * on a document type with `permissions` by an identity a rule grants
   * `erase`, named as `identityId`, and commits the document to erasure; any
   * identity may sign the ones after it.
   * Read `history` to see how many revisions are left.
   */
  async erase(options: wasm.DocumentEraseOptions): Promise<void> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.documentErase(options);
  }

  /**
   * Transfers a document to `options.recipientId` and resolves once Platform confirms it.
   * Every transfer clears the document's price. A transfer to the document's
   * current owner keeps the owner, clears the price, increases the revision and
   * records the transfer in any `$transferredAt*` field the type requires, which
   * takes a listed document off sale. The document type must be
   * transferable (`transferable: 1`). Platform refuses the transfer with a
   * duplicate unique index error if the type has a unique index that includes
   * `$ownerId` and the document has a value for every property of that index.
   *
   * Pass the document with its `revision` already increased by one: the
   * revision this transfer writes is the stored revision + 1, and the SDK
   * sends the revision as given. A document from {@link get} carries the
   * stored revision.
   *
   * @example
   * const document = await sdk.documents.get(contractId, 'card', documentId);
   * if (document?.revision === undefined) throw new Error('no stored revision');
   * document.revision += 1n;
   * await sdk.documents.transfer({ document, recipientId, identityKey, signer });
   *
   * To write a document another identity owns, where the document type's
   * `permissions` grant it the action, pass `signerIdentityId` with that
   * identity's `identityKey` and `signer`; the recipient becomes the owner.
   */
  async transfer(options: wasm.DocumentTransferOptions): Promise<void> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.documentTransfer(options);
  }

  /**
   * Buys a document listed for sale at `options.price` and waits for a verified document state.
   * On a type with permissions, the buyer must own the document at or after the requested
   * revision. At that revision it must be unlisted; a later revision may be listed again.
   * A transfer can leave the same state, so resolution is not a receipt that this purchase
   * executed or paid `options.price`.
   *
   * Pass the document with its `revision` already increased by one: the
   * revision this purchase writes is the stored revision + 1, and the SDK
   * sends the revision as given. A document from {@link get} carries the
   * stored revision.
   *
   * @example
   * const document = await sdk.documents.get(contractId, 'card', documentId);
   * if (document?.revision === undefined) throw new Error('no stored revision');
   * document.revision += 1n;
   * await sdk.documents.purchase({ document, buyerId, price, identityKey, signer });
   */
  async purchase(options: wasm.DocumentPurchaseOptions): Promise<void> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.documentPurchase(options);
  }

  /**
   * Sets the sale price of a document and resolves once Platform confirms it.
   * A price of 0 does not take the document off sale: it stays listed, and
   * from protocol version 16 anyone may buy it for 0 credits. To take it off
   * sale, {@link transfer} it to its current owner, which clears the price, if
   * its type is transferable.
   *
   * Pass the document with its `revision` already increased by one: the
   * revision this price update writes is the stored revision + 1, and the SDK
   * sends the revision as given. A document from {@link get} carries the
   * stored revision.
   *
   * @example
   * const document = await sdk.documents.get(contractId, 'card', documentId);
   * if (document?.revision === undefined) throw new Error('no stored revision');
   * document.revision += 1n;
   * await sdk.documents.setPrice({ document, price: 5000000n, identityKey, signer });
   *
   * To write a document another identity owns, where the document type's
   * `permissions` grant it the action, pass `signerIdentityId` with that
   * identity's `identityKey` and `signer`.
   */
  async setPrice(options: wasm.DocumentSetPriceOptions): Promise<void> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.documentSetPrice(options);
  }

  async count(query: wasm.DocumentsQuery): Promise<Map<string, bigint>> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getDocumentsCount(query);
  }

  async countWithProof(
    query: wasm.DocumentsQuery,
  ): Promise<wasm.ProofMetadataResponseTyped<Map<string, bigint>>> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getDocumentsCountWithProofInfo(query);
  }

  async sum(
    query: wasm.DocumentsQuery,
    sumProperty: string,
  ): Promise<Map<string, bigint>> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getDocumentsSum(query, sumProperty);
  }

  async sumWithProof(
    query: wasm.DocumentsQuery,
    sumProperty: string,
  ): Promise<wasm.ProofMetadataResponseTyped<Map<string, bigint>>> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getDocumentsSumWithProofInfo(query, sumProperty);
  }

  async average(
    query: wasm.DocumentsQuery,
    averageProperty: string,
  ): Promise<Map<string, { count: bigint; sum: bigint }>> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getDocumentsAverage(query, averageProperty);
  }

  async averageWithProof(
    query: wasm.DocumentsQuery,
    averageProperty: string,
  ): Promise<wasm.ProofMetadataResponseTyped<Map<string, { count: bigint; sum: bigint }>>> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getDocumentsAverageWithProofInfo(query, averageProperty);
  }

  /**
   * Rank groups by an aggregate and return the top (or bottom) `limit` of
   * them. Requires protocol version 14 and a contract index declaring the
   * matching ranked keyword.
   */
  async ranked(query: wasm.DocumentsRankedQuery): Promise<wasm.DocumentsRankedResult> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getDocumentsRanked(query);
  }

  async rankedWithProof(
    query: wasm.DocumentsRankedQuery,
  ): Promise<wasm.ProofMetadataResponseTyped<wasm.DocumentsRankedResult>> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getDocumentsRankedWithProofInfo(query);
  }

  /**
   * Return the groups whose aggregate falls inside a bound. Same ranked
   * indexes as {@link ranked}, bounded by value rather than by position.
   */
  async having(query: wasm.DocumentsHavingQuery): Promise<wasm.DocumentsHavingResult> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getDocumentsHaving(query);
  }

  async havingWithProof(
    query: wasm.DocumentsHavingQuery,
  ): Promise<wasm.ProofMetadataResponseTyped<wasm.DocumentsHavingResult>> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.getDocumentsHavingWithProofInfo(query);
  }
}
