/**
 * Forwarding cases of `contracts.ts` (native module `DashSdkContracts`), run
 * by `tests/forwarding.test.ts`. Optional arguments left out reach native as
 * `null`, the value codegen gives an absent nullable argument.
 */
import { C, I, M, W, forward, written } from '../helpers/forwarding';
import type { ForwardCase } from '../helpers/forwarding';

/** A base58 contract id, as the SDKs' queries take it. */
const B58 = 'GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec';
const DOC = '7CSFGeF4WNzgDmx94zwvHkYaG3Dx4XEe5LFsFgJswLbm';
const D = 'ee'.repeat(32);
const CONTRACT_JSON = '{"id":"GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec","version":1}';
const DOCUMENTS_JSON = '{"documents":[],"total_count":0}';

const savedContract = { contractId: C, name: 'coin Token Contract', version: 1, change: 'added' };

const sections = { ownerIdentityId: I, documentSchemasJson: '{}' };
const allSections = {
  ownerIdentityId: I,
  documentSchemasJson: '{"note":{"type":"object"}}',
  tokenSchemasJson: '{"0":{}}',
  groupsJson: '{}',
  keywordsJson: '["notes"]',
  description: 'Notes',
  contractConfigJson: '{"canBeDeleted":false}',
};
const ref = { contractId: C, documentType: 'note', documentId: D };
const fee = {
  owner: '10000000',
  moderators: '100000000',
  feeMultiplier: { knownPermille: '1000', increaseTolerancePercent: 20 },
};
const feeQuoteArgs = {
  serializedContract: '00ff',
  documentType: 'note',
  action: 'create' as const,
  feeMultiplier: fee.feeMultiplier,
};
const reason = { text: 'spam', reasonDocumentId: D };
const lifecycle = {
  state: 'deleted',
  remainingRevisions: '3',
  deletedAtMs: '1700000000000',
  erasingStartedAtMs: '0',
  erasingFromTimeMs: '0',
  erasingFromRevision: '0',
};
const moderationReason = { code: 7, text: 'spam', documents: null, reasonDocumentId: null };
/** 2^64, the first value 64 bits do not hold: a 128-bit value crosses as a decimal string. */
const WIDE = '18446744073709551616';
const feeShareHolding = { shares: 600000, settledIndex: WIDE, unclaimed: '18446744073709551615' };
const feeShareOffer = { shares: 200000, pricePerShare: '18446744073709551615' };
const potState = { credits: '100000000000', lastClaimEpoch: null, lastClaimTimeMs: null, lastClaimantId: null };
const removal = {
  documentId: DOC,
  documentOwnerId: B58,
  moderatorId: B58,
  reason: moderationReason,
  removedAtMs: '1700000000000',
  documentHash: 'ab'.repeat(32),
  restoredBy: null,
  restoredAtMs: null,
  keptFields: { title: { type: 'string', value: 'hello' }, size: { type: 'uint', value: '18446744073709551615' } },
};

/** The calls of `contracts.ts`, over the native module `DashSdkContracts`. */
export const cases: ForwardCase[] = [
  // Data contracts
  forward('fetchDataContract', [M, B58], 'fetchDataContract', [M, B58], CONTRACT_JSON),
  forward('fetchDataContract', [M, B58], 'fetchDataContract', [M, B58], null, 'none found'),
  forward(
    'fetchDataContractWithSerialization',
    [M, B58],
    'fetchDataContractWithSerialization',
    [M, B58],
    { json: CONTRACT_JSON, serialization: '00ff' },
  ),
  forward('loadKnownContracts', [M, [{ contractId: B58, serialization: '00ff' }]], 'loadKnownContracts', [
    M,
    [{ contractId: B58, serialization: '00ff' }],
  ], undefined),
  forward('saveDataContract', [M, B58], 'saveDataContract', [M, B58, null], savedContract, 'no options'),
  forward(
    'saveDataContract',
    [M, B58, { name: 'Mine', minimumVersion: 3 }],
    'saveDataContract',
    [M, B58, { name: 'Mine', minimumVersion: 3 }],
    { ...savedContract, name: 'Mine', version: 3, change: 'updated' },
  ),
  forward('fetchDataContractHistory', [M, B58], 'fetchDataContractHistory', [M, B58, null], '[]', 'no options'),
  forward(
    'fetchDataContractHistory',
    [M, B58, { limit: 10, offset: 0, startAtMs: '1700000000000' }],
    'fetchDataContractHistory',
    [M, B58, { limit: 10, offset: 0, startAtMs: '1700000000000' }],
    '[{"date":1700000000000}]',
  ),
  forward('fetchDataContracts', [M, [B58, DOC]], 'fetchDataContracts', [M, [B58, DOC]], '[]'),
  forward('fetchDataContractsByRange', [M], 'fetchDataContractsByRange', [M, null], '[]', 'no options'),
  forward(
    'fetchDataContractsByRange',
    [M, { limit: 2, startAfter: B58, idsOnly: true }],
    'fetchDataContractsByRange',
    [M, { limit: 2, startAfter: B58, idsOnly: true }],
    null,
  ),
  forward('getTokenContractInfo', [M, B58], 'getTokenContractInfo', [M, B58], '{"contract_id":"x","token_contract_position":0}'),
  forward('documentPropertyConstraints', [M, '00ff', 'note'], 'documentPropertyConstraints', [M, '00ff', 'note'], [
    {
      name: 'positive',
      ruleJson: '{">":["$amount",0]}',
      reads: [{ path: 'amount', kind: 'value' }],
      readsOwner: false,
      readsActor: false,
      readsSystem: [],
      readsStored: false,
      readsTotals: [{ kind: 'countOf', documentType: 'note', property: null, filter: [] }],
      readsReferenced: [],
    },
  ]),
  forward(
    'checkDocumentPropertyConstraints',
    [M, { serializedContract: '00ff', documentType: 'note', propertiesJson: '{}', ownerId: I }],
    'checkDocumentPropertyConstraints',
    [M, { serializedContract: '00ff', documentType: 'note', propertiesJson: '{}', ownerId: I }],
    { rule: 'positive', violation: 'NotMet', message: 'not met' },
  ),
  forward('documentActionFeeQuote', [M, feeQuoteArgs], 'documentActionFeeQuote', [M, feeQuoteArgs], {
    chargedOwner: '10000000',
    chargedModerators: '100000000',
    agreement: fee,
  }),
  forward('documentActionFeeQuote', [M, feeQuoteArgs], 'documentActionFeeQuote', [M, feeQuoteArgs], null, 'not charged'),
  forward('splitDataContractUpdateSource', ['{}'], 'splitDataContractUpdateSource', ['{}'], {
    documents: '{}',
    tokens: null,
    groups: null,
    keywords: null,
    description: null,
    config: null,
    carriesSharedDefinitions: false,
  }),
  forward('createDataContract', [M, W, sections], 'createDataContract', [M, W, sections], C),
  forward('createDataContract', [M, W, allSections], 'createDataContract', [M, W, allSections], C, 'every section'),
  forward(
    'previewDataContractUpdate',
    [M, W, { ...sections, contractId: C }],
    'previewDataContractUpdate',
    [M, W, { ...sections, contractId: C }],
    {
      currentVersion: 1,
      newVersion: 2,
      hasChanges: true,
      documentTypes: { added: ['note'], changed: [] },
      tokens: { added: [], changed: [] },
      groups: { added: [], changed: [] },
      keywordsChanged: false,
      descriptionChanged: false,
      configChanged: false,
      configChangedFields: [],
      moderatorsAdded: [],
      moderatorsRemoved: [],
    },
  ),
  forward(
    'updateDataContract',
    [M, W, { ...sections, contractId: C, expectedCurrentVersion: 1 }],
    'updateDataContract',
    [M, W, { ...sections, contractId: C, expectedCurrentVersion: 1 }],
    C,
  ),
  forward(
    'createDataContractWithWaitResult',
    [M, W, sections],
    'createDataContractWithWaitResult',
    [M, W, sections],
    { value: C, evidence: written('data_contract_create') },
  ),
  forward(
    'updateDataContractWithWaitResult',
    [M, W, { ...sections, contractId: C, expectedCurrentVersion: 1 }],
    'updateDataContractWithWaitResult',
    [M, W, { ...sections, contractId: C, expectedCurrentVersion: 1 }],
    { value: C, evidence: written('data_contract_update') },
  ),

  // Documents: reads
  forward(
    'queryDocuments',
    [M, { contractId: B58, documentType: 'domain', where: '[["normalizedLabel","startsWith","al"]]', limit: 5 }],
    'queryDocuments',
    [M, { contractId: B58, documentType: 'domain', where: '[["normalizedLabel","startsWith","al"]]', limit: 5 }],
    DOCUMENTS_JSON,
  ),
  forward(
    'queryDocuments',
    [M, { contractId: B58, documentType: 'domain', orderBy: '[["$createdAt","asc"]]', limit: 5, startAfter: DOC }],
    'queryDocuments',
    [M, { contractId: B58, documentType: 'domain', orderBy: '[["$createdAt","asc"]]', limit: 5, startAfter: DOC }],
    DOCUMENTS_JSON,
    'the next page, ordered with no where',
  ),
  forward('fetchDocument', [M, B58, 'domain', DOC], 'fetchDocument', [M, B58, 'domain', DOC], '{"$id":"x"}'),
  forward(
    'fetchDocumentHistory',
    [M, { contractId: B58, documentType: 'note', documentId: DOC }],
    'fetchDocumentHistory',
    [M, { contractId: B58, documentType: 'note', documentId: DOC }],
    '{"entries":[],"lifecycle":null}',
  ),
  forward(
    'fetchDocumentHistory',
    [M, { contractId: B58, documentType: 'note', documentId: DOC, filter: { kind: 'startAfter', timeMs: '1', revision: '2' }, limit: 10 }],
    'fetchDocumentHistory',
    [M, { contractId: B58, documentType: 'note', documentId: DOC, filter: { kind: 'startAfter', timeMs: '1', revision: '2' }, limit: 10 }],
    null,
    'with a filter',
  ),
  forward('documentLifecycle', [M, B58, 'note', DOC], 'documentLifecycle', [M, B58, 'note', DOC], lifecycle),
  forward(
    'countDocuments',
    [M, { contractId: B58, documentType: 'note', groupBy: '["owner"]', limit: -1 }],
    'countDocuments',
    [M, { contractId: B58, documentType: 'note', groupBy: '["owner"]', limit: -1 }],
    '{"counts":{"":3}}',
  ),
  forward(
    'sumDocuments',
    [M, { contractId: B58, documentType: 'note', property: 'amount' }],
    'sumDocuments',
    [M, { contractId: B58, documentType: 'note', property: 'amount' }],
    '{"grouped":false,"sums":{"":"12"}}',
  ),
  forward(
    'averageDocuments',
    [M, { contractId: B58, documentType: 'note', property: 'amount' }],
    'averageDocuments',
    [M, { contractId: B58, documentType: 'note', property: 'amount' }],
    '{"grouped":false,"averages":{"":{"count":3,"sum":"12","average":"4.0000"}}}',
  ),

  // Documents: transitions
  forward(
    'createDocument',
    [M, W, { ownerIdentityId: I, contractId: C, documentType: 'note', propertiesJson: '{"message":"hi"}', maxContestFund: '0' }],
    'createDocument',
    [M, W, { ownerIdentityId: I, contractId: C, documentType: 'note', propertiesJson: '{"message":"hi"}', maxContestFund: '0' }],
    '{"$id":"x"}',
  ),
  forward(
    'replaceDocument',
    [M, W, { ...ref, ownerIdentityId: I, propertiesJson: '{}' }],
    'replaceDocument',
    [M, W, { ...ref, ownerIdentityId: I, propertiesJson: '{}' }],
    '{"$id":"x","$revision":2}',
  ),
  forward('deleteDocument', [M, W, { ...ref, ownerIdentityId: I }], 'deleteDocument', [M, W, { ...ref, ownerIdentityId: I }], D),
  forward(
    'deleteDocumentByValues',
    [M, W, { ...ref, ownerIdentityId: I, propertiesJson: '{"$createdAt":1}' }],
    'deleteDocumentByValues',
    [M, W, { ...ref, ownerIdentityId: I, propertiesJson: '{"$createdAt":1}' }],
    D,
  ),
  forward(
    'eraseDocument',
    [M, W, { ...ref, submittingIdentityId: I }],
    'eraseDocument',
    [M, W, { ...ref, submittingIdentityId: I }],
    { kind: 'submitted', before: lifecycle, after: { ...lifecycle, state: 'absent', remainingRevisions: '0' } },
  ),
  forward(
    'eraseDocument',
    [M, W, { ...ref, submittingIdentityId: I }],
    'eraseDocument',
    [M, W, { ...ref, submittingIdentityId: I }],
    { kind: 'notSubmitted', reason: 'notNewestOwner', owner: B58, before: null },
    'not submitted',
  ),
  forward(
    'transferDocument',
    [M, W, { ...ref, ownerIdentityId: I, recipientId: W }],
    'transferDocument',
    [M, W, { ...ref, ownerIdentityId: I, recipientId: W }],
    '{"$id":"x"}',
  ),
  forward(
    'setDocumentPrice',
    [M, W, { ...ref, ownerIdentityId: I, price: '18446744073709551615' }],
    'setDocumentPrice',
    [M, W, { ...ref, ownerIdentityId: I, price: '18446744073709551615' }],
    '{"$id":"x","$price":1}',
    'a price above 2^53 stays a string',
  ),
  forward(
    'purchaseDocument',
    [M, W, { ...ref, purchaserId: I, price: '1000' }],
    'purchaseDocument',
    [M, W, { ...ref, purchaserId: I, price: '1000' }],
    '{"$id":"x"}',
  ),

  // What the signer agrees to pay in action fees crosses on every write a type may charge for
  forward(
    'createDocument',
    [M, W, { ownerIdentityId: I, contractId: C, documentType: 'note', propertiesJson: '{}', actionFeeAgreement: fee }],
    'createDocument',
    [M, W, { ownerIdentityId: I, contractId: C, documentType: 'note', propertiesJson: '{}', actionFeeAgreement: fee }],
    '{"$id":"x"}',
    'with an action fee agreement',
  ),
  forward(
    'replaceDocument',
    [M, W, { ...ref, ownerIdentityId: I, propertiesJson: '{}', actionFeeAgreement: fee }],
    'replaceDocument',
    [M, W, { ...ref, ownerIdentityId: I, propertiesJson: '{}', actionFeeAgreement: fee }],
    '{"$id":"x"}',
    'with an action fee agreement',
  ),
  forward(
    'deleteDocument',
    [M, W, { ...ref, ownerIdentityId: I, actionFeeAgreement: fee }],
    'deleteDocument',
    [M, W, { ...ref, ownerIdentityId: I, actionFeeAgreement: fee }],
    D,
    'with an action fee agreement',
  ),
  forward(
    'deleteDocumentByValues',
    [M, W, { ...ref, ownerIdentityId: I, propertiesJson: '{}', actionFeeAgreement: fee }],
    'deleteDocumentByValues',
    [M, W, { ...ref, ownerIdentityId: I, propertiesJson: '{}', actionFeeAgreement: fee }],
    D,
    'with an action fee agreement',
  ),
  forward(
    'transferDocument',
    [M, W, { ...ref, ownerIdentityId: I, recipientId: I, actionFeeAgreement: fee }],
    'transferDocument',
    [M, W, { ...ref, ownerIdentityId: I, recipientId: I, actionFeeAgreement: fee }],
    '{"$id":"x"}',
    'with an action fee agreement',
  ),
  forward(
    'setDocumentPrice',
    [M, W, { ...ref, ownerIdentityId: I, price: '1', actionFeeAgreement: { ...fee, feeMultiplier: null } }],
    'setDocumentPrice',
    [M, W, { ...ref, ownerIdentityId: I, price: '1', actionFeeAgreement: { ...fee, feeMultiplier: null } }],
    '{"$id":"x"}',
    'with an action fee agreement',
  ),
  forward(
    'purchaseDocument',
    [M, W, { ...ref, purchaserId: I, price: '1', actionFeeAgreement: fee }],
    'purchaseDocument',
    [M, W, { ...ref, purchaserId: I, price: '1', actionFeeAgreement: fee }],
    '{"$id":"x"}',
    'with an action fee agreement',
  ),

  // Documents: transitions with the evidence of their wait
  forward(
    'createDocumentWithWaitResult',
    [M, W, { ownerIdentityId: I, contractId: C, documentType: 'note', propertiesJson: '{"message":"hi"}' }],
    'createDocumentWithWaitResult',
    [M, W, { ownerIdentityId: I, contractId: C, documentType: 'note', propertiesJson: '{"message":"hi"}' }],
    { value: '{"$id":"x"}', evidence: written('document_create') },
  ),
  forward(
    'replaceDocumentWithWaitResult',
    [M, W, { ...ref, ownerIdentityId: I, propertiesJson: '{}' }],
    'replaceDocumentWithWaitResult',
    [M, W, { ...ref, ownerIdentityId: I, propertiesJson: '{}' }],
    { value: '{"$id":"x","$revision":2}', evidence: written('document_replace') },
  ),
  forward(
    'deleteDocumentWithWaitResult',
    [M, W, { ...ref, ownerIdentityId: I }],
    'deleteDocumentWithWaitResult',
    [M, W, { ...ref, ownerIdentityId: I }],
    { value: D, evidence: written('document_delete') },
  ),
  forward(
    'eraseDocumentWithWaitResult',
    [M, W, { ...ref, submittingIdentityId: I }],
    'eraseDocumentWithWaitResult',
    [M, W, { ...ref, submittingIdentityId: I }],
    {
      value: { kind: 'submitted', before: lifecycle, after: { ...lifecycle, state: 'absent', remainingRevisions: '0' } },
      evidence: written('document_erase'),
    },
  ),
  forward(
    'eraseDocumentWithWaitResult',
    [M, W, { ...ref, submittingIdentityId: I }],
    'eraseDocumentWithWaitResult',
    [M, W, { ...ref, submittingIdentityId: I }],
    {
      value: { kind: 'notSubmitted', reason: 'notNewestOwner', owner: B58, before: null },
      evidence: { kind: 'available', steps: [] },
    },
    'not submitted: valid evidence with no steps',
  ),
  forward(
    'transferDocumentWithWaitResult',
    [M, W, { ...ref, ownerIdentityId: I, recipientId: W }],
    'transferDocumentWithWaitResult',
    [M, W, { ...ref, ownerIdentityId: I, recipientId: W }],
    { value: '{"$id":"x"}', evidence: written('document_transfer') },
  ),
  forward(
    'setDocumentPriceWithWaitResult',
    [M, W, { ...ref, ownerIdentityId: I, price: '18446744073709551615' }],
    'setDocumentPriceWithWaitResult',
    [M, W, { ...ref, ownerIdentityId: I, price: '18446744073709551615' }],
    { value: '{"$id":"x","$price":1}', evidence: written('document_set_price') },
  ),
  forward(
    'purchaseDocumentWithWaitResult',
    [M, W, { ...ref, purchaserId: I, price: '1000' }],
    'purchaseDocumentWithWaitResult',
    [M, W, { ...ref, purchaserId: I, price: '1000' }],
    { value: '{"$id":"x"}', evidence: written('document_purchase') },
  ),

  // Contract moderation: reads
  forward('contractModerationStatus', [M, B58, DOC], 'contractModerationStatus', [M, B58, DOC, null], null, 'every list'),
  forward(
    'contractModerationStatus',
    [M, B58, DOC, ['banlist', 'warnings']],
    'contractModerationStatus',
    [M, B58, DOC, ['banlist', 'warnings']],
    {
      lists: ['banlist', 'warnings'],
      banned: false,
      banReason: null,
      suspendedUntilMs: null,
      suspensionReason: null,
      warnings: [{ warnedAtMs: '1700000000000', reason: moderationReason }],
    },
  ),
  forward(
    'contractModerationEntries',
    [M, B58, 'suspensions', { startAfter: DOC, limit: 10 }],
    'contractModerationEntries',
    [M, B58, 'suspensions', { startAfter: DOC, limit: 10 }],
    { entries: [{ identityId: DOC, untilMs: '1700000000000', reason: moderationReason, warnings: null }], nextStartAfter: null },
  ),
  forward('contractModerationEntries', [M, B58, 'banlist'], 'contractModerationEntries', [M, B58, 'banlist', null], null, 'first page'),
  forward('contractDocumentRemovals', [M, B58, 'note'], 'contractDocumentRemovals', [M, B58, 'note', null], {
    removals: [removal],
    nextStartAfter: DOC,
  }),
  forward('contractDocumentRemovalsByIds', [M, B58, 'note', [DOC]], 'contractDocumentRemovalsByIds', [M, B58, 'note', [DOC]], {
    removals: [],
    nextStartAfter: null,
  }),
  forward(
    'contractTeamActions',
    [M, B58, 'active', { startAtActionId: DOC, startAtActionIdIncluded: true, limit: 5 }],
    'contractTeamActions',
    [M, B58, 'active', { startAtActionId: DOC, startAtActionIdIncluded: true, limit: 5 }],
    {
      actions: [
        {
          actionId: DOC,
          proposerId: B58,
          proposedAtMs: '1700000000000',
          event: {
            type: 'deleteSettledDocument',
            documentTypeName: 'note',
            documentId: DOC,
            documentLastModifiedAtMs: '1700000000000',
            documentRevision: null,
            reason: moderationReason,
          },
          approvalCount: 1,
        },
      ],
      nextStartAtActionId: null,
      nextStartAtActionIdIncluded: null,
    },
  ),
  forward('contractTeamActionSigners', [M, B58, 'closed', DOC], 'contractTeamActionSigners', [M, B58, 'closed', DOC], {
    signerIds: [B58],
  }),
  forward('contractModerationActionCounts', [M, B58], 'contractModerationActionCounts', [M, B58], {
    counts: [{ identityId: B58, count: '2' }],
  }),
  forward('contractFeePots', [M, B58], 'contractFeePots', [M, B58], { owner: potState, moderators: potState }),

  // Contract moderation: the wallet's actions
  forward('contractFeeClaimEligibility', [M, W, C], 'contractFeeClaimEligibility', [M, W, C], {
    contractId: B58,
    ownerPotClaimants: [B58],
    feeShareOwed: [{ identityId: B58, owed: '7200000' }],
    moderatorsPotClaimants: [],
    moderatorsPotTeam: 'group',
  }),
  forward(
    'claimContractFees',
    [M, W, { claimantIdentityId: I, contractId: C, pot: 'owner' }],
    'claimContractFees',
    [M, W, { claimantIdentityId: I, contractId: C, pot: 'owner' }],
    {
      contractId: B58,
      pot: 'owner',
      potAfterClaim: potState,
      balances: [{ identityId: B58, balance: '5' }],
      sharedOwnerPot: null,
    },
  ),
  forward(
    'claimContractFees',
    [M, W, { claimantIdentityId: I, contractId: C, pot: 'owner' }],
    'claimContractFees',
    [M, W, { claimantIdentityId: I, contractId: C, pot: 'owner' }],
    {
      contractId: B58,
      pot: 'owner',
      potAfterClaim: potState,
      balances: [{ identityId: B58, balance: '5' }],
      sharedOwnerPot: { claimantId: B58, payout: 'holding', holding: feeShareHolding, owed: '0', paidOut: WIDE },
    },
    'a shared owner pot',
  ),
  forward(
    'claimContractFeesWithWaitResult',
    [M, W, { claimantIdentityId: I, contractId: C, pot: 'owner' }],
    'claimContractFeesWithWaitResult',
    [M, W, { claimantIdentityId: I, contractId: C, pot: 'owner' }],
    {
      value: {
        contractId: B58,
        pot: 'owner',
        potAfterClaim: potState,
        balances: [{ identityId: B58, balance: '5' }],
        sharedOwnerPot: { claimantId: B58, payout: 'holding', holding: feeShareHolding, owed: '0', paidOut: WIDE },
      },
      evidence: written('contract_fee_claim'),
    },
    'a shared owner pot, the value as the plain form gives it',
  ),

  // Contract fee shares (protocol version 16)
  forward('contractFeeShareHolding', [M, B58, DOC], 'contractFeeShareHolding', [M, B58, DOC], {
    contractId: B58,
    holding: feeShareHolding,
    potCredits: '18446744073709551615',
    paidOut: WIDE,
  }),
  forward('contractFeeShareHolding', [M, B58, DOC], 'contractFeeShareHolding', [M, B58, DOC], {
    contractId: B58,
    holding: null,
    potCredits: '0',
    paidOut: null,
  }, 'no holding, no fee shares'),
  forward('contractFeeShareHolders', [M, B58], 'contractFeeShareHolders', [M, B58, null], {
    holders: [{ identityId: B58, ...feeShareHolding }],
    nextStartAfter: null,
  }),
  forward(
    'contractFeeShareHolders',
    [M, B58, { startAfter: DOC, limit: 20 }],
    'contractFeeShareHolders',
    [M, B58, { startAfter: DOC, limit: 20 }],
    { holders: [], nextStartAfter: B58 },
    'a later page',
  ),
  forward('contractFeeShareOffers', [M, B58], 'contractFeeShareOffers', [M, B58, null], {
    offers: [{ sellerId: B58, ...feeShareOffer }],
    nextStartAfter: null,
  }),
  forward(
    'contractFeeShareOffers',
    [M, B58, { startAfter: DOC, limit: 0 }],
    'contractFeeShareOffers',
    [M, B58, { startAfter: DOC, limit: 0 }],
    { offers: [], nextStartAfter: null },
    'a limit of 0 passed on as it is',
  ),
  forward('contractFeeShareOffer', [M, B58, DOC], 'contractFeeShareOffer', [M, B58, DOC], {
    sellerId: DOC,
    ...feeShareOffer,
  }),
  forward('contractFeeShareOffer', [M, B58, DOC], 'contractFeeShareOffer', [M, B58, DOC], null, 'no offer'),
  forward(
    'transferFeeShares',
    [M, W, { senderId: I, contractId: C, recipientId: D, shares: 100000 }],
    'transferFeeShares',
    [M, W, { senderId: I, contractId: C, recipientId: D, shares: 100000 }],
    {
      contractId: B58,
      senderId: B58,
      senderHolding: feeShareHolding,
      senderOffer: null,
      recipientId: DOC,
      recipientHolding: feeShareHolding,
    },
  ),
  forward(
    'transferFeeSharesWithWaitResult',
    [M, W, { senderId: I, contractId: C, recipientId: D, shares: 100000 }],
    'transferFeeSharesWithWaitResult',
    [M, W, { senderId: I, contractId: C, recipientId: D, shares: 100000 }],
    {
      value: {
        contractId: B58,
        senderId: B58,
        senderHolding: feeShareHolding,
        senderOffer: null,
        recipientId: DOC,
        recipientHolding: feeShareHolding,
      },
      evidence: written('fee_share_transfer'),
    },
  ),
  forward(
    'transferFeeShares',
    [M, W, { senderId: I, contractId: C, recipientId: I, shares: 0 }],
    'transferFeeShares',
    [M, W, { senderId: I, contractId: C, recipientId: I, shares: 0 }],
    {
      contractId: B58,
      senderId: B58,
      senderHolding: null,
      senderOffer: null,
      recipientId: B58,
      recipientHolding: null,
    },
    'numbers the SDK refuses are passed on as they are',
  ),
  forward(
    'offerFeeShares',
    [M, W, { sellerId: I, contractId: C, shares: 200000, pricePerShare: '1000' }],
    'offerFeeShares',
    [M, W, { sellerId: I, contractId: C, shares: 200000, pricePerShare: '1000' }],
    { contractId: B58, sellerId: B58, offer: feeShareOffer },
  ),
  forward(
    'offerFeeSharesWithWaitResult',
    [M, W, { sellerId: I, contractId: C, shares: 200000, pricePerShare: '1000' }],
    'offerFeeSharesWithWaitResult',
    [M, W, { sellerId: I, contractId: C, shares: 200000, pricePerShare: '1000' }],
    { value: { contractId: B58, sellerId: B58, offer: feeShareOffer }, evidence: written('fee_share_offer') },
  ),
  forward(
    'withdrawFeeShareOffer',
    [M, W, { sellerId: I, contractId: C }],
    'withdrawFeeShareOffer',
    [M, W, { sellerId: I, contractId: C }],
    { contractId: B58, sellerId: B58, offer: null },
  ),
  forward(
    'withdrawFeeShareOfferWithWaitResult',
    [M, W, { sellerId: I, contractId: C }],
    'withdrawFeeShareOfferWithWaitResult',
    [M, W, { sellerId: I, contractId: C }],
    { value: { contractId: B58, sellerId: B58, offer: null }, evidence: written('fee_share_offer_withdrawal') },
  ),
  forward(
    'purchaseFeeShares',
    [M, W, { buyerId: I, contractId: C, sellerId: D, shares: 50000, totalAgreedPrice: '18446744073709551615' }],
    'purchaseFeeShares',
    [M, W, { buyerId: I, contractId: C, sellerId: D, shares: 50000, totalAgreedPrice: '18446744073709551615' }],
    {
      contractId: B58,
      buyerId: B58,
      buyerHolding: feeShareHolding,
      buyerBalance: '18446744073709551615',
      sellerId: DOC,
      sellerHolding: feeShareHolding,
      sellerOffer: feeShareOffer,
      sellerBalance: null,
    },
  ),
  forward(
    'purchaseFeeSharesWithWaitResult',
    [M, W, { buyerId: I, contractId: C, sellerId: D, shares: 50000, totalAgreedPrice: '18446744073709551615' }],
    'purchaseFeeSharesWithWaitResult',
    [M, W, { buyerId: I, contractId: C, sellerId: D, shares: 50000, totalAgreedPrice: '18446744073709551615' }],
    {
      value: {
        contractId: B58,
        buyerId: B58,
        buyerHolding: feeShareHolding,
        buyerBalance: '18446744073709551615',
        sellerId: DOC,
        sellerHolding: feeShareHolding,
        sellerOffer: feeShareOffer,
        sellerBalance: null,
      },
      evidence: written('fee_share_purchase'),
    },
  ),
  forward('contractModerationOffer', [M, W, C], 'contractModerationOffer', [M, W, C], {
    contractId: B58,
    moderatorsTeam: 'group',
    identities: [],
  }),
  forward(
    'moderateContractUser',
    [M, W, { moderatorIdentityId: I, contractId: C, targetIdentityId: D, action: 'suspend', suspendUntilMs: '1700000000000', reason }],
    'moderateContractUser',
    [M, W, { moderatorIdentityId: I, contractId: C, targetIdentityId: D, action: 'suspend', suspendUntilMs: '1700000000000', reason }],
    {
      contractId: B58,
      identityId: DOC,
      status: {
        lists: [],
        banned: null,
        banReason: null,
        suspendedUntilMs: null,
        suspensionReason: null,
        warnings: null,
      },
    },
  ),
  forward(
    'moderateContractUserWithWaitResult',
    [M, W, { moderatorIdentityId: I, contractId: C, targetIdentityId: D, action: 'suspend', suspendUntilMs: '1700000000000', reason }],
    'moderateContractUserWithWaitResult',
    [M, W, { moderatorIdentityId: I, contractId: C, targetIdentityId: D, action: 'suspend', suspendUntilMs: '1700000000000', reason }],
    {
      value: {
        contractId: B58,
        identityId: DOC,
        status: {
          lists: [],
          banned: null,
          banReason: null,
          suspendedUntilMs: null,
          suspensionReason: null,
          warnings: null,
        },
      },
      evidence: written('contract_user_moderation'),
    },
  ),
  forward(
    'deleteContractDocument',
    [M, W, { moderatorIdentityId: I, contractId: C, documentTypeName: 'note', documentId: D, reason }],
    'deleteContractDocument',
    [M, W, { moderatorIdentityId: I, contractId: C, documentTypeName: 'note', documentId: D, reason }],
    { contractId: B58, documentTypeName: 'note', documentId: DOC, removal, documentBytes: '00ff' },
  ),
  forward(
    'deleteContractDocumentWithWaitResult',
    [M, W, { moderatorIdentityId: I, contractId: C, documentTypeName: 'note', documentId: D, reason }],
    'deleteContractDocumentWithWaitResult',
    [M, W, { moderatorIdentityId: I, contractId: C, documentTypeName: 'note', documentId: D, reason }],
    {
      value: { contractId: B58, documentTypeName: 'note', documentId: DOC, removal, documentBytes: '00ff' },
      evidence: written('contract_user_moderation'),
    },
  ),
  forward(
    'restoreContractDocument',
    [M, W, { moderatorIdentityId: I, contractId: C, documentTypeName: 'note', documentBytes: '00ff' }],
    'restoreContractDocument',
    [M, W, { moderatorIdentityId: I, contractId: C, documentTypeName: 'note', documentBytes: '00ff' }],
    { contractId: B58, documentTypeName: 'note', documentId: DOC, removal },
  ),
  forward(
    'restoreContractDocumentWithWaitResult',
    [M, W, { moderatorIdentityId: I, contractId: C, documentTypeName: 'note', documentBytes: '00ff' }],
    'restoreContractDocumentWithWaitResult',
    [M, W, { moderatorIdentityId: I, contractId: C, documentTypeName: 'note', documentBytes: '00ff' }],
    {
      value: { contractId: B58, documentTypeName: 'note', documentId: DOC, removal },
      evidence: written('contract_user_moderation'),
    },
  ),
  forward(
    'changeContractDocumentFields',
    [M, W, { moderatorIdentityId: I, contractId: C, documentTypeName: 'note', documentId: D, fieldsJson: '{"title":""}', reason }],
    'changeContractDocumentFields',
    [M, W, { moderatorIdentityId: I, contractId: C, documentTypeName: 'note', documentId: D, fieldsJson: '{"title":""}', reason }],
    { contractId: B58, documentTypeName: 'note', documentId: DOC, revision: '2', documentJson: '{}' },
  ),
  forward(
    'changeContractDocumentFieldsWithWaitResult',
    [M, W, { moderatorIdentityId: I, contractId: C, documentTypeName: 'note', documentId: D, fieldsJson: '{"title":""}', reason }],
    'changeContractDocumentFieldsWithWaitResult',
    [M, W, { moderatorIdentityId: I, contractId: C, documentTypeName: 'note', documentId: D, fieldsJson: '{"title":""}', reason }],
    {
      value: { contractId: B58, documentTypeName: 'note', documentId: DOC, revision: '2', documentJson: '{}' },
      evidence: written('contract_user_moderation'),
    },
  ),
  forward(
    'proposeSettledContractDocumentDeletion',
    [M, W, { moderatorIdentityId: I, contractId: C, documentTypeName: 'note', documentId: D, reason: { text: '' } }],
    'proposeSettledContractDocumentDeletion',
    [M, W, { moderatorIdentityId: I, contractId: C, documentTypeName: 'note', documentId: D, reason: { text: '' } }],
    { contractId: B58, actionId: DOC, status: 'active' },
  ),
  forward(
    'proposeSettledContractDocumentDeletionWithWaitResult',
    [M, W, { moderatorIdentityId: I, contractId: C, documentTypeName: 'note', documentId: D, reason: { text: '' } }],
    'proposeSettledContractDocumentDeletionWithWaitResult',
    [M, W, { moderatorIdentityId: I, contractId: C, documentTypeName: 'note', documentId: D, reason: { text: '' } }],
    { value: { contractId: B58, actionId: DOC, status: 'active' }, evidence: written('contract_user_moderation') },
  ),
  forward(
    'approveContractTeamAction',
    [M, W, { moderatorIdentityId: I, contractId: C, actionId: D }],
    'approveContractTeamAction',
    [M, W, { moderatorIdentityId: I, contractId: C, actionId: D }],
    { contractId: B58, actionId: DOC, status: 'closed' },
  ),
  forward(
    'approveContractTeamActionWithWaitResult',
    [M, W, { moderatorIdentityId: I, contractId: C, actionId: D }],
    'approveContractTeamActionWithWaitResult',
    [M, W, { moderatorIdentityId: I, contractId: C, actionId: D }],
    { value: { contractId: B58, actionId: DOC, status: 'closed' }, evidence: written('contract_user_moderation') },
  ),

  // Private document entries
  forward(
    'readPrivateDocumentEntries',
    [M, W, { contractId: C, documentTypeName: 'note', maxPages: 4 }],
    'readPrivateDocumentEntries',
    [M, W, { contractId: C, documentTypeName: 'note', maxPages: 4 }],
    {
      entries: [
        {
          position: '0',
          blockHeight: '10',
          blockTimeMs: '1700000000000',
          direction: 'received',
          walletIdentityId: I,
          walletKeyId: 3,
          recipientIdentityId: I,
          authMode: 'deniableMac',
          claimedSenderIdentityId: W,
          claimedSenderKeyId: 2,
          commitment: 'ab'.repeat(32),
          payload: 'properties',
          propertiesJson: '{"message":"hi"}',
        },
      ],
      cursorPosition: '1',
      provedTotalCount: '1',
      restarted: false,
      pagesRead: 1,
      rejectedCount: 0,
      identityCount: 1,
      unscannedKeyCount: 0,
      complete: true,
    },
  ),
  forward('privateDocumentRecipientKeys', [M, I], 'privateDocumentRecipientKeys', [M, I], [{ keyId: 4, purpose: 1 }]),
  forward('privateDocumentCreateFee', [M, C, 'note'], 'privateDocumentCreateFee', [M, C, 'note', null], '25000000', 'one entry'),
  forward('privateDocumentCreateFee', [M, C, 'note', 3], 'privateDocumentCreateFee', [M, C, 'note', 3], '75000000'),
  forward(
    'createPrivateDocumentEntry',
    [M, W, { contractId: C, documentTypeName: 'note', senderIdentityId: I, recipientIdentityId: W, recipientKeyId: 4, auth: 'anonymous', propertiesJson: '{}' }],
    'createPrivateDocumentEntry',
    [M, W, { contractId: C, documentTypeName: 'note', senderIdentityId: I, recipientIdentityId: W, recipientKeyId: 4, auth: 'anonymous', propertiesJson: '{}' }],
    { commitment: 'ab'.repeat(32), senderKeyId: 2 },
  ),
  forward(
    'createPrivateDocumentEntryWithWaitResult',
    [M, W, { account: 1, contractId: C, documentTypeName: 'note', senderIdentityId: I, recipientIdentityId: W, recipientKeyId: 4, auth: 'deniableMac', propertiesJson: '{}' }],
    'createPrivateDocumentEntryWithWaitResult',
    [M, W, { account: 1, contractId: C, documentTypeName: 'note', senderIdentityId: I, recipientIdentityId: W, recipientKeyId: 4, auth: 'deniableMac', propertiesJson: '{}' }],
    { value: { commitment: 'ab'.repeat(32), senderKeyId: 2 }, evidence: written('private_document_create') },
  ),

  // GroveDB
  forward('groveDbPathElements', [M, ['60'], ['20', '40']], 'groveDbPathElements', [M, ['60'], ['20', '40']], '[]'),
];
