/**
 * What the native mock resolves with in `__tests__/Coverage.test.tsx`, per
 * call of the package's `contracts.ts`, where a screen's fill-in reads the
 * result (a list, an object). Every call not listed in any `results/*.ts`
 * resolves `null`.
 */
import { written } from './evidence';

/** A base58 id, as the SDKs' contract and identity ids come back in these results. */
const B58 = 'GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec';

export const RESULTS: Readonly<Record<string, unknown>> = {
  eraseDocumentWithWaitResult: {
    value: { kind: 'notSubmitted', reason: 'notNewestOwner', owner: 'GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec', before: null },
    evidence: { kind: 'available', steps: [] },
  },
  createDocumentWithWaitResult: { value: '{"$id":"x"}', evidence: written('document_create') },
  createPrivateDocumentEntryWithWaitResult: {
    value: { commitment: 'ab'.repeat(32), senderKeyId: 2 },
    evidence: written('private_document_create'),
  },
  splitDataContractUpdateSource: {
    documents: '{}',
    tokens: null,
    groups: null,
    keywords: null,
    description: null,
    config: null,
    carriesSharedDefinitions: false,
  },
  privateDocumentRecipientKeys: [{ keyId: 4, purpose: 1 }],
  readPrivateDocumentEntries: {
    entries: [],
    cursorPosition: '0',
    provedTotalCount: null,
    restarted: false,
    pagesRead: 1,
    rejectedCount: 0,
    identityCount: 1,
    unscannedKeyCount: 0,
    complete: true,
  },
  contractModerationEntries: { entries: [], nextStartAfter: null },
  contractFeeShareHolders: { holders: [], nextStartAfter: null },
  contractFeeShareOffers: { offers: [], nextStartAfter: null },
  contractDocumentRemovals: { removals: [], nextStartAfter: null },
  contractDocumentRemovalsByIds: { removals: [], nextStartAfter: null },
  contractTeamActions: {
    actions: [],
    nextStartAtActionId: null,
    nextStartAtActionIdIncluded: null,
  },
  // The fee share and moderation writes' twins: their value as the plain forms give it, and one waited step.
  transferFeeSharesWithWaitResult: {
    value: { contractId: B58, senderId: B58, senderHolding: null, senderOffer: null, recipientId: B58, recipientHolding: null },
    evidence: written('fee_share_transfer'),
  },
  offerFeeSharesWithWaitResult: {
    value: { contractId: B58, sellerId: B58, offer: { shares: 200000, pricePerShare: '10' } },
    evidence: written('fee_share_offer'),
  },
  withdrawFeeShareOfferWithWaitResult: {
    value: { contractId: B58, sellerId: B58, offer: null },
    evidence: written('fee_share_offer_withdrawal'),
  },
  purchaseFeeSharesWithWaitResult: {
    value: { contractId: B58, buyerId: B58, buyerHolding: null, sellerId: B58, sellerHolding: null, sellerOffer: null },
    evidence: written('fee_share_purchase'),
  },
  moderateContractUserWithWaitResult: {
    value: { contractId: B58, targetIdentityId: B58, status: null },
    evidence: written('contract_user_moderation'),
  },
  deleteContractDocumentWithWaitResult: {
    value: { contractId: B58, documentTypeName: 'note', documentId: B58, removal: null, documentBytes: '00ff' },
    evidence: written('contract_user_moderation'),
  },
  restoreContractDocumentWithWaitResult: {
    value: { contractId: B58, documentTypeName: 'note', documentId: B58, removal: null },
    evidence: written('contract_user_moderation'),
  },
  changeContractDocumentFieldsWithWaitResult: {
    value: { contractId: B58, documentTypeName: 'note', documentId: B58, revision: '2', documentJson: '{}' },
    evidence: written('contract_user_moderation'),
  },
  proposeSettledContractDocumentDeletionWithWaitResult: {
    value: { contractId: B58, actionId: 'ab'.repeat(32), status: 'active' },
    evidence: written('contract_user_moderation'),
  },
  approveContractTeamActionWithWaitResult: {
    value: { contractId: B58, actionId: 'ab'.repeat(32), status: 'closed' },
    evidence: written('contract_user_moderation'),
  },
};
