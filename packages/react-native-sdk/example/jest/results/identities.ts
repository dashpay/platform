/**
 * What the native mock resolves with in `__tests__/Coverage.test.tsx`, per
 * call of the package's `identities.ts`, where a screen's fill-in reads the
 * result (a list, an object). Every call not listed in any `results/*.ts`
 * resolves `null`.
 */
import { written } from './evidence';

const KEY = {
  keyId: 0,
  keyType: 0,
  purpose: 0,
  securityLevel: 0,
  publicKey: '02'.concat('ab'.repeat(32)),
  readOnly: false,
  contractBounds: null,
  totalBudget: null,
  expiresAt: null,
};

export const RESULTS: Readonly<Record<string, unknown>> = {
  provisionNewIdentity: {
    identityIndex: 2,
    keys: [KEY],
    takesClassicalDashPayKeys: false,
    includesClassicalDashPayKeys: false,
    fundingMinimumCredits: '210000',
  },
  prepareNewIdentityKeys: {
    identityIndex: 0,
    keys: [KEY],
    takesClassicalDashPayKeys: true,
    fundingMinimumCredits: null,
  },
  prepareClassicalDashPayKeys: [
    {
      ...KEY,
      keyId: 6,
      purpose: 1,
      securityLevel: 3,
      contractBounds: {
        kind: 'singleContractDocumentType',
        id: 'cc'.repeat(32),
        documentTypeName: 'contactRequest',
      },
    },
  ],
  deriveAndStoreIdentityKey: {
    publicKey: '03'.concat('cd'.repeat(32)),
    derivationPath: "m/9'/1'/5'/0'/0'/0'/1'",
  },
  storedIdentities: [
    {
      identityId: 'bb'.repeat(32),
      walletId: 'aa'.repeat(32),
      identityIndex: 0,
      balance: '100000000',
      revision: '1',
      isLocal: true,
      alias: null,
      dpnsName: 'alice',
      mainDpnsName: null,
      identityType: 'User',
      createdAt: '1700000000000',
      lastUpdated: '1700000000000',
      lastSyncedAt: null,
    },
  ],
  storedIdentityKeys: [
    {
      keyId: 0,
      purpose: '0',
      securityLevel: '0',
      keyType: '0',
      readOnly: false,
      disabledAt: null,
      totalBudget: null,
      expiresAt: null,
      publicKey: KEY.publicKey,
      contractBoundsKind: null,
      contractBoundsData: null,
      contractBoundsDocumentTypeName: null,
      hasPrivateKey: true,
    },
  ],
  trackedAssetLocks: [
    {
      outPointTxid: 'ee'.repeat(32),
      outPointVout: 0,
      fundingType: 0,
      status: 2,
      registrationIndex: 1,
      instantLockPresent: true,
      chainLockHeight: 0,
      identityRecipient: null,
      identityRecipientUnassigned: false,
    },
  ],
  unfinishedAssetLocks: [
    {
      outPointTxid: 'ee'.repeat(32),
      outPointVout: 0,
      fundingType: 0,
      status: 1,
      amountDuffs: '50000000',
      action: { kind: 'registerIdentity', identityIndex: 1, identityId: null },
      acknowledged: false,
    },
  ],
  refreshUnfinishedAssetLocks: { readFailed: 0, notServed: 0 },
  identityWithdrawals: [
    {
      id: 'ff'.repeat(32),
      ownerId: 'bb'.repeat(32),
      amountCredits: '100000',
      coreFeePerByte: 1,
      status: 3,
      statusLabel: 'Complete',
      isFinal: true,
      destination: 'yP8A3cbdxRtLRduy5mXDsBnJtMzHWs6ZXr',
      outputScript: '6a',
      transactionIndex: '7',
      transactionSignHeight: 1000,
      createdAtMs: '1700000000000',
      updatedAtMs: '1700000000001',
    },
  ],
  fetchKeysRemainingBudgets: [{ keyId: 0, remaining: null }],
  previewIdentityKeyLimitsUpdate: {
    identityId: 'bb'.repeat(32),
    keyId: 2,
    signingKeyId: 0,
    currentTotalBudget: null,
    currentExpiresAt: null,
    newTotalBudget: '1000',
    newExpiresAt: null,
  },
  // The two key updates resolve with the evidence alone.
  updateIdentityWithWaitResult: written('identity_update'),
  updateIdentityKeyLimitsAsReviewedWithWaitResult: written('identity_key_limits_update'),
};
