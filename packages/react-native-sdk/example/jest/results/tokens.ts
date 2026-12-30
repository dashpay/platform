/**
 * What the native mock resolves with in `__tests__/Coverage.test.tsx`, per
 * call of the package's `tokens.ts`, where a screen's fill-in reads the result
 * (a list, an object). Every call not listed in any `results/*.ts` resolves
 * `null`.
 */
const contractId = 'cc'.repeat(32);
const identityId = 'bb'.repeat(32);
const actionId = 'ab'.repeat(32);

export const STORED_TOKEN = {
  rowId: `${contractId}0000000000000000`,
  contractId,
  position: 0,
  name: 'coin',
  description: null,
  baseSupply: '100',
  maxSupply: null,
  decimals: 2,
  isPaused: false,
  tradeMode: 'NotTradeable',
  mainControlGroupPosition: 0,
  newTokensDestinationIdentity: null,
  mintingAllowChoosingDestination: true,
  allowTransferToFrozenBalance: true,
  keepsTransferHistory: true,
  keepsFreezingHistory: true,
  keepsMintingHistory: true,
  keepsBurningHistory: true,
  keepsDirectPricingHistory: true,
  keepsDirectPurchaseHistory: true,
  canManuallyMint: true,
  canManuallyBurn: false,
  canFreeze: false,
  canUnfreeze: false,
  canDestroyFrozenFunds: false,
  hasEmergencyActions: false,
  canChangeMaxSupply: true,
  canChangeConventions: false,
  canChangeTradeMode: false,
  hasDistribution: false,
  createdAtMs: '1766000000000',
  lastUpdatedAtMs: '1766000000000',
};

export const GROUP_ACTION = {
  actionId,
  type: 'mint',
  proposer: identityId,
  tokenContractPosition: 0,
  closed: false,
  params: { amount: '1000', recipient: identityId, publicNote: null },
};

/** A batch the wallet signed and holds, unresolved. */
export const PENDING_BATCH = {
  intentId: actionId,
  attempts: [{ id: actionId, form: 'split' }],
  state: { type: 'unresolved' },
  mayStillExecute: true,
  neverSent: null,
  wallet: {
    identityId,
    firstContract: contractId,
    nonces: [{ contractId, first: '7', last: '8' }],
    heldNonces: [{ contractId, first: '7', last: '8' }],
    consumedNonces: [],
    notesSpentElsewhere: [],
  },
};

/** The same batch, settled: a block holds it and it executed. */
export const SETTLED_BATCH = {
  ...PENDING_BATCH,
  state: {
    type: 'included',
    attemptId: actionId,
    receipt: { blockHeight: '42', code: 0, gasUsed: '1200' },
  },
  mayStillExecute: false,
  neverSent: false,
};

export const BATCH_RESULT = {
  items: [
    {
      itemIndex: 0,
      kind: { type: 'tokenTransfer' },
      entries: [
        {
          key: { type: 'tokenBalance', tokenId: 'ee'.repeat(32), identityId },
          state: { type: 'value', value: { type: 'tokenAmount', amount: '995' } },
        },
      ],
    },
  ],
  batchEntries: [],
  guarantee: { type: 'affectedState' },
  ownerBalance: '1000',
  metadata: {
    height: '42',
    coreChainLockedHeight: 7,
    epoch: 3,
    timeMs: '1766000000000',
    protocolVersion: 16,
    chainId: 'local',
  },
  receipt: { blockHeight: '42', code: 0, gasUsed: '1200' },
  intent: SETTLED_BATCH,
};

/** The evidence of a write's one wait, under its step (`WalletWriteEvidenceResult`). */
const written = (step: string) => ({
  kind: 'available',
  steps: [
    {
      step: step,
      wait: {
        kind: 'waited',
        evidence: {
          guarantee: { type: 'affectedState' },
          executionProved: true,
          ownerBalance: null,
          metadata: {
            height: '44',
            coreChainLockedHeight: 900,
            epoch: 3,
            timeMs: '1766000000000',
            protocolVersion: 16,
            chainId: 'dashmate_local',
          },
          receipt: { blockHeight: '44', code: 0, gasUsed: '2100' },
          stateBeforeBlock: { type: 'notInResponse' },
        },
      },
    },
  ],
});

export const RESULTS: Readonly<Record<string, unknown>> = {
  storedTokens: [STORED_TOKEN],
  storedTokenBalances: [
    {
      tokenId: '1'.repeat(32),
      identityId,
      balance: '995',
      frozen: false,
      tokenName: 'coin',
      tokenSymbol: null,
      tokenDecimals: 2,
      tokenRowId: STORED_TOKEN.rowId,
      lastUpdatedMs: '1766000000000',
      lastSyncedAtMs: null,
    },
  ],
  storedTokenHistoryEvents: [],
  calculateTokenId: 'ee'.repeat(32),
  tokenTransfer: { [identityId]: '995' },
  tokenTransferWithWaitResult: { value: { [identityId]: '995' }, evidence: written('token_transfer') },
  tokenMintWithWaitResult: { value: { [identityId]: '1000' }, evidence: written('token_mint') },
  tokenBurnWithWaitResult: { value: { [identityId]: '995' }, evidence: written('token_burn') },
  tokenFreezeWithWaitResult: written('token_freeze'),
  tokenUnfreezeWithWaitResult: written('token_unfreeze'),
  tokenDestroyFrozenFundsWithWaitResult: written('token_destroy_frozen_funds'),
  tokenPauseWithWaitResult: written('token_pause'),
  tokenResumeWithWaitResult: written('token_resume'),
  tokenClaimWithWaitResult: written('token_claim'),
  tokenSetPriceWithWaitResult: written('token_set_price'),
  tokenSetPriceTiersWithWaitResult: written('token_set_price'),
  tokenPurchaseWithWaitResult: written('token_direct_purchase'),
  tokenPendingGroupActions: [GROUP_ACTION],
  executeBatch: BATCH_RESULT,
  listPendingBatches: [PENDING_BATCH],
  resolvePendingBatch: SETTLED_BATCH,
  tokenGroupActionSigners: [{ identityId, power: 1 }],
  tokenHistory: {
    entries: [
      {
        documentId: actionId,
        actorId: identityId,
        createdAtMs: '1766000000000',
        blockHeight: '12',
        event: { kind: 'mint', amount: '1000', recipientId: identityId, note: null },
      },
    ],
    nextStartAfter: null,
  },
};
