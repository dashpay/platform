/**
 * Forwarding cases of `sync.ts` (native module `DashSdkSync`), run by
 * `tests/forwarding.test.ts`.
 */
import { forward, M, W, written } from '../helpers/forwarding';
import type { ForwardCase } from '../helpers/forwarding';

const PRO_TX = '12'.repeat(32);
const VOTING_KEY_ID = '34'.repeat(20);

export const spvConfig = {
  dataDir: '/data/files/spv/testnet',
  peers: ['192.0.2.1:19999'],
  restrictToConfiguredPeers: true,
  userAgent: 'example/1.0',
  startFromHeight: 1_200_000,
};

const headers = { state: 'syncing', currentHeight: 1_200_000, targetHeight: 1_250_000, percentage: 0.96 };
export const progress = {
  overallState: 'syncing',
  overallPercentage: 0.5,
  headers,
  filterHeaders: null,
  filters: null,
  masternodes: null,
};

const banInfo = [
  { address: 'https://192.0.2.5:443', banned: true, banCount: 2, bannedUntilMs: '1766000000000', reason: 'timeout' },
  { address: 'https://192.0.2.6:443', banned: false, banCount: 0, bannedUntilMs: null, reason: null },
];

const platformEvent = {
  syncUnixSeconds: '1766000000',
  passId: '12',
  walletResults: [{
    walletId: W,
    success: true,
    foundCount: 3,
    absentCount: 17,
    checkpointHeight: '100',
    newSyncHeight: '250',
    newSyncTimestamp: '1765999990',
    lastKnownRecentBlock: '248',
    errorMessage: null,
  }],
};

export const masternode = {
  proTxHash: PRO_TX,
  hasRegistration: true,
  registrationHeight: 900_000,
  orderIndex: 0,
  typeIndex: 1,
  isEvonode: true,
  revoked: false,
  revocationReason: 0,
  status: 0,
  txCount: 2,
  collateralTxid: '56'.repeat(32),
  collateralVout: 1,
  ownerKeyHash: '78'.repeat(20),
  votingKeyHash: VOTING_KEY_ID,
  serviceAddress: '192.0.2.7:19999',
  platformHTTPPort: 1443,
  ownerAddress: 'yOwner',
  votingAddress: 'yVoting',
  operatorPublicKey: '9a'.repeat(48),
  platformNodeId: 'bc'.repeat(20),
  payoutAddress: 'yPayout',
  operatorPseudoAddress: 'yOperator',
  platformNodeAddress: 'yPlatform',
  operatorInWallet: true,
  operatorAccountType: 10,
  operatorKeyIndex: 0,
  platformInWallet: false,
  platformAccountType: 11,
  platformKeyIndex: 0,
  platformOwnershipChecked: true,
  source: 'wallet',
  label: null,
};

const withdrawArgs = { amount: '500000000', signingKey: 'transfer' as const, destinationAddress: 'yDest', ownerKeyIndexHint: 3 };

/** A tracked masternode before its first refresh: every field the list entry does not carry is `null`. */
export const trackedMasternode = {
  ...masternode,
  hasRegistration: false,
  registrationHeight: 0,
  collateralTxid: null,
  ownerKeyHash: null,
  ownerAddress: null,
  payoutAddress: null,
  operatorInWallet: false,
  platformOwnershipChecked: false,
  source: 'tracked',
  label: 'mine',
};

/** Not a key of any network: the calls only forward it. */
export const KEY_TEXT = 'not-a-real-key';

export const locateMatch = {
  proTxHash: PRO_TX,
  serviceAddress: '192.0.2.7:19999',
  platformHTTPPort: 1443,
  operatorPublicKey: '9a'.repeat(48),
  votingKeyId: VOTING_KEY_ID,
  platformNodeId: 'bc'.repeat(20),
  isValid: true,
  isEvonode: true,
  matchedBy: 'key',
  matchedKeys: ['owner', 'voting'],
  inWalletId: null,
  alreadyTracked: false,
};

/** A regular masternode reachable over Tor only, found by its proTxHash, of a loaded wallet. */
export const locateMatchWithNulls = {
  ...locateMatch,
  serviceAddress: null,
  platformHTTPPort: null,
  platformNodeId: null,
  isEvonode: false,
  matchedBy: 'proTxHash',
  matchedKeys: [],
  inWalletId: W,
  alreadyTracked: true,
};

export const locateResult = {
  matches: [locateMatch, locateMatchWithNulls],
  platformLookup: 'unavailable',
  platformError: 'no available addresses',
};

export const trackedWithdrawArgs = {
  proTxHash: PRO_TX,
  amountCredits: '500000000',
  role: 'ownerPayout' as const,
  key: KEY_TEXT,
  destinationAddress: 'yDest',
};

const capabilities = { canWithdraw: true, canVote: false, canUpdateService: false, identifiesPlatformNode: false };

/** The calls of `sync.ts`, over the native module `DashSdkSync`. */
export const cases: ForwardCase[] = [
  // Core SPV
  forward('startSpv', [M, spvConfig], 'startSpv', [M, spvConfig], undefined),
  forward(
    'startSpv',
    [M, { dataDir: '/data/files/spv/testnet', peers: [], restrictToConfiguredPeers: false }],
    'startSpv',
    [M, { dataDir: '/data/files/spv/testnet', peers: [], restrictToConfiguredPeers: false }],
    undefined,
    'the optional fields left out',
  ),
  forward('stopSpv', [M], 'stopSpv', [M], undefined),
  forward('isSpvRunning', [M], 'isSpvRunning', [M], true),
  forward('spvSyncProgress', [M], 'spvSyncProgress', [M], progress),
  forward('spvTipUnixSeconds', [M], 'spvTipUnixSeconds', [M], '1766000000'),
  forward('spvTipUnixSeconds', [M], 'spvTipUnixSeconds', [M], null, 'no tip'),
  forward('clearSpvStorage', [M], 'clearSpvStorage', [M], undefined),
  forward('rescanSpvFilters', [M, W, 1_249_000], 'rescanSpvFilters', [M, W, 1_249_000], undefined),
  forward('rescanSpvFilters', [M, W, 0], 'rescanSpvFilters', [M, W, 0], undefined, 'from genesis'),
  forward('resyncWallet', [M, W], 'resyncWallet', [M, W], undefined),
  forward('addressBanInfo', [M], 'addressBanInfo', [M], banInfo),

  // Platform address sync
  forward('startPlatformAddressSync', [M], 'startPlatformAddressSync', [M], undefined),
  forward('stopPlatformAddressSync', [M], 'stopPlatformAddressSync', [M], undefined),
  forward('isPlatformAddressSyncRunning', [M], 'isPlatformAddressSyncRunning', [M], false),
  forward('isPlatformAddressSyncing', [M], 'isPlatformAddressSyncing', [M], true),
  forward('syncPlatformAddressNow', [M], 'syncPlatformAddressNow', [M], '7'),
  forward('syncPlatformAddressNow', [M], 'syncPlatformAddressNow', [M], '0', 'a pass already in flight'),
  forward('resetPlatformAddressSyncState', [M], 'resetPlatformAddressSyncState', [M], undefined),
  forward('lastPlatformAddressSyncUnixSeconds', [M], 'lastPlatformAddressSyncUnixSeconds', [M], '0'),
  forward('lastPlatformAddressSyncEvent', [M], 'lastPlatformAddressSyncEvent', [M], platformEvent),
  forward('lastPlatformAddressSyncEvent', [M], 'lastPlatformAddressSyncEvent', [M], null, 'before the first pass'),

  // State transition watch
  forward('isStateTransitionWatchRunning', [M], 'isStateTransitionWatchRunning', [M], true),
  forward('isStateTransitionWatchStreaming', [M], 'isStateTransitionWatchStreaming', [M], false),
  forward('setStreamPlatformAddresses', [M, true], 'setStreamPlatformAddresses', [M, true], undefined, 'on'),
  forward('setStreamPlatformAddresses', [M, false], 'setStreamPlatformAddresses', [M, false], undefined, 'off'),
  forward('streamsPlatformAddresses', [M], 'streamsPlatformAddresses', [M], false),

  // DashPay sync status
  forward('isDashPaySyncRunning', [M], 'isDashPaySyncRunning', [M], true),
  forward('isDashPaySyncing', [M], 'isDashPaySyncing', [M], false),
  forward('dashPayLastSyncUnixSeconds', [M], 'dashPayLastSyncUnixSeconds', [M], '1766000000'),

  // Shielded sync status
  forward('isShieldedSyncRunning', [M], 'isShieldedSyncRunning', [M], true),
  forward('isShieldedSyncing', [M], 'isShieldedSyncing', [M], false),
  forward('lastShieldedSyncUnixSeconds', [M], 'lastShieldedSyncUnixSeconds', [M], '1766000000'),

  // Masternodes
  forward('masternodes', [M, W], 'masternodes', [M, W], [masternode]),
  forward(
    'masternodeWithdrawalKeys',
    [M, W, PRO_TX, 4],
    'masternodeWithdrawalKeys',
    [M, W, PRO_TX, 4],
    {
      ownerKeyIndex: 4,
      transferKeyInWallet: false,
      payoutAddress: 'yPayout',
      canWithdraw: true,
      canChooseDestination: false,
      preferredSigningKey: 'owner',
    },
  ),
  forward(
    'masternodeWithdrawalKeys',
    [M, W, PRO_TX],
    'masternodeWithdrawalKeys',
    [M, W, PRO_TX, null],
    {
      ownerKeyIndex: null,
      transferKeyInWallet: true,
      payoutAddress: null,
      canWithdraw: true,
      canChooseDestination: true,
      preferredSigningKey: 'transfer',
    },
    'no hint: null',
  ),
  forward('masternodeWithdraw', [M, W, PRO_TX, withdrawArgs], 'masternodeWithdraw', [M, W, PRO_TX, withdrawArgs], '1000'),
  forward(
    'masternodeWithdrawWithWaitResult',
    [M, W, PRO_TX, withdrawArgs],
    'masternodeWithdrawWithWaitResult',
    [M, W, PRO_TX, withdrawArgs],
    { value: '1000', evidence: written('identity_credit_withdrawal') },
  ),
  forward('masternodeProTxHashes', [M, VOTING_KEY_ID], 'masternodeProTxHashes', [M, VOTING_KEY_ID], [PRO_TX]),

  // Tracked masternodes
  forward('trackedMasternodesAreDurable', [M], 'trackedMasternodesAreDurable', [M], true),
  forward('locateMasternode', [M, '192.0.2.7', false], 'locateMasternode', [M, '192.0.2.7', false], locateResult),
  forward(
    'locateMasternode',
    [M, KEY_TEXT, true],
    'locateMasternode',
    [M, KEY_TEXT, true],
    { matches: [], platformLookup: 'done', platformError: null },
    'a key, with the Platform lookup, no match',
  ),
  forward('trackMasternode', [M, PRO_TX, 'mine'], 'trackMasternode', [M, PRO_TX, 'mine'], trackedMasternode),
  forward(
    'trackMasternode',
    [M, PRO_TX],
    'trackMasternode',
    [M, PRO_TX, null],
    { ...trackedMasternode, label: null },
    'no label: null',
  ),
  forward('untrackMasternode', [M, PRO_TX], 'untrackMasternode', [M, PRO_TX], true),
  forward('untrackMasternode', [M, PRO_TX], 'untrackMasternode', [M, PRO_TX], false, 'not tracked'),
  forward('setTrackedMasternodeLabel', [M, PRO_TX, 'renamed'], 'setTrackedMasternodeLabel', [M, PRO_TX, 'renamed'], undefined),
  forward(
    'setTrackedMasternodeLabel',
    [M, PRO_TX, null],
    'setTrackedMasternodeLabel',
    [M, PRO_TX, null],
    undefined,
    'null clears the label',
  ),
  forward('trackedMasternodes', [M], 'trackedMasternodes', [M], [trackedMasternode]),
  forward('trackedMasternodes', [M], 'trackedMasternodes', [M], [], 'none tracked'),
  forward('refreshTrackedMasternode', [M, PRO_TX], 'refreshTrackedMasternode', [M, PRO_TX], { ...masternode, source: 'tracked' }),
  forward('verifyMasternodeKey', [M, PRO_TX, 'owner', KEY_TEXT], 'verifyMasternodeKey', [M, PRO_TX, 'owner', KEY_TEXT], 'unverifiable'),
  forward('trackedMasternodeWithdraw', [M, trackedWithdrawArgs], 'trackedMasternodeWithdraw', [M, trackedWithdrawArgs], '1000'),
  forward(
    'trackedMasternodeWithdrawWithWaitResult',
    [M, trackedWithdrawArgs],
    'trackedMasternodeWithdrawWithWaitResult',
    [M, trackedWithdrawArgs],
    { value: '1000', evidence: written('identity_credit_withdrawal') },
  ),
  forward(
    'trackedMasternodeWithdraw',
    [M, { proTxHash: PRO_TX, amountCredits: '1', role: 'owner', key: KEY_TEXT }],
    'trackedMasternodeWithdraw',
    [M, { proTxHash: PRO_TX, amountCredits: '1', role: 'owner', key: KEY_TEXT }],
    '0',
    'the owner key: no destination',
  ),
  forward('masternodeCapabilities', [['owner', 'ownerPayout']], 'masternodeCapabilities', [['owner', 'ownerPayout']], capabilities),
  forward(
    'masternodeCapabilities',
    [[]],
    'masternodeCapabilities',
    [[]],
    { ...capabilities, canWithdraw: false },
    'no role held',
  ),
];
