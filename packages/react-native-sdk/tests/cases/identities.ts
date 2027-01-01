/**
 * Forwarding cases of `identities.ts` (native module `DashSdkIdentities`),
 * run by `tests/forwarding.test.ts`. Every argument reaches native unchanged,
 * objects and arrays included, and every result comes back as native sent it.
 */
import type { IdentityKey } from '../../src/identities';
import { forward, I, M, W } from '../helpers/forwarding';
import type { WalletWriteEvidenceResult } from '../../src/tokens';

const TXID = 'ee'.repeat(32);
const HASH = '11'.repeat(20);
const B58 = 'GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec';

/**
 * The evidence of a credit write's one wait, as both native modules give it
 * (`WalletWriteEvidenceResult`), under the name of the form's own step.
 */
const writeEvidence = (step: string): WalletWriteEvidenceResult => ({
  kind: 'available',
  steps: [
    {
      step,
      wait: {
        kind: 'waited',
        evidence: {
          guarantee: { type: 'executionProved' },
          executionProved: true,
          ownerBalance: null,
          metadata: {
            height: '43',
            coreChainLockedHeight: 7,
            epoch: 3,
            timeMs: '1800000000043',
            protocolVersion: 16,
            chainId: 'dash-test-1',
          },
          receipt: null,
          stateBeforeBlock: { type: 'notInResponse' },
        },
      },
    },
  ],
});

const key: IdentityKey = {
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

const boundKey: IdentityKey = {
  ...key,
  keyId: 2,
  purpose: 1,
  securityLevel: 3,
  contractBounds: { kind: 'singleContractDocumentType', id: 'cc'.repeat(32), documentTypeName: 'contactRequest' },
  totalBudget: '1000',
  expiresAt: '1700000000000',
};

/** The rows `prepareClassicalDashPayKeys` gives an identity registered with six keys (0 to 5). */
const classicalPair: IdentityKey[] = [
  { ...boundKey, keyId: 6, totalBudget: null, expiresAt: null },
  { ...boundKey, keyId: 7, purpose: 2, totalBudget: null, expiresAt: null },
];

/** The rows `prepareKeyExchangeKeys` gives an identity registered before protocol version 16 with six keys. */
const keyExchangeKeys: IdentityKey[] = [
  { keyId: 6, keyType: 13, purpose: 2, publicKey: '04'.repeat(1233) },
  { keyId: 7, keyType: 10, purpose: 0, publicKey: '03'.repeat(49) },
].map((role) => ({
  ...role,
  securityLevel: 3,
  readOnly: false,
  contractBounds: { kind: 'singleContractDocumentType', id: 'dd'.repeat(32), documentTypeName: 'keyExchange' },
  totalBudget: null,
  expiresAt: null,
}));

const keySet = { identityIndex: 3, keys: [key], takesClassicalDashPayKeys: true, fundingMinimumCredits: null };

/** What `provisionNewIdentity` resolves with: the slot the wallet picked, the own keys, then the pair. */
const provisioned = {
  identityIndex: 4,
  keys: [key, boundKey],
  takesClassicalDashPayKeys: true,
  includesClassicalDashPayKeys: true,
  fundingMinimumCredits: '230000',
};

const lock = {
  outPointTxid: TXID,
  outPointVout: 1,
  fundingType: 0,
  status: 2,
  registrationIndex: 3,
  instantLockPresent: true,
  chainLockHeight: 0,
  identityRecipient: null,
  identityRecipientUnassigned: false,
};

const storedIdentity = {
  identityId: I,
  walletId: W,
  identityIndex: 0,
  balance: '18446744073709551615',
  revision: '1',
  isLocal: true,
  alias: null,
  dpnsName: 'alice',
  mainDpnsName: null,
  identityType: 'User',
  createdAt: '1700000000000',
  lastUpdated: '1700000000000',
  lastSyncedAt: null,
};

const storedKey = {
  keyId: 1,
  purpose: '0',
  securityLevel: '2',
  keyType: '0',
  readOnly: false,
  disabledAt: null,
  totalBudget: null,
  expiresAt: null,
  publicKey: key.publicKey,
  contractBoundsKind: null,
  contractBoundsData: null,
  contractBoundsDocumentTypeName: null,
  hasPrivateKey: true,
};

const withdrawal = {
  id: 'ff'.repeat(32),
  ownerId: I,
  amountCredits: '100000',
  coreFeePerByte: 1,
  status: 3,
  statusLabel: 'Complete',
  isFinal: true,
  destination: 'yP8A3cbdxRtLRduy5mXDsBnJtMzHWs6ZXr',
  outputScript: '76a914'.concat(HASH, '88ac'),
  transactionIndex: '7',
  transactionSignHeight: 1000,
  createdAtMs: '1700000000000',
  updatedAtMs: '1700000000001',
};

const preview = {
  identityId: I,
  keyId: 2,
  signingKeyId: 0,
  currentTotalBudget: '1000',
  currentExpiresAt: null,
  newTotalBudget: '2000',
  newExpiresAt: null,
};

const inputs = [{ addressType: 0, hash: HASH, credits: '5000' }];
/** A P2PQKH destination (type byte `02`, then a 32-byte hash) and a P2PKH one (`00`, 20 bytes). */
const destinations = [
  { destination: '02'.concat('22'.repeat(32)), credits: '5000' },
  { destination: '00'.concat(HASH), credits: '1' },
];
const outPoint = { txid: TXID, vout: 1 };

/** The calls of `identities.ts`, over the native module `DashSdkIdentities`. */
export const cases = [
  // Registration
  forward('newIdentityTakesClassicalDashPayKeys', [M, W], 'newIdentityTakesClassicalDashPayKeys', [M, W], true),
  forward('newIdentityFundingMinimumCredits', [M, W, true], 'newIdentityFundingMinimumCredits', [M, W, true], '220000'),
  forward('newIdentityFundingMinimumCredits', [M, W, false], 'newIdentityFundingMinimumCredits', [M, W, false], '200000', 'without the pair'),
  forward(
    'provisionNewIdentity',
    [M, W, { withClassicalDashPayKeys: true }],
    'provisionNewIdentity',
    [M, W, { withClassicalDashPayKeys: true }],
    provisioned,
  ),
  forward(
    'provisionNewIdentity',
    [M, W, { withClassicalDashPayKeys: false }],
    'provisionNewIdentity',
    [M, W, { withClassicalDashPayKeys: false }],
    { ...provisioned, keys: [key], includesClassicalDashPayKeys: false, fundingMinimumCredits: '210000' },
    'without the pair',
  ),
  forward('releaseProvisionedIdentitySlot', [M, W, 4], 'releaseProvisionedIdentitySlot', [M, W, 4], true),
  forward(
    'releaseProvisionedIdentitySlot',
    [M, W, 9],
    'releaseProvisionedIdentitySlot',
    [M, W, 9],
    false,
    'a slot the wallet does not hold',
  ),
  forward('prepareNewIdentityKeys', [M, W, 3], 'prepareNewIdentityKeys', [M, W, 3], keySet),
  forward(
    'prepareNewIdentityKeys',
    [M, W, 3],
    'prepareNewIdentityKeys',
    [M, W, 3],
    { ...keySet, fundingMinimumCredits: '210000', takesClassicalDashPayKeys: false },
    "Android's figure",
  ),
  forward(
    'deriveAndStoreIdentityKey',
    [M, W, { identityIndex: 3, keyId: 2, keyType: 0, purpose: 1, securityLevel: 3 }],
    'deriveAndStoreIdentityKey',
    [M, W, { identityIndex: 3, keyId: 2, keyType: 0, purpose: 1, securityLevel: 3 }],
    { publicKey: key.publicKey, derivationPath: "m/9'/1'/5'/0'/0'/3'/2'" },
  ),
  forward(
    'deriveAndStoreIdentityKey',
    [M, W, { identityIndex: 0, keyId: 5, keyType: 2, purpose: 0, securityLevel: 2, identityId: I }],
    'deriveAndStoreIdentityKey',
    [M, W, { identityIndex: 0, keyId: 5, keyType: 2, purpose: 0, securityLevel: 2, identityId: I }],
    { publicKey: HASH, derivationPath: null },
    'for an existing identity, no path on Android',
  ),
  forward(
    'registerIdentityWithFunding',
    [M, W, { amountDuffs: '250000', accountIndex: 0, identityIndex: 3, keys: [key, boundKey] }],
    'registerIdentityWithFunding',
    [M, W, { amountDuffs: '250000', accountIndex: 0, identityIndex: 3, keys: [key, boundKey] }],
    I,
  ),
  forward(
    'registerIdentityWithFundingWithWaitResult',
    [M, W, { amountDuffs: '250000', accountIndex: 0, identityIndex: 3, keys: [key, boundKey] }],
    'registerIdentityWithFundingWithWaitResult',
    [M, W, { amountDuffs: '250000', accountIndex: 0, identityIndex: 3, keys: [key, boundKey] }],
    { value: I, evidence: writeEvidence('identity_create') },
  ),
  forward(
    'registerIdentityFromAddresses',
    [M, W, { accountIndex: 0, amountCredits: '100000000', identityIndex: 3, keys: [key] }],
    'registerIdentityFromAddresses',
    [M, W, { accountIndex: 0, amountCredits: '100000000', identityIndex: 3, keys: [key] }],
    I,
  ),
  forward(
    'registerIdentityFromAddressesWithWaitResult',
    [M, W, { accountIndex: 0, amountCredits: '100000000', identityIndex: 3, keys: [key] }],
    'registerIdentityFromAddressesWithWaitResult',
    [M, W, { accountIndex: 0, amountCredits: '100000000', identityIndex: 3, keys: [key] }],
    { value: I, evidence: writeEvidence('identity_create_from_addresses') },
  ),
  forward('trackedAssetLocks', [M, W], 'trackedAssetLocks', [M, W], [lock]),
  forward('trackedAssetLocks', [M, W], 'trackedAssetLocks', [M, W], [], 'none'),
  forward('unfinishedAssetLocks', [M, W], 'unfinishedAssetLocks', [M, W], [
    {
      outPointTxid: TXID,
      outPointVout: 1,
      fundingType: 0,
      status: 1,
      amountDuffs: '250000',
      action: { kind: 'registerIdentity', identityIndex: 3, identityId: null },
      acknowledged: false,
    },
    {
      outPointTxid: TXID,
      outPointVout: 2,
      fundingType: 2,
      status: 5,
      amountDuffs: '100000',
      action: { kind: 'topUpIdentity', identityIndex: null, identityId: I },
      acknowledged: true,
    },
  ]),
  forward('unfinishedAssetLocks', [M, W], 'unfinishedAssetLocks', [M, W], [], 'none'),
  forward(
    'refreshUnfinishedAssetLocks',
    [M, W],
    'refreshUnfinishedAssetLocks',
    [M, W],
    { readFailed: 1, notServed: 0 },
  ),
  forward(
    'acknowledgeUnfinishedAssetLock',
    [M, W, outPoint],
    'acknowledgeUnfinishedAssetLock',
    [M, W, outPoint],
    undefined,
  ),
  forward(
    'resumeIdentityWithAssetLock',
    [M, W, { outPointTxid: TXID, outPointVout: 1, keySet }],
    'resumeIdentityWithAssetLock',
    [M, W, { outPointTxid: TXID, outPointVout: 1, keySet }],
    I,
  ),
  forward(
    'resumeIdentityWithAssetLockWithWaitResult',
    [M, W, { outPointTxid: TXID, outPointVout: 1, keySet }],
    'resumeIdentityWithAssetLockWithWaitResult',
    [M, W, { outPointTxid: TXID, outPointVout: 1, keySet }],
    { value: I, evidence: writeEvidence('identity_create') },
  ),

  // Identities on the device
  forward('storedIdentities', [M, W], 'storedIdentities', [M, W], [storedIdentity]),
  forward('storedIdentityKeys', [M, I], 'storedIdentityKeys', [M, I], [storedKey]),
  forward('refreshIdentity', [M, W, I], 'refreshIdentity', [M, W, I], undefined),
  forward(
    'fetchIdentity',
    [M, B58],
    'fetchIdentity',
    [M, B58],
    `{"balance":18446744073709551615,"id":"${B58}","publicKeys":[]}`,
    'its JSON text, 64-bit numbers exact',
  ),
  forward('fetchIdentity', [M, I], 'fetchIdentity', [M, I], null, 'not found on Android, by hex id'),
  forward(
    'previewIdentityRegistrationKeys',
    [M, W, { startIndex: 0, count: 2 }],
    'previewIdentityRegistrationKeys',
    [M, W, { startIndex: 0, count: 2 }],
    [{ identityIndex: 0, derivationPath: "m/9'/1'/5'/0'/0'/0'/0'", publicKey: key.publicKey, privateKey: 'aa'.repeat(32), privateKeyWif: null }],
  ),
  forward('previewIdentityRegistrationKeys', [M, W], 'previewIdentityRegistrationKeys', [M, W, {}], [], 'options omitted'),
  forward('removeIdentityFromDevice', [M, I], 'removeIdentityFromDevice', [M, I], { wasManaged: true, keysLeft: [] }),
  forward('removeIdentityFromDevice', [M, I], 'removeIdentityFromDevice', [M, I], { wasManaged: false, keysLeft: null }, 'iOS'),

  // Credits
  forward('topUpIdentityFromAddresses', [M, W, I, inputs], 'topUpIdentityFromAddresses', [M, W, I, inputs], '15000'),
  forward(
    'topUpIdentityFromAddressesWithWaitResult',
    [M, W, I, inputs],
    'topUpIdentityFromAddressesWithWaitResult',
    [M, W, I, inputs],
    { value: '15000', evidence: writeEvidence('identity_top_up_from_addresses') },
  ),
  forward(
    'topUpIdentityFromAccountAddresses',
    [M, W, I, { accountIndex: 0, amountCredits: '100000' }],
    'topUpIdentityFromAccountAddresses',
    [M, W, I, { accountIndex: 0, amountCredits: '100000' }],
    '115000',
    'reserve omitted',
  ),
  forward(
    'topUpIdentityFromAccountAddressesWithWaitResult',
    [M, W, I, { accountIndex: 0, amountCredits: '100000' }],
    'topUpIdentityFromAccountAddressesWithWaitResult',
    [M, W, I, { accountIndex: 0, amountCredits: '100000' }],
    { value: '115000', evidence: writeEvidence('identity_top_up_from_addresses') },
  ),
  forward(
    'topUpIdentityFromAccountAddresses',
    [M, W, I, { accountIndex: 1, amountCredits: '100000', feeReserveCredits: '5000' }],
    'topUpIdentityFromAccountAddresses',
    [M, W, I, { accountIndex: 1, amountCredits: '100000', feeReserveCredits: '5000' }],
    '115000',
  ),
  forward(
    'topUpIdentityFromCore',
    [M, W, I, { amountDuffs: '100000', accountIndex: 0 }],
    'topUpIdentityFromCore',
    [M, W, I, { amountDuffs: '100000', accountIndex: 0 }],
    '100000000',
  ),
  forward(
    'topUpIdentityFromCoreWithWaitResult',
    [M, W, I, { amountDuffs: '100000', accountIndex: 0 }],
    'topUpIdentityFromCoreWithWaitResult',
    [M, W, I, { amountDuffs: '100000', accountIndex: 0 }],
    { value: '100000000', evidence: writeEvidence('identity_top_up') },
  ),
  forward('resumeTopUpWithAssetLock', [M, W, I, outPoint], 'resumeTopUpWithAssetLock', [M, W, I, outPoint], '100000000'),
  forward(
    'resumeTopUpWithAssetLockWithWaitResult',
    [M, W, I, outPoint],
    'resumeTopUpWithAssetLockWithWaitResult',
    [M, W, I, outPoint],
    { value: '100000000', evidence: writeEvidence('identity_top_up') },
  ),
  forward(
    'resumeTopUpToRecordedRecipient',
    [M, W, outPoint],
    'resumeTopUpToRecordedRecipient',
    [M, W, outPoint],
    { identityId: I, newBalance: '100000000' },
  ),
  forward(
    'resumeTopUpToRecordedRecipientWithWaitResult',
    [M, W, outPoint],
    'resumeTopUpToRecordedRecipientWithWaitResult',
    [M, W, outPoint],
    { value: { identityId: I, newBalance: '100000000' }, evidence: writeEvidence('identity_top_up') },
  ),
  forward(
    'assignTopUpRecipient',
    [M, W, { outPointTxid: TXID, outPointVout: 1, identityId: I, acknowledgeUnknownConsumption: false }],
    'assignTopUpRecipient',
    [M, W, { outPointTxid: TXID, outPointVout: 1, identityId: I, acknowledgeUnknownConsumption: false }],
    undefined,
  ),
  forward(
    'transferCredits',
    [M, W, { fromIdentityId: I, toIdentityId: 'cc'.repeat(32), amount: '1000' }],
    'transferCredits',
    [M, W, { fromIdentityId: I, toIdentityId: 'cc'.repeat(32), amount: '1000' }],
    undefined,
  ),
  forward(
    'transferCreditsWithWaitResult',
    [M, W, { fromIdentityId: I, toIdentityId: 'cc'.repeat(32), amount: '1000' }],
    'transferCreditsWithWaitResult',
    [M, W, { fromIdentityId: I, toIdentityId: 'cc'.repeat(32), amount: '1000' }],
    writeEvidence('identity_credit_transfer'),
  ),
  forward(
    'transferCreditsToAddresses',
    [M, W, I, destinations],
    'transferCreditsToAddresses',
    [M, W, I, destinations],
    '95000',
  ),
  forward(
    'transferCreditsToAddressesWithWaitResult',
    [M, W, I, destinations],
    'transferCreditsToAddressesWithWaitResult',
    [M, W, I, destinations],
    { value: '95000', evidence: writeEvidence('identity_credit_transfer_to_addresses') },
  ),
  forward(
    'withdrawCredits',
    [M, W, { identityId: I, amount: '200000', toAddress: withdrawal.destination }],
    'withdrawCredits',
    [M, W, { identityId: I, amount: '200000', toAddress: withdrawal.destination }],
    undefined,
  ),
  forward(
    'withdrawCreditsWithWaitResult',
    [M, W, { identityId: I, amount: '200000', toAddress: withdrawal.destination }],
    'withdrawCreditsWithWaitResult',
    [M, W, { identityId: I, amount: '200000', toAddress: withdrawal.destination }],
    writeEvidence('identity_credit_withdrawal'),
  ),
  forward('identityWithdrawals', [M, W, I], 'identityWithdrawals', [M, W, I], [withdrawal]),

  // Keys
  forward('identityNeedsClassicalDashPayKeys', [M, W, I], 'identityNeedsClassicalDashPayKeys', [M, W, I], true),
  forward(
    'identityNeedsClassicalDashPayKeys',
    [M, W, I],
    'identityNeedsClassicalDashPayKeys',
    [M, W, I],
    false,
    'an identity that holds both',
  ),
  forward('prepareClassicalDashPayKeys', [M, W, I], 'prepareClassicalDashPayKeys', [M, W, I], classicalPair),
  forward('prepareClassicalDashPayKeys', [M, W, I], 'prepareClassicalDashPayKeys', [M, W, I], [], 'none needed'),
  forward('identityNeedsKeyExchangeKeys', [M, W, I], 'identityNeedsKeyExchangeKeys', [M, W, I], true),
  forward(
    'identityNeedsKeyExchangeKeys',
    [M, W, I],
    'identityNeedsKeyExchangeKeys',
    [M, W, I],
    false,
    'an identity that holds both, or a network below protocol version 16',
  ),
  forward('prepareKeyExchangeKeys', [M, W, I], 'prepareKeyExchangeKeys', [M, W, I], keyExchangeKeys),
  forward('prepareKeyExchangeKeys', [M, W, I], 'prepareKeyExchangeKeys', [M, W, I], [], 'none needed'),
  forward(
    'updateIdentity',
    [M, W, I, { addPublicKeys: [boundKey], externalKeyIds: [boundKey.keyId], disablePublicKeyIds: [1] }],
    'updateIdentity',
    [M, W, I, { addPublicKeys: [boundKey], externalKeyIds: [boundKey.keyId], disablePublicKeyIds: [1] }],
    undefined,
  ),
  forward(
    'updateIdentityWithWaitResult',
    [M, W, I, { addPublicKeys: [boundKey], externalKeyIds: [boundKey.keyId], disablePublicKeyIds: [1] }],
    'updateIdentityWithWaitResult',
    [M, W, I, { addPublicKeys: [boundKey], externalKeyIds: [boundKey.keyId], disablePublicKeyIds: [1] }],
    writeEvidence('identity_update'),
  ),
  forward(
    'previewIdentityKeyLimitsUpdate',
    [M, W, { identityId: I, keyId: 2, addBudget: '1000' }],
    'previewIdentityKeyLimitsUpdate',
    [M, W, { identityId: I, keyId: 2, addBudget: '1000' }],
    preview,
  ),
  forward('updateIdentityKeyLimitsAsReviewed', [M, W, preview], 'updateIdentityKeyLimitsAsReviewed', [M, W, preview], undefined),
  forward(
    'updateIdentityKeyLimitsAsReviewedWithWaitResult',
    [M, W, preview],
    'updateIdentityKeyLimitsAsReviewedWithWaitResult',
    [M, W, preview],
    writeEvidence('identity_key_limits_update'),
  ),
  forward(
    'fetchKeysRemainingBudgets',
    [M, B58, [1, 2]],
    'fetchKeysRemainingBudgets',
    [M, B58, [1, 2]],
    [{ keyId: 1, remaining: null }, { keyId: 2, remaining: '500' }],
  ),
  forward('hasIdentityPrivateKey', [M, key.publicKey], 'hasIdentityPrivateKey', [M, key.publicKey], false),
  forward('hasIdentityPrivateKey', [M, key.publicKey], 'hasIdentityPrivateKey', [M, key.publicKey], true, 'signable'),
  forward('revealIdentityPrivateKey', [M, key.publicKey], 'revealIdentityPrivateKey', [M, key.publicKey], 'aa'.repeat(32)),
  forward('revealIdentityPrivateKey', [M, key.publicKey], 'revealIdentityPrivateKey', [M, key.publicKey], null, 'none stored'),

  // Identity queries
  forward('getIdentityKeys', [M, B58], 'getIdentityKeys', [M, B58], `{"0":{"data":"${key.publicKey}","id":0}}`),
  forward('getIdentityKeys', [M, B58], 'getIdentityKeys', [M, B58], null, 'not found on Android'),
  forward(
    'getIdentitiesContractKeys',
    [M, { identityIds: [B58], contractId: B58, documentType: 'contactRequest', purposes: [1, 2] }],
    'getIdentitiesContractKeys',
    [M, { identityIds: [B58], contractId: B58, documentType: 'contactRequest', purposes: [1, 2] }],
    `{"${B58}":{"decryption":null,"encryption":null}}`,
  ),
  forward('getIdentityNonce', [M, B58], 'getIdentityNonce', [M, B58], '4'),
  forward('getIdentityContractNonce', [M, B58, B58], 'getIdentityContractNonce', [M, B58, B58], null),
  forward('getIdentityBalance', [M, B58], 'getIdentityBalance', [M, B58], '18446744073709551615'),
  forward('getIdentitiesBalances', [M, [I, W]], 'getIdentitiesBalances', [M, [I, W]], [{ identityId: I, balance: '7' }, { identityId: W, balance: null }]),
  forward(
    'getIdentityBalanceAndRevision',
    [M, B58],
    'getIdentityBalanceAndRevision',
    [M, B58],
    '{"balance":9007199254740993,"revision":1}',
  ),
  forward('getIdentityByPublicKeyHash', [M, HASH], 'getIdentityByPublicKeyHash', [M, HASH], `{"id":"${B58}"}`),
  forward('getIdentityByPublicKeyHash', [M, HASH], 'getIdentityByPublicKeyHash', [M, HASH], null, 'none on Android'),
  forward(
    'getIdentitiesByNonUniquePublicKeyHash',
    [M, HASH, null],
    'getIdentitiesByNonUniquePublicKeyHash',
    [M, HASH, null],
    `[{"id":"${B58}"}]`,
  ),
  forward(
    'getIdentitiesByNonUniquePublicKeyHash',
    [M, HASH, B58],
    'getIdentitiesByNonUniquePublicKeyHash',
    [M, HASH, B58],
    '[]',
    'next page',
  ),
  forward(
    'getIdentitiesByNonUniquePublicKeyHash',
    [M, HASH, null],
    'getIdentitiesByNonUniquePublicKeyHash',
    [M, HASH, null],
    null,
    'no result on Android',
  ),
];
