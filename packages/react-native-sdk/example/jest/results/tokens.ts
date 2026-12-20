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
  tokenPendingGroupActions: [GROUP_ACTION],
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
