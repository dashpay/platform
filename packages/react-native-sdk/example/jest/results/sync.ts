/**
 * What the native mock resolves with in `__tests__/Coverage.test.tsx`, per
 * call of the package's `sync.ts`, where a screen's fill-in reads the result
 * (a list, an object). Every call not listed in any `results/*.ts` resolves
 * `null`.
 */
import { written } from './evidence';

const PRO_TX = '12'.repeat(32);

export const RESULTS: Readonly<Record<string, unknown>> = {
  spvSyncProgress: {
    overallState: 'syncing',
    overallPercentage: 0.5,
    headers: { state: 'syncing', currentHeight: 1200000, targetHeight: 1250000, percentage: 0.96 },
    filterHeaders: null,
    filters: null,
    masternodes: null,
  },
  addressBanInfo: [
    { address: 'https://192.0.2.5:443', banned: true, banCount: 2, bannedUntilMs: '1766000000000', reason: 'timeout' },
  ],
  syncPlatformAddressNow: '1',
  lastPlatformAddressSyncEvent: {
    syncUnixSeconds: '1766000000',
    passId: '1',
    walletResults: [
      {
        walletId: 'ab'.repeat(32),
        success: true,
        foundCount: 3,
        absentCount: 17,
        checkpointHeight: '100',
        newSyncHeight: '250',
        newSyncTimestamp: '1765999990',
        lastKnownRecentBlock: '248',
        errorMessage: null,
      },
    ],
  },
  masternodes: [
    {
      proTxHash: PRO_TX,
      hasRegistration: true,
      registrationHeight: 900000,
      orderIndex: 0,
      typeIndex: 1,
      isEvonode: true,
      revoked: false,
      revocationReason: 0,
      status: 0,
      txCount: 2,
      collateralTxid: null,
      collateralVout: 0,
      ownerKeyHash: null,
      votingKeyHash: '34'.repeat(20),
      serviceAddress: '192.0.2.7:19999',
      platformHTTPPort: 1443,
      ownerAddress: null,
      votingAddress: null,
      operatorPublicKey: null,
      platformNodeId: null,
      payoutAddress: 'yPayout',
      operatorPseudoAddress: null,
      platformNodeAddress: null,
      operatorInWallet: false,
      operatorAccountType: 10,
      operatorKeyIndex: 0,
      platformInWallet: false,
      platformAccountType: 11,
      platformKeyIndex: 0,
      platformOwnershipChecked: false,
      source: 'wallet',
      label: null,
    },
  ],
  masternodeWithdrawalKeys: {
    ownerKeyIndex: 4,
    transferKeyInWallet: true,
    payoutAddress: 'yPayout',
    canWithdraw: true,
    canChooseDestination: true,
    preferredSigningKey: 'transfer',
  },
  masternodeProTxHashes: [PRO_TX],
  trackedMasternodesAreDurable: true,
  locateMasternode: {
    matches: [
      {
        proTxHash: PRO_TX,
        serviceAddress: '192.0.2.7:19999',
        platformHTTPPort: 1443,
        operatorPublicKey: '9a'.repeat(48),
        votingKeyId: '34'.repeat(20),
        platformNodeId: 'bc'.repeat(20),
        isValid: true,
        isEvonode: true,
        matchedBy: 'serviceAddress',
        matchedKeys: [],
        inWalletId: null,
        alreadyTracked: false,
      },
    ],
    platformLookup: 'notNeeded',
    platformError: null,
  },
  masternodeCapabilities: {
    canWithdraw: true,
    canVote: false,
    canUpdateService: false,
    identifiesPlatformNode: false,
  },
  verifyMasternodeKey: 'unverifiable',
  trackedMasternodeWithdraw: '1000',
  masternodeWithdrawWithWaitResult: { value: '1000', evidence: written('identity_credit_withdrawal') },
  trackedMasternodeWithdrawWithWaitResult: { value: '1000', evidence: written('identity_credit_withdrawal') },
};
