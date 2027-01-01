/**
 * Forwarding cases of `platform.ts` (native module `DashSdkPlatform`), run by
 * `tests/forwarding.test.ts`.
 */
import { forward, I, M, W } from '../helpers/forwarding';
import type { ForwardCase } from '../helpers/forwarding';

const proTxHash = 'ab'.repeat(32);
const transitionHash = 'cd'.repeat(32);
const ownerId = '5DbLwAxGBzUzo81VewMUwn4b5P4bpv9FNFybi25XB5Bk';

const transaction = {
  hash: transitionHash,
  code: 0,
  executed: true,
  gasUsed: '12345',
  resultData: '',
  type: 'IdentityCreditTransfer',
  ownerId,
};

const blocks = {
  proved: true,
  blocks: [
    {
      height: '18446744073709551615',
      hash: 'ee'.repeat(32),
      timeMs: '1700000000000',
      coreChainLockedHeight: 2_000_000,
      appHash: 'ff'.repeat(32),
      proposerProTxHash: proTxHash,
      transactions: [transaction],
    },
  ],
};

const statusByHash = {
  proved: true,
  status: 'inBlock',
  blockHeight: '100',
  blockHash: 'ee'.repeat(32),
  blockTimeMs: '1700000000000',
  transaction,
  height: null,
  error: null,
  nodeHeight: null,
};

// JSON text as the SDKs give it, with a 64-bit number past 2^53 that a
// parsed value could not hold: the text must reach the caller unchanged.
const epochs = '[{"first_block_height":18446744073709551615,"index":1,"protocol_version":11}]';
const currentEpoch = '{"first_block_height":18446744073709551615,"index":1,"protocol_version":11}';

/** The calls of `platform.ts`, over the native module `DashSdkPlatform`. */
export const cases: ForwardCase[] = [
  // Protocol and version
  forward('getProtocolVersionUpgradeState', [M], 'getProtocolVersionUpgradeState', [M], '{"upgrades":[]}'),
  forward(
    'getProtocolVersionUpgradeState',
    [M],
    'getProtocolVersionUpgradeState',
    [M],
    null,
    'no JSON from the Kotlin SDK resolves null',
  ),
  forward(
    'getProtocolVersionUpgradeVoteStatus',
    [M, proTxHash, 5],
    'getProtocolVersionUpgradeVoteStatus',
    [M, proTxHash, 5],
    `[{"pro_tx_hash":"${proTxHash}","version":11}]`,
  ),
  forward(
    'getProtocolVersionUpgradeVoteStatus',
    [M, null, null],
    'getProtocolVersionUpgradeVoteStatus',
    [M, null, null],
    '[]',
    'null start and count are passed as null, for the SDK defaults',
  ),
  forward('protocolVersionInfo', [M], 'protocolVersionInfo', [M], {
    verifiedVersion: null,
    effectiveVersion: 11,
    maximumSupportedVersion: 12,
    newerProtocolAvailable: false,
    zeroPriceIsFree: null,
  }),

  // Epochs and blocks
  forward('getEpochsInfo', [M, { count: 1, ascending: true }], 'getEpochsInfo', [M, { count: 1, ascending: true }], epochs),
  forward(
    'getEpochsInfo',
    [M, { startEpoch: 5, count: 2, ascending: false }],
    'getEpochsInfo',
    [M, { startEpoch: 5, count: 2, ascending: false }],
    epochs,
    'with a start epoch',
  ),
  forward('getCurrentEpoch', [M], 'getCurrentEpoch', [M], currentEpoch),
  forward('getCurrentEpoch', [M], 'getCurrentEpoch', [M], null, 'no epoch yet, from the Kotlin SDK'),
  forward(
    'getFinalizedEpochInfos',
    [M, { ascending: true }],
    'getFinalizedEpochInfos',
    [M, { ascending: true }],
    epochs,
  ),
  forward(
    'getEvonodesProposedEpochBlocksByIds',
    [M, 5, [proTxHash]],
    'getEvonodesProposedEpochBlocksByIds',
    [M, 5, [proTxHash]],
    `[{"count":3,"pro_tx_hash":"${proTxHash}"}]`,
  ),
  forward(
    'getEvonodesProposedEpochBlocksByRange',
    [M, { epoch: 100, limit: 5, startAfter: proTxHash, orderAscending: true }],
    'getEvonodesProposedEpochBlocksByRange',
    [M, { epoch: 100, limit: 5, startAfter: proTxHash, orderAscending: true }],
    '[]',
    'the iOS fields',
  ),
  forward(
    'getEvonodesProposedEpochBlocksByRange',
    [M, { epoch: 100, startAt: proTxHash }],
    'getEvonodesProposedEpochBlocksByRange',
    [M, { epoch: 100, startAt: proTxHash }],
    '[]',
    'the Android fields',
  ),
  forward('getBlocks', [M, '1', 10], 'getBlocks', [M, '1', 10], blocks),
  forward(
    'getBlocks',
    [M, '1', 11],
    'getBlocks',
    [M, '1', 11],
    blocks,
    'a count the node refuses is passed unchanged',
  ),
  forward('getOwnerTransactionsInBlock', [M, '42', ownerId], 'getOwnerTransactionsInBlock', [M, '42', ownerId], {
    proved: true,
    height: '42',
    transactions: [transaction],
  }),

  // System
  forward('getStatus', [M], 'getStatus', [M], '{"version":{"protocol":{"drive":{"current":11}}}}'),
  forward('getTotalCreditsInPlatform', [M], 'getTotalCreditsInPlatform', [M], '18446744073709551615'),
  forward('getTotalCreditsInPlatform', [M], 'getTotalCreditsInPlatform', [M], null, 'none from the Kotlin SDK'),
  forward('getCurrentQuorumsInfo', [M], 'getCurrentQuorumsInfo', [M], '{"quorums":[]}'),
  forward('getPrefundedSpecializedBalance', [M, ownerId], 'getPrefundedSpecializedBalance', [M, ownerId], '1000'),
  forward(
    'getPrefundedSpecializedBalance',
    [M, ownerId],
    'getPrefundedSpecializedBalance',
    [M, ownerId],
    '{"balance":18446744073709551615}',
    'the Kotlin SDK JSON text',
  ),
  forward('getPrefundedSpecializedBalance', [M, ownerId], 'getPrefundedSpecializedBalance', [M, ownerId], null, 'none'),
  forward(
    'getRecentStateTransitionStatus',
    [M, transitionHash],
    'getRecentStateTransitionStatus',
    [M, transitionHash],
    { proved: false, status: 'pending', height: null, error: null, nodeHeight: '9' },
  ),
  forward(
    'getStateTransitionStatusByHash',
    [M, transitionHash],
    'getStateTransitionStatusByHash',
    [M, transitionHash],
    statusByHash,
  ),

  // The SDK
  forward('getSdkStatus', [M], 'getSdkStatus', [M], {
    version: '3.0.0',
    network: 'testnet',
    mode: 'adaptive',
    quorumSource: 'spv',
    quorumCount: 12,
  }),
  forward('quorumSource', [M], 'quorumSource', [M], 'trusted'),
  forward('setQuorumMode', [M, 'spv'], 'setQuorumMode', [M, 'spv'], undefined),
  forward('sdkVersion', [], 'sdkVersion', [], '3.0.0'),
  forward('hasShielded', [], 'hasShielded', [], true),

  // Keychain and keystore
  forward('keychainService', [], 'keychainService', [], 'org.dashfoundation.wallet'),
  forward('listKeychainItems', ['org.dashfoundation.wallet'], 'listKeychainItems', ['org.dashfoundation.wallet'], [
    {
      service: 'org.dashfoundation.wallet',
      account: `privkey_${I}_0`,
      createdAtMs: '1700000000000',
      modifiedAtMs: null,
      accessibleLevel: 'dk',
      synchronizable: false,
      label: null,
      itemDescription: null,
      comment: null,
      creator: null,
      genericMetadata: '{}',
      genericDataBytes: 2,
    },
  ]),
  forward('listWalletStorageEntryNames', [M], 'listWalletStorageEntryNames', [M], [`mnemonic.${W}`]),

  // Local data
  forward('getDataStatistics', [M], 'getDataStatistics', [M], {
    identities: '1',
    documents: '0',
    contracts: '2',
    tokenBalances: '0',
  }),
  forward('countDataCategory', [M, 'identities'], 'countDataCategory', [M, 'identities'], '3'),
  forward('clearDataCategory', [M, 'tokens'], 'clearDataCategory', [M, 'tokens'], null),
  forward('clearAllData', [M], 'clearAllData', [M], null),
  forward('storageCounts', [M], 'storageCounts', [M], [{ model: 'PersistentWallet', count: '1' }]),

  // Wallets in memory
  forward('inMemorySummary', [M, W], 'inMemorySummary', [M, W], {
    identitiesCount: 1,
    watchedCount: 0,
    lastScannedIndex: 1,
    trackedAssetLocksCount: 0,
  }),
  forward('inMemoryIdentityIds', [M, W], 'inMemoryIdentityIds', [M, W], [I]),
  forward('inMemoryWatchedIdentityIds', [M, W], 'inMemoryWatchedIdentityIds', [M, W], []),
  forward('inMemoryIdentityStates', [M, W], 'inMemoryIdentityStates', [M, W], [
    { identityId: I, index: 0, watched: false, status: 'active' },
  ]),
  forward('listWalletIdsAtomic', [M], 'listWalletIdsAtomic', [M], [W]),
  forward('platformAddressSyncConfigSnapshot', [M], 'platformAddressSyncConfigSnapshot', [M], {
    intervalSeconds: '30',
    watchListSize: 2,
    lastEventUnixSeconds: '0',
  }),
  forward(
    'platformAddressSyncConfigSnapshot',
    [M],
    'platformAddressSyncConfigSnapshot',
    [M],
    null,
    'none read',
  ),
  forward('identitySyncConfigSnapshot', [M], 'identitySyncConfigSnapshot', [M], {
    intervalSeconds: '60',
    queueDepth: 0,
  }),
  forward('coreWalletState', [M, W], 'coreWalletState', [M, W], { syncedHeight: 10, lastProcessedHeight: 9 }),
  forward('identityWalletState', [M, W], 'identityWalletState', [M, W], { lastScannedIndex: 1, scanPending: false }),
  forward('platformAddressProviderState', [M, W], 'platformAddressProviderState', [M, W], {
    initialized: true,
    accountsWatched: 1,
    foundCount: 3,
    knownBalancesCount: 2,
    watermarkHeight: 100,
  }),
  forward('trackedAssetLocksInMemory', [M, W], 'trackedAssetLocksInMemory', [M, W], [
    {
      outpointTxid: 'aa'.repeat(32),
      outpointVout: 0,
      lockType: 2,
      status: 1,
      registrationIndex: 0,
      instantLockPresent: true,
      chainLockHeight: 0,
      identityRecipient: null,
      identityRecipientUnassigned: true,
    },
  ]),
  forward('instantSendLockTxids', [M, W], 'instantSendLockTxids', [M, W], ['aa'.repeat(32)]),
  forward('identityManagerOutOfWalletIds', [M, W], 'identityManagerOutOfWalletIds', [M, W], [I]),
  forward('identityManagerWalletIdentities', [M, W], 'identityManagerWalletIdentities', [M, W], [
    { registrationIndex: 0, identityId: I },
  ]),
];
