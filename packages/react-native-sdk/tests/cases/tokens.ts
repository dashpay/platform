/**
 * Forwarding cases of `tokens.ts` (native module `DashSdkTokens`), run by
 * `tests/forwarding.test.ts`.
 */
import { C, forward, I, M, W } from '../helpers/forwarding';
import type { ForwardCase } from '../helpers/forwarding';
import type { BatchIntent } from '../../src/types';
import type {
  BatchResult,
  ExecuteBatchArgs,
  GetTokenPreProgrammedDistributionsArgs,
  StoredTokenHistoryEvent,
  TokenBurnArgs,
  TokenClaimArgs,
  TokenCoSignConfigUpdateArgs,
  TokenEmergencyActionArgs,
  TokenFrozenIdentityArgs,
  TokenMintArgs,
  TokenPurchaseArgs,
  TokenSetPriceArgs,
  TokenSetPriceTiersArgs,
  TokenTransferArgs,
  TokenUpdateConfigArgs,
  WalletWriteEvidenceResult,
} from '../../src/tokens';

/** A token id, a group action id and an identity other than `I`. */

/** The evidence of a write's one wait, as both native modules give it, under the write's step. */
const written = (step: string): WalletWriteEvidenceResult => ({
  kind: 'available',
  steps: [
    {
      step,
      wait: {
        kind: 'waited',
        evidence: {
          guarantee: { type: 'affectedState' },
          executionProved: true,
          ownerBalance: '5000',
          metadata: {
            height: '44',
            coreChainLockedHeight: 7,
            epoch: 3,
            timeMs: '1800000000044',
            protocolVersion: 16,
            chainId: 'dash-test-1',
          },
          receipt: { blockHeight: '44', code: 0, gasUsed: '2100' },
          stateBeforeBlock: { type: 'notInResponse' },
        },
      },
    },
  ],
});

const T = 'ee'.repeat(32);
const A = 'ab'.repeat(32);
const R = 'cd'.repeat(32);

const target = { identityId: I, contractId: C, tokenPosition: 0 };

const transfer: TokenTransferArgs = { ...target, recipientId: R, amount: '18446744073709551615', signingKeyId: 0 };
const mint: TokenMintArgs = {
  ...target,
  amount: '1000',
  publicNote: 'airdrop',
  groupAction: { kind: 'propose', position: 1 },
  signingKeyId: 0,
};
const burn: TokenBurnArgs = { ...target, amount: '5', signingKeyId: 0 };
const frozen: TokenFrozenIdentityArgs = {
  ...target,
  frozenIdentityId: R,
  groupAction: { kind: 'signExisting', position: 1, actionId: A, actionIsProposer: false },
  signingKeyId: 0,
};
const emergency: TokenEmergencyActionArgs = { ...target, publicNote: null, signingKeyId: 0 };
const claim: TokenClaimArgs = { ...target, distributionType: 'oncePerIdentity', signingKeyId: 0 };
const setPrice: TokenSetPriceArgs = { ...target, pricePerToken: '0', signingKeyId: 0 };
const tiers: TokenSetPriceTiersArgs = {
  ...target,
  tiers: [{ minimumAmount: '1', pricePerToken: '100' }, { minimumAmount: '10', pricePerToken: '90' }],
};
const purchase: TokenPurchaseArgs = { ...target, amount: '10', expectedTotalCost: '900', signingKeyId: 0 };
const maxSupply: TokenUpdateConfigArgs = { ...target, change: { kind: 'maxSupply', maxSupply: null }, signingKeyId: 0 };
const maxSupplySet: TokenUpdateConfigArgs = {
  ...target,
  change: { kind: 'maxSupply', maxSupply: '18446744073709551615' },
  signingKeyId: 0,
};
const destinationRemoved: TokenUpdateConfigArgs = {
  ...target,
  change: { kind: 'newTokensDestinationIdentity', identityId: null },
  signingKeyId: 0,
};
const mainGroupRemoved: TokenUpdateConfigArgs = {
  ...target,
  change: { kind: 'mainControlGroup', position: null },
  signingKeyId: 0,
};
/** A missing `maxSupply` with a `$nullFields` the caller passed: the list is dropped, so native refuses it. */
const maxSupplyMissing = {
  ...target,
  change: { kind: 'maxSupply', $nullFields: ['maxSupply'] },
  signingKeyId: 0,
} as unknown as TokenUpdateConfigArgs;

/**
 * `value` as the native module receives it: with `$nullFields` naming its
 * `null` fields, so iOS, where React Native drops them, can read them
 * (`src/internal/null-fields.ts`).
 */
function withNulls<T extends object>(value: T, ...fields: string[]): T {
  return { ...value, $nullFields: fields };
}
const conventions: TokenUpdateConfigArgs = {
  ...target,
  change: {
    kind: 'conventions',
    decimals: 2,
    localizations: { en: { shouldCapitalize: true, singularForm: 'coin', pluralForm: 'coins' } },
  },
  signingKeyId: 0,
};
const takers: TokenUpdateConfigArgs = {
  ...target,
  change: { kind: 'actionTakers', item: 'manualMinting', takers: { kind: 'group', position: 0 } },
  groupAction: { kind: 'none' },
  signingKeyId: 0,
};
const coSign: TokenCoSignConfigUpdateArgs = {
  ...target,
  proposedChange: { ffiTag: 0, payloadJson: '{"newMaxSupply":"5000"}' },
  groupPosition: 0,
  actionId: A,
};

const balances = { [I]: '995', [R]: '5' };
const pending = { kind: 'pending' };
const applied = { kind: 'applied', contractJson: '{"id":"x"}', serialization: null };
const page = {
  entries: [
    {
      documentId: A,
      actorId: I,
      createdAtMs: '1766000000000',
      blockHeight: '12',
      event: { kind: 'mint', amount: '1000', recipientId: R, note: null },
    },
  ],
  nextStartAfter: null,
};
const action = {
  actionId: A,
  type: 'mint',
  proposer: I,
  tokenContractPosition: 0,
  closed: false,
  params: { amount: '1000', recipient: R, publicNote: null },
};
const storedToken = {
  rowId: `${C}0000000000000000`,
  contractId: C,
  position: 0,
  name: 'coin',
  description: null,
  baseSupply: '100',
  maxSupply: null,
  decimals: 2,
  isPaused: false,
  tradeMode: 'NotTradeable',
  mainControlGroupPosition: null,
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
  canManuallyBurn: true,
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

/** The largest start time the public type allows: iOS takes it, Android refuses it. */
const lateStart: GetTokenPreProgrammedDistributionsArgs = { tokenId: T, startTimeMs: '18446744073709551615' };

/** One stored history row of `storedToken`, as native returns it. */
const storedHistoryEvent: StoredTokenHistoryEvent = {
  id: '3f2a1c9e-0000-4000-8000-000000000001',
  eventType: 'mint',
  transactionId: null,
  blockHeight: '12',
  coreBlockHeight: null,
  fromIdentity: null,
  toIdentity: I,
  performedByIdentity: I,
  amount: '100',
  balanceBefore: '0',
  balanceAfter: '100',
  eventDescription: null,
  eventTimestampMs: '1766000000000',
  createdAtMs: '1766000000001',
};

/** A batch of every item kind, with the optional fields given where the SDKs take them. */
const batch: ExecuteBatchArgs = {
  identityId: I,
  items: [
    {
      kind: 'documentCreate',
      contractId: C,
      documentType: 'note',
      properties: '{"message":"hi","count":18446744073709551615}',
      entropy: 'ef'.repeat(32),
      payment: { tokenContractPosition: 0, maximumTokenCost: '10', gasFeesPaidBy: 'contractOwner' },
      contestFund: '1000',
    },
    { kind: 'documentReplace', contractId: C, documentType: 'note', documentId: A, properties: '{}' },
    { kind: 'documentDelete', contractId: C, documentType: 'note', documentId: A, payment: null },
    { kind: 'documentTransfer', contractId: C, documentType: 'note', documentId: A, recipientId: R },
    { kind: 'documentUpdatePrice', contractId: C, documentType: 'note', documentId: A, price: '5' },
    { kind: 'documentPurchase', contractId: C, documentType: 'note', documentId: A, price: '5' },
    { kind: 'tokenMint', contractId: C, tokenPosition: 0, amount: '1', group: { kind: 'propose', position: 1 } },
    { kind: 'tokenBurn', contractId: C, tokenPosition: 0, amount: '1', publicNote: 'burn' },
    { kind: 'tokenTransfer', contractId: C, tokenPosition: 0, amount: '1', recipientId: R },
    {
      kind: 'tokenFreeze',
      contractId: C,
      tokenPosition: 0,
      frozenIdentityId: R,
      group: { kind: 'confirm', position: 1, actionId: A },
    },
    { kind: 'tokenUnfreeze', contractId: C, tokenPosition: 0, frozenIdentityId: R },
    { kind: 'tokenDestroyFrozenFunds', contractId: C, tokenPosition: 0, frozenIdentityId: R },
    { kind: 'tokenClaim', contractId: C, tokenPosition: 0, distribution: 'perpetual' },
    { kind: 'tokenEmergencyAction', contractId: C, tokenPosition: 0, action: 'pause' },
    {
      kind: 'tokenSetPrice',
      contractId: C,
      tokenPosition: 0,
      pricing: { kind: 'setPrices', tiers: [{ minimumAmount: '1', pricePerToken: '100' }] },
    },
    { kind: 'tokenSetPrice', contractId: C, tokenPosition: 0, pricing: null },
    { kind: 'tokenDirectPurchase', contractId: C, tokenPosition: 0, amount: '10', totalAgreedPrice: '900' },
  ],
};

/** `batch` as the native module receives it: each item with a `null` field names it in `$nullFields`. */
const batchAsSent: ExecuteBatchArgs = {
  ...batch,
  items: batch.items.map((item) => {
    if (item.kind === 'documentDelete') {
      return withNulls(item, 'payment');
    }
    if (item.kind === 'tokenSetPrice' && item.pricing === null) {
      return withNulls(item, 'pricing');
    }
    return item;
  }),
};

/** A batch the wallet signed and holds, as native sends it. */
const pendingIntent: BatchIntent = {
  intentId: A,
  attempts: [{ id: A, form: 'split' }],
  state: { type: 'unresolved' },
  mayStillExecute: true,
  neverSent: null,
  wallet: {
    identityId: I,
    firstContract: C,
    nonces: [{ contractId: C, first: '7', last: '8' }],
    heldNonces: [{ contractId: C, first: '7', last: '8' }],
    consumedNonces: [],
    notesSpentElsewhere: [],
  },
};

const includedIntent: BatchIntent = {
  ...pendingIntent,
  state: {
    type: 'included',
    attemptId: A,
    receipt: { blockHeight: '18446744073709551615', code: 0, gasUsed: '-1' },
  },
  mayStillExecute: false,
  neverSent: false,
};

const batchResult: BatchResult = {
  items: [
    {
      itemIndex: 0,
      kind: { type: 'documentCreate' },
      entries: [
        {
          key: { type: 'document', contractId: C, documentType: 'note', documentId: A, contested: false },
          state: { type: 'value', value: { type: 'document', json: '{"message":"hi"}' } },
        },
      ],
    },
    {
      itemIndex: 1,
      kind: { type: 'other', tag: 255, json: '{"tag":255,"type":"other","wire_tag":40}' },
      entries: [{ key: { type: 'tokenBalance', tokenId: T, identityId: I }, state: { type: 'absent' } }],
    },
  ],
  batchEntries: [
    {
      key: { type: 'identityCreditBalance', identityId: I },
      state: { type: 'value', value: { type: 'credits', credits: '18446744073709551615' } },
    },
  ],
  guarantee: { type: 'affectedState' },
  ownerBalance: '1000',
  metadata: {
    height: '42',
    coreChainLockedHeight: 7,
    epoch: 3,
    timeMs: '1766000000000',
    protocolVersion: 16,
    chainId: 'dashmate_local',
  },
  receipt: { blockHeight: '42', code: 0, gasUsed: '1200' },
  intent: includedIntent,
  stateBeforeBlock: {
    type: 'verified',
    items: [
      {
        itemIndex: 0,
        kind: { type: 'documentCreate' },
        entries: [
          {
            key: { type: 'document', contractId: C, documentType: 'note', documentId: A, contested: false },
            state: { type: 'absent' },
          },
        ],
      },
    ],
    batchEntries: [],
    ownerBalance: null,
    metadata: {
      height: '41',
      coreChainLockedHeight: 7,
      epoch: 3,
      timeMs: '1765999999000',
      protocolVersion: 16,
      chainId: 'dashmate_local',
    },
  },
};

/** The calls of `tokens.ts`, over the native module `DashSdkTokens`. */
export const cases: ForwardCase[] = [
  // Identity token sync
  forward('startIdentityTokenSync', [M], 'startIdentityTokenSync', [M], undefined),
  forward('stopIdentityTokenSync', [M], 'stopIdentityTokenSync', [M], undefined),
  forward('isIdentityTokenSyncRunning', [M], 'isIdentityTokenSyncRunning', [M], true),
  forward('isIdentityTokenSyncing', [M], 'isIdentityTokenSyncing', [M], false),
  forward('setIdentityTokenSyncInterval', [M, '60'], 'setIdentityTokenSyncInterval', [M, '60'], undefined),
  forward('lastIdentityTokenSyncUnixSeconds', [M, I], 'lastIdentityTokenSyncUnixSeconds', [M, I], '0'),
  forward('syncIdentityTokensNow', [M], 'syncIdentityTokensNow', [M], undefined),
  forward('registerIdentityForTokenSync', [M, I, [T]], 'registerIdentityForTokenSync', [M, I, [T]], undefined),
  forward('registerIdentityForTokenSync', [M, I, []], 'registerIdentityForTokenSync', [M, I, []], undefined, 'no tokens'),
  forward('unregisterIdentityForTokenSync', [M, I], 'unregisterIdentityForTokenSync', [M, I], undefined),
  forward('updateWatchedTokensForTokenSync', [M, I, [T]], 'updateWatchedTokensForTokenSync', [M, I, [T]], undefined),
  forward('identityTokenSyncState', [M, I], 'identityTokenSyncState', [M, I], {
    rows: [{ identityId: I, tokenId: T, contractId: C, balance: '7', identityContractNonce: '2' }],
    lastSyncUnixSeconds: '1766000000',
  }),
  forward('identityTokenSyncState', [M, I], 'identityTokenSyncState', [M, I], null, 'no cached state'),
  forward('allIdentityTokenSyncRows', [M], 'allIdentityTokenSyncRows', [M], []),

  // Stored rows
  forward('storedTokens', [M], 'storedTokens', [M], [storedToken]),
  forward('storedTokenBalances', [M, I], 'storedTokenBalances', [M, I], []),
  forward(
    'storedTokenHistoryEvents',
    [M, storedToken.rowId],
    'storedTokenHistoryEvents',
    [M, storedToken.rowId],
    [storedHistoryEvent],
  ),
  forward(
    'storedTokenHistoryEvents',
    [M, storedToken.rowId],
    'storedTokenHistoryEvents',
    [M, storedToken.rowId],
    [],
    "a token row of another network: native's empty list unchanged",
  ),

  // Token ids
  forward('calculateTokenId', [M, C, 0], 'calculateTokenId', [M, C, 0], T),
  forward('calculateTokenId', [M, C, 70000], 'calculateTokenId', [M, C, 70000], null, 'a position native refuses is passed unchanged'),

  // Token actions
  forward('tokenTransfer', [M, W, transfer], 'tokenTransfer', [M, W, transfer], balances),
  forward('tokenTransfer', [M, W, transfer], 'tokenTransfer', [M, W, transfer], null, 'Android with no balances'),
  forward('tokenMint', [M, W, mint], 'tokenMint', [M, W, mint], {}),
  forward('tokenBurn', [M, W, burn], 'tokenBurn', [M, W, burn], { [I]: '995' }),
  forward('tokenFreeze', [M, W, frozen], 'tokenFreeze', [M, W, frozen], undefined),
  forward('tokenUnfreeze', [M, W, frozen], 'tokenUnfreeze', [M, W, frozen], undefined),
  forward('tokenDestroyFrozenFunds', [M, W, frozen], 'tokenDestroyFrozenFunds', [M, W, frozen], undefined),
  forward('tokenPause', [M, W, emergency], 'tokenPause', [M, W, emergency], undefined),
  forward('tokenResume', [M, W, emergency], 'tokenResume', [M, W, emergency], undefined),
  forward('tokenClaim', [M, W, claim], 'tokenClaim', [M, W, claim], undefined),
  forward('tokenSetPrice', [M, W, setPrice], 'tokenSetPrice', [M, W, setPrice], undefined),
  forward('tokenSetPriceTiers', [M, W, tiers], 'tokenSetPriceTiers', [M, W, tiers], undefined),
  forward('tokenPurchase', [M, W, purchase], 'tokenPurchase', [M, W, purchase], undefined),
  forward(
    'tokenUpdateConfig',
    [M, W, maxSupply],
    'tokenUpdateConfig',
    [M, W, { ...maxSupply, change: withNulls(maxSupply.change, 'maxSupply') }],
    applied,
    'null removes the max supply',
  ),
  forward(
    'tokenUpdateConfig',
    [M, W, maxSupplySet],
    'tokenUpdateConfig',
    [M, W, maxSupplySet],
    applied,
    'a max supply',
  ),
  forward(
    'tokenUpdateConfig',
    [M, W, destinationRemoved],
    'tokenUpdateConfig',
    [M, W, { ...destinationRemoved, change: withNulls(destinationRemoved.change, 'identityId') }],
    applied,
    'null removes the new tokens destination',
  ),
  forward(
    'tokenUpdateConfig',
    [M, W, mainGroupRemoved],
    'tokenUpdateConfig',
    [M, W, { ...mainGroupRemoved, change: withNulls(mainGroupRemoved.change, 'position') }],
    applied,
    'null removes the main control group',
  ),
  forward(
    'tokenUpdateConfig',
    [M, W, maxSupplyMissing],
    'tokenUpdateConfig',
    [M, W, { ...target, change: { kind: 'maxSupply' }, signingKeyId: 0 }],
    applied,
    'a missing max supply with a list the caller passed',
  ),
  forward('tokenUpdateConfig', [M, W, conventions], 'tokenUpdateConfig', [M, W, conventions], pending, 'conventions'),
  forward('tokenUpdateConfig', [M, W, takers], 'tokenUpdateConfig', [M, W, takers], pending, 'action takers'),
  forward('tokenCoSignConfigUpdate', [M, W, coSign], 'tokenCoSignConfigUpdate', [M, W, coSign], {
    kind: 'appliedNotRefreshed',
    minimumVersion: 3,
    reason: 'no fetch at the confirmation height',
  }),

  // Token actions with the evidence of their wait
  forward('tokenTransferWithWaitResult', [M, W, transfer], 'tokenTransferWithWaitResult', [M, W, transfer], {
    value: balances,
    evidence: written('token_transfer'),
  }),
  forward('tokenMintWithWaitResult', [M, W, mint], 'tokenMintWithWaitResult', [M, W, mint], {
    value: {},
    evidence: written('token_mint'),
  }),
  forward('tokenBurnWithWaitResult', [M, W, burn], 'tokenBurnWithWaitResult', [M, W, burn], {
    value: null,
    evidence: written('token_burn'),
  }, 'Android with no balances'),
  forward('tokenFreezeWithWaitResult', [M, W, frozen], 'tokenFreezeWithWaitResult', [M, W, frozen], written('token_freeze')),
  forward(
    'tokenUnfreezeWithWaitResult',
    [M, W, frozen],
    'tokenUnfreezeWithWaitResult',
    [M, W, frozen],
    written('token_unfreeze'),
  ),
  forward(
    'tokenDestroyFrozenFundsWithWaitResult',
    [M, W, frozen],
    'tokenDestroyFrozenFundsWithWaitResult',
    [M, W, frozen],
    written('token_destroy_frozen_funds'),
  ),
  forward('tokenPauseWithWaitResult', [M, W, emergency], 'tokenPauseWithWaitResult', [M, W, emergency], written('token_pause')),
  forward(
    'tokenResumeWithWaitResult',
    [M, W, emergency],
    'tokenResumeWithWaitResult',
    [M, W, emergency],
    written('token_resume'),
  ),
  forward('tokenClaimWithWaitResult', [M, W, claim], 'tokenClaimWithWaitResult', [M, W, claim], written('token_claim')),
  forward(
    'tokenSetPriceWithWaitResult',
    [M, W, setPrice],
    'tokenSetPriceWithWaitResult',
    [M, W, setPrice],
    written('token_set_price'),
  ),
  forward(
    'tokenSetPriceTiersWithWaitResult',
    [M, W, tiers],
    'tokenSetPriceTiersWithWaitResult',
    [M, W, tiers],
    written('token_set_price'),
  ),
  forward(
    'tokenPurchaseWithWaitResult',
    [M, W, purchase],
    'tokenPurchaseWithWaitResult',
    [M, W, purchase],
    written('token_direct_purchase'),
  ),
  forward(
    'tokenUpdateConfigWithWaitResult',
    [M, W, maxSupply],
    'tokenUpdateConfigWithWaitResult',
    [M, W, { ...maxSupply, change: withNulls(maxSupply.change, 'maxSupply') }],
    { value: applied, evidence: written('token_config_update') },
    'null removes the max supply, named for iOS as by the plain form',
  ),
  forward(
    'tokenCoSignConfigUpdateWithWaitResult',
    [M, W, coSign],
    'tokenCoSignConfigUpdateWithWaitResult',
    [M, W, coSign],
    { value: pending, evidence: written('token_config_update') },
  ),
  forward(
    'persistProvenTokenBalances',
    [M, { contractId: C, tokenPosition: 0, tokenRowId: storedToken.rowId, balances }],
    'persistProvenTokenBalances',
    [M, { contractId: C, tokenPosition: 0, tokenRowId: storedToken.rowId, balances }],
    undefined,
  ),

  // Group actions
  forward(
    'tokenPendingGroupActions',
    [M, W, { contractId: C, groupContractPosition: 0, status: 'active' }],
    'tokenPendingGroupActions',
    [M, W, { contractId: C, groupContractPosition: 0, status: 'active' }],
    [action],
  ),
  forward(
    'tokenGroupActionSigners',
    [M, W, { contractId: C, groupContractPosition: 0, status: 'closed', actionId: A }],
    'tokenGroupActionSigners',
    [M, W, { contractId: C, groupContractPosition: 0, status: 'closed', actionId: A }],
    [{ identityId: I, power: 1 }],
  ),

  // Token history
  forward('tokenHistory', [M, W, { tokenId: T, kind: 'mint' }], 'tokenHistory', [M, W, { tokenId: T, kind: 'mint' }], page),
  forward(
    'tokenHistoryByIdentity',
    [M, W, { tokenId: T, kind: 'transfer', role: 'subject', identityId: I, startAfter: A, limit: 10 }],
    'tokenHistoryByIdentity',
    [M, W, { tokenId: T, kind: 'transfer', role: 'subject', identityId: I, startAfter: A, limit: 10 }],
    { entries: [], nextStartAfter: null },
  ),
  forward(
    'tokenEmergencyActionHistory',
    [M, W, { tokenId: T, action: 'pause' }],
    'tokenEmergencyActionHistory',
    [M, W, { tokenId: T, action: 'pause' }],
    page,
  ),
  forward(
    'tokenConfigUpdateHistory',
    [M, W, { tokenId: T, changeItemType: 4 }],
    'tokenConfigUpdateHistory',
    [M, W, { tokenId: T, changeItemType: 4 }],
    page,
  ),
  forward('tokenHistoryKindIndexes', ['transfer'], 'tokenHistoryKindIndexes', ['transfer'], {
    byDate: true,
    byActor: true,
    bySubject: true,
  }),

  // Token and group queries
  forward('getIdentityTokenBalances', [M, I, [T]], 'getIdentityTokenBalances', [M, I, [T]], '{"x":18446744073709551615}'),
  forward('getIdentitiesTokenBalances', [M, [I, R], T], 'getIdentitiesTokenBalances', [M, [I, R], T], '{}'),
  forward('getIdentityTokenInfos', [M, { identityId: I }], 'getIdentityTokenInfos', [M, { identityId: I }], '[]'),
  forward('getIdentitiesTokenInfos', [M, [I], T], 'getIdentitiesTokenInfos', [M, [I], T], '[]'),
  forward('getTokenStatuses', [M, [T]], 'getTokenStatuses', [M, [T]], '{"x":{"paused":false}}'),
  forward('getTokenDirectPurchasePrices', [M, [T]], 'getTokenDirectPurchasePrices', [M, [T]], null, 'nothing found'),
  forward('getTokenPerpetualDistributionLastClaim', [M, I, T], 'getTokenPerpetualDistributionLastClaim', [M, I, T], '{}'),
  forward('getTokenTotalSupply', [M, T], 'getTokenTotalSupply', [M, T], '18446744073709551615'),
  forward(
    'getTokenPreProgrammedDistributions',
    [M, { tokenId: T, startTimeMs: '0', startRecipientIncluded: false, limit: 5 }],
    'getTokenPreProgrammedDistributions',
    [M, { tokenId: T, startTimeMs: '0', startRecipientIncluded: false, limit: 5 }],
    '[]',
  ),
  forward(
    'getTokenPreProgrammedDistributions',
    [M, lateStart],
    'getTokenPreProgrammedDistributions',
    [M, lateStart],
    '[]',
    'a start time above 2^63 - 1 is passed unchanged; both SDKs take the full unsigned 64-bit range',
  ),
  forward('getGroupInfo', [M, C, 0], 'getGroupInfo', [M, C, 0], '{"members":{}}'),
  forward(
    'getGroupInfo',
    [M, C, 70000],
    'getGroupInfo',
    [M, C, 70000],
    '{"members":{}}',
    'a position above 65535 is passed unchanged; the SDK refuses it',
  ),
  forward(
    'getGroupInfos',
    [M, { contractId: C, startGroupContractPositionIncluded: true }],
    'getGroupInfos',
    [M, { contractId: C, startGroupContractPositionIncluded: true }],
    '[]',
  ),
  forward(
    'getGroupActions',
    [M, { contractId: C, groupContractPosition: 0, status: 'active', startActionIdIncluded: false }],
    'getGroupActions',
    [M, { contractId: C, groupContractPosition: 0, status: 'active', startActionIdIncluded: false }],
    '[]',
  ),
  forward(
    'getGroupActionSigners',
    [M, { contractId: C, groupContractPosition: 0, status: 'closed', actionId: A }],
    'getGroupActionSigners',
    [M, { contractId: C, groupContractPosition: 0, status: 'closed', actionId: A }],
    '[]',
  ),
  forward('getContractGroupInfo', [M, A], 'getContractGroupInfo', [M, A], {
    ownerId: I,
    adminIds: [],
    name: null,
    description: null,
  }),
  forward('getContractGroupInfo', [M, A], 'getContractGroupInfo', [M, A], null, 'Android, no such group'),

  // Batch transactions
  forward('executeBatch', [M, W, batch], 'executeBatch', [M, W, batchAsSent], batchResult),
  forward(
    'executeBatch',
    [M, W, { ...batch, userFeeIncrease: 2 }],
    'executeBatch',
    [M, W, { ...batchAsSent, userFeeIncrease: 2 }],
    { ...batchResult, receipt: null, ownerBalance: null },
    'a fee increase, and an answer without a receipt',
  ),
  forward('listPendingBatches', [M, W, I], 'listPendingBatches', [M, W, I], [pendingIntent]),
  forward('listPendingBatches', [M, W, I], 'listPendingBatches', [M, W, I], [], 'nothing pending'),
  forward('resolvePendingBatch', [M, W, I, A], 'resolvePendingBatch', [M, W, I, A], includedIntent),
  forward(
    'resolvePendingBatch',
    [M, W, I, A],
    'resolvePendingBatch',
    [M, W, I, A],
    pendingIntent,
    'nothing proved yet',
  ),
];
