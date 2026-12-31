/**
 * Forwarding cases of `dashpay.ts` (native module `DashSdkDashPay`), run by
 * `tests/forwarding.test.ts`.
 */
import {
  ADDR,
  C,
  forward,
  I,
  M,
  W,
  written,
} from '../helpers/forwarding';
import type { ForwardCase } from '../helpers/forwarding';
import type { WalletWriteEvidenceResult } from '../../src/tokens';

/** A reclaim as a top-up: its one step waited for, with no receipt sent. */
const toppedUpEvidence: WalletWriteEvidenceResult = {
  kind: 'available',
  steps: [
    {
      step: 'identity_top_up',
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
};

/** A reclaim as a new identity that took in the identity an earlier reclaim of the voucher registered. */
const adoptedEvidence: WalletWriteEvidenceResult = {
  kind: 'available',
  steps: [{ step: 'identity_create', wait: { kind: 'absent', reason: { type: 'earlierResultAdopted' } } }],
};

const profile = {
  displayName: 'Alice',
  publicMessage: 'hi',
  avatarUrl: 'https://example.org/a.png',
  avatarHash: 'ee'.repeat(32),
  avatarFingerprint: 'ff'.repeat(8),
  corePaymentAddress: `00${'11'.repeat(20)}`,
  platformPaymentAddress: null,
  shieldedAddress: ADDR,
};

/**
 * Key rows of a claim: one plain key, and one with every optional field set,
 * as `prepareNewIdentityKeys` and a classical DashPay pair key would give them.
 */
const claimKeys = [
  {
    keyId: 0,
    keyType: 0,
    purpose: 0,
    securityLevel: 0,
    publicKey: '02'.repeat(33),
    readOnly: false,
    contractBounds: null,
    totalBudget: null,
    expiresAt: null,
  },
  {
    keyId: 3,
    keyType: 0,
    purpose: 1,
    securityLevel: 3,
    publicKey: '03'.repeat(33),
    readOnly: true,
    contractBounds: { kind: 'singleContractDocumentType' as const, id: C, documentTypeName: 'contactRequest' },
    totalBudget: '1000',
    expiresAt: '1765000000000',
  },
];

/** Every field of `ProfileUpdateArgs`, each address update kind once. */
export const profileArgs = {
  identityId: I,
  displayName: 'Alice',
  publicMessage: 'hi',
  avatarUrl: 'https://example.org/a.png',
  avatarBytes: '89504e47',
  corePaymentAddress: { action: 'set' as const, bytes: `00${'11'.repeat(20)}` },
  platformPaymentAddress: { action: 'remove' as const },
  shieldedAddress: { action: 'keep' as const },
};

const storedRequest = {
  ownerIdentityId: I,
  contactIdentityId: C,
  isOutgoing: false,
  senderKeyIndex: 4,
  recipientKeyIndex: 5,
  accountReference: 4294967295,
  coreHeightCreatedAt: 1200000,
  createdAtMillis: '1765000000000',
  autoAcceptProof: null,
  paymentChannelBroken: false,
  contactAlias: 'Bob',
  contactNote: null,
  contactHidden: true,
  contactAccountLabel: 'Main',
};

const payment = {
  counterpartyIdentityId: C,
  amountDuffs: '150000',
  direction: 0,
  status: 1,
  txid: 'ab'.repeat(32),
  memo: null,
};

const invitation = {
  outPointHex: `${'cd'.repeat(32)}:1`,
  outPointTxid: 'cd'.repeat(32),
  outPointVout: 1,
  walletId: W,
  fundingIndex: 3,
  amountDuffs: '120000',
  expiryUnix: '1765086400',
  createdAtSecs: '1765000000',
  hasInviter: true,
  status: 0,
  reclaimInFlight: false,
};

const URI = 'dashpay://invite?du=alice';

/** A request a proved read of the same call found on Platform: no wait of this call. */
const adoptedRequest: WalletWriteEvidenceResult = {
  kind: 'available',
  steps: [{ step: 'dashpay_contact_request', wait: { kind: 'absent', reason: { type: 'earlierResultAdopted' } } }],
};

/** A write that holds no result of a wait: a tracked request or reply, or contact info that published nothing. */
const noSteps: WalletWriteEvidenceResult = { kind: 'available', steps: [] };

/** A claim whose identity a proved read found after a submission of the same call with no known result. */
const claimEffectProvedLater: WalletWriteEvidenceResult = {
  kind: 'available',
  steps: [{ step: 'identity_create', wait: { kind: 'absent', reason: { type: 'effectProvedByLaterRead' } } }],
};

/** The calls of `dashpay.ts`, over the native module `DashSdkDashPay`. */
export const cases: ForwardCase[] = [
  // Profiles
  forward('createProfile', [M, W, profileArgs], 'createProfile', [M, W, profileArgs], profile),
  forward(
    'createProfile',
    [M, W, { identityId: I }],
    'createProfile',
    [M, W, { identityId: I }],
    profile,
    'omitted fields are not added',
  ),
  forward('updateProfile', [M, W, profileArgs], 'updateProfile', [M, W, profileArgs], profile),
  forward(
    'createProfileWithWaitResult',
    [M, W, profileArgs],
    'createProfileWithWaitResult',
    [M, W, profileArgs],
    { value: profile, evidence: written('dashpay_profile_create') },
  ),
  forward(
    'updateProfileWithWaitResult',
    [M, W, profileArgs],
    'updateProfileWithWaitResult',
    [M, W, profileArgs],
    { value: profile, evidence: written('dashpay_profile_replace') },
  ),
  forward('syncProfiles', [M, W], 'syncProfiles', [M, W], 2),
  forward(
    'paymentAddressSupport',
    [M, W],
    'paymentAddressSupport',
    [M, W],
    { core: true, platform: true, shielded: false },
  ),
  forward(
    'paymentAddressBytes',
    ['core', 'yXdxAYfK8eJgQmHpUzMaKEBhqwKQWKSezS', 'testnet'],
    'paymentAddressBytes',
    ['core', 'yXdxAYfK8eJgQmHpUzMaKEBhqwKQWKSezS', 'testnet'],
    `8c${'22'.repeat(20)}`,
  ),
  forward(
    'buildAutoAcceptQr',
    [M, W, I, 'alice'],
    'buildAutoAcceptQr',
    [M, W, I, 'alice'],
    'dash:?du=alice&dapk=abcd',
  ),
  forward('buildAutoAcceptQr', [M, W, I, ''], 'buildAutoAcceptQr', [M, W, I, ''], 'dash:?du=alice', 'empty username'),
  forward(
    'sendContactRequestFromQr',
    [M, W, I, 'dash:?du=bob&dapk=ef', 'first'],
    'sendContactRequestFromQr',
    [M, W, I, 'dash:?du=bob&dapk=ef', 'first', null],
    { outcome: 'sent', missingShieldedAddress: null },
  ),
  forward(
    'sendContactRequestFromQr',
    [M, W, I, 'dash:?du=bob&dapk=ef', 'first', 'leaveOut'],
    'sendContactRequestFromQr',
    [M, W, I, 'dash:?du=bob&dapk=ef', 'first', 'leaveOut'],
    { outcome: 'sent', missingShieldedAddress: { reason: 'notWanted', isExpected: true } },
    'no shielded address wanted',
  ),
  forward(
    'sendContactRequestFromQrWithWaitResult',
    [M, W, I, 'dash:?du=bob&dapk=ef', 'first'],
    'sendContactRequestFromQrWithWaitResult',
    [M, W, I, 'dash:?du=bob&dapk=ef', 'first', null],
    { value: { outcome: 'alreadySent', missingShieldedAddress: null }, evidence: adoptedRequest },
    'a request a proved read of this call found',
  ),
  forward('showContactCode', [M, W, I, 'alice'], 'showContactCode', [M, W, I, 'alice'], {
    code: 'dash:?du=alice&dapk=abcd',
    kind: 'keyExchangeRequest',
    validUntil: 1798243200,
    recorded: true,
  }),
  forward('contactRequestsFromCode', [M, W, I], 'contactRequestsFromCode', [M, W, I], [C]),
  forward('contactCodeUsername', ['dash:?du=bob&dapk=ef'], 'contactCodeUsername', ['dash:?du=bob&dapk=ef'], 'bob'),
  forward('contactCodeKind', ['dash:?du=bob&dapk=ef'], 'contactCodeKind', ['dash:?du=bob&dapk=ef'], 'olderRequest'),

  // Contacts and requests
  forward('dashPayContactRequests', [M, I], 'dashPayContactRequests', [M, I], [storedRequest]),
  forward(
    'setContactInfo',
    [M, W, { identityId: I, contactId: C, alias: 'Bob', note: 'met at a meetup', hidden: false }],
    'setContactInfo',
    [M, W, { identityId: I, contactId: C, alias: 'Bob', note: 'met at a meetup', hidden: false }],
    'published',
  ),
  forward(
    'setContactInfo',
    [M, W, { identityId: I, contactId: C, hidden: true }],
    'setContactInfo',
    [M, W, { identityId: I, contactId: C, hidden: true }],
    'deferredUntilTwoContacts',
    'no alias or note',
  ),
  forward(
    'setContactInfoWithWaitResult',
    [M, W, { identityId: I, contactId: C, alias: 'Bob', hidden: false }],
    'setContactInfoWithWaitResult',
    [M, W, { identityId: I, contactId: C, alias: 'Bob', hidden: false }],
    { value: 'published', evidence: written('dashpay_contact_info_create') },
  ),
  forward(
    'setContactInfoWithWaitResult',
    [M, W, { identityId: I, contactId: C, hidden: true }],
    'setContactInfoWithWaitResult',
    [M, W, { identityId: I, contactId: C, hidden: true }],
    { value: 'deferredUntilTwoContacts', evidence: noSteps },
    'published nothing',
  ),
  forward('ignoreContactSender', [M, W, I, C], 'ignoreContactSender', [M, W, I, C], undefined),
  forward('unignoreContactSender', [M, W, I, C], 'unignoreContactSender', [M, W, I, C], undefined),
  forward(
    'dashPayIgnoredSenders',
    [M, I],
    'dashPayIgnoredSenders',
    [M, I],
    [{ ownerIdentityId: I, ignoredSenderId: C, ignoredAtMs: '1765000000000' }],
  ),
  forward('acceptPrivateContactRequest', [M, W, I, C, 0], 'acceptPrivateContactRequest', [M, W, I, C, 0, null], {
    missingShieldedAddress: { reason: 'shieldedNotSetUp', isExpected: false },
  }),
  forward(
    'acceptPrivateContactRequest',
    [M, W, I, C, 0, 'leaveOut'],
    'acceptPrivateContactRequest',
    [M, W, I, C, 0, 'leaveOut'],
    { missingShieldedAddress: { reason: 'notWanted', isExpected: true } },
    'no shielded address wanted',
  ),
  forward(
    'acceptPrivateContactRequestWithWaitResult',
    [M, W, I, C, 0],
    'acceptPrivateContactRequestWithWaitResult',
    [M, W, I, C, 0, null],
    {
      value: { missingShieldedAddress: { reason: 'shieldedNotSetUp', isExpected: false } },
      evidence: written('dashpay_private_contact_request'),
    },
  ),
  forward(
    'acceptPrivateContactRequestWithWaitResult',
    [M, W, I, C, 0, 'leaveOut'],
    'acceptPrivateContactRequestWithWaitResult',
    [M, W, I, C, 0, 'leaveOut'],
    { value: { missingShieldedAddress: null }, evidence: noSteps },
    'a reply the wallet tracked already',
  ),
  forward('acceptPublicContactRequest', [M, W, I, C], 'acceptPublicContactRequest', [M, W, I, C, null], {
    missingShieldedAddress: null,
  }),
  forward(
    'acceptPublicContactRequest',
    [M, W, I, C, 'leaveOut'],
    'acceptPublicContactRequest',
    [M, W, I, C, 'leaveOut'],
    { missingShieldedAddress: { reason: 'notWanted', isExpected: true } },
    'no shielded address wanted',
  ),
  forward(
    'acceptPublicContactRequestWithWaitResult',
    [M, W, I, C],
    'acceptPublicContactRequestWithWaitResult',
    [M, W, I, C, null],
    { value: { missingShieldedAddress: null }, evidence: noSteps },
    'a reply the wallet tracked already',
  ),
  forward(
    'privateContactReadiness',
    [M, W, I],
    'privateContactReadiness',
    [M, W, I],
    {
      privatePaymentsRestored: true,
      privateStoreRead: false,
      unresolvedPrivatePayment: false,
      privatePaymentsRestoreFailed: false,
    },
  ),
  forward('privatePaymentsRestoreFailure', [M, W, I], 'privatePaymentsRestoreFailure', [M, W, I], null),
  forward('syncKeyExchangeContactRequests', [M, W], 'syncKeyExchangeContactRequests', [M, W], {
    newRequestCount: 1,
    entriesRead: '18446744073709551615',
    requestsOpened: '2',
    requestsRejected: '0',
    entriesNotYet: '3',
    entriesNotServed: '4',
    bucketsReadCount: 31,
    identitiesWaitingCount: 1,
    unpersistedIdentityCount: 0,
    identitiesReplacedCount: 0,
    wrappingKeyUnavailable: true,
    disposition: 'blocked',
  }),
  forward(
    'privatePaymentsRestoreFailure',
    [M, W, I],
    'privatePaymentsRestoreFailure',
    [M, W, I],
    'the shielded store is not configured',
    'a reason',
  ),
  forward('contactRequestRoute', [M, W, I, C], 'contactRequestRoute', [M, W, I, C], 'keyExchange'),
  forward(
    'contactRequestRoute',
    [M, W, I],
    'contactRequestRoute',
    [M, W, I, null],
    'classicalKeysMissing',
    'no contact named yet',
  ),
  forward(
    'sendKeyExchangeContactRequest',
    [M, W, { account: 0, senderId: I, recipientId: C, intent: 'first', accountLabel: 'Main' }],
    'sendKeyExchangeContactRequest',
    [M, W, { account: 0, senderId: I, recipientId: C, intent: 'first', accountLabel: 'Main' }],
    'sent',
  ),
  forward(
    'sendKeyExchangeContactRequest',
    [M, W, { account: 1, senderId: I, recipientId: C, intent: 'rotation' }],
    'sendKeyExchangeContactRequest',
    [M, W, { account: 1, senderId: I, recipientId: C, intent: 'rotation' }],
    'alreadySent',
    'a rotation, no label',
  ),
  forward(
    'sendKeyExchangeContactRequestFromCode',
    [M, W, { account: 0, senderId: I, recipientId: C, code: 'dash:?du=bob&dapk=ef' }],
    'sendKeyExchangeContactRequestFromCode',
    [M, W, { account: 0, senderId: I, recipientId: C, code: 'dash:?du=bob&dapk=ef' }],
    { outcome: 'sent', hasContactCodeProof: null },
  ),
  forward(
    'sendKeyExchangeContactRequestWithWaitResult',
    [M, W, { account: 0, senderId: I, recipientId: C, intent: 'first', accountLabel: 'Main' }],
    'sendKeyExchangeContactRequestWithWaitResult',
    [M, W, { account: 0, senderId: I, recipientId: C, intent: 'first', accountLabel: 'Main' }],
    { value: 'sent', evidence: written('dashpay_key_exchange_contact_request') },
  ),
  forward(
    'sendKeyExchangeContactRequestWithWaitResult',
    [M, W, { account: 1, senderId: I, recipientId: C, intent: 'rotation' }],
    'sendKeyExchangeContactRequestWithWaitResult',
    [M, W, { account: 1, senderId: I, recipientId: C, intent: 'rotation' }],
    { value: 'alreadySent', evidence: noSteps },
    'a request the wallet had sent',
  ),
  forward(
    'sendKeyExchangeContactRequestFromCodeWithWaitResult',
    [M, W, { account: 0, senderId: I, recipientId: C, code: 'dash:?du=bob&dapk=ef' }],
    'sendKeyExchangeContactRequestFromCodeWithWaitResult',
    [M, W, { account: 0, senderId: I, recipientId: C, code: 'dash:?du=bob&dapk=ef' }],
    { value: { outcome: 'sent', hasContactCodeProof: true }, evidence: written('dashpay_key_exchange_contact_request') },
  ),
  forward(
    'acceptContactRequestThroughKeyExchange',
    [M, W, I, C, 0],
    'acceptContactRequestThroughKeyExchange',
    [M, W, I, C, 0],
    undefined,
  ),
  forward(
    'acceptContactRequestThroughKeyExchangeWithWaitResult',
    [M, W, I, C, 0],
    'acceptContactRequestThroughKeyExchangeWithWaitResult',
    [M, W, I, C, 0],
    written('dashpay_key_exchange_contact_request'),
  ),
  forward(
    'acceptContactRequestThroughKeyExchangeWithWaitResult',
    [M, W, I, C, 1],
    'acceptContactRequestThroughKeyExchangeWithWaitResult',
    [M, W, I, C, 1],
    adoptedRequest,
    'a public request a proved read of this call returned, taken as the reply',
  ),
  forward('keyExchangeRequestPending', [M, W, I, C], 'keyExchangeRequestPending', [M, W, I, C], true),
  forward('latestContactRequests', [M, W, I, C], 'latestContactRequests', [M, W, I, C], {
    sent: 'keyExchange',
    received: 'olderType',
    rotation: 'possible',
  }),
  forward('syncContactRequestsReporting', [M, W], 'syncContactRequestsReporting', [M, W], {
    failedIdentityIds: [I],
    degradedIdentityIds: [],
    unpersistedIdentityIds: [C],
    identitiesAttempted: 3,
    complete: false,
    reachedNone: false,
  }),
  forward('privatePairHeld', [M, W, I, C], 'privatePairHeld', [M, W, I, C], true),
  forward('publicContactRequestUnconfirmed', [M, W, I, C], 'publicContactRequestUnconfirmed', [M, W, I, C], false),

  // Payments
  forward(
    'sendDashPayPayment',
    [M, W, { fromIdentityId: I, toContactIdentityId: C, amountDuffs: '150000', memo: 'lunch' }],
    'sendDashPayPayment',
    [M, W, { fromIdentityId: I, toContactIdentityId: C, amountDuffs: '150000', memo: 'lunch' }],
    { txid: 'ab'.repeat(32), feeDuffs: '226' },
  ),
  forward(
    'sendDashPayPayment',
    [M, W, { fromIdentityId: I, toContactIdentityId: C, amountDuffs: '150000' }],
    'sendDashPayPayment',
    [M, W, { fromIdentityId: I, toContactIdentityId: C, amountDuffs: '150000' }],
    null,
    'no memo, no result',
  ),
  forward('contactPaymentSpendableBalance', [M, W], 'contactPaymentSpendableBalance', [M, W], '250000000'),
  forward('refreshDashPayPayments', [M, W, I], 'refreshDashPayPayments', [M, W, I], [payment]),
  forward('refreshDashPayPayments', [M, W, I], 'refreshDashPayPayments', [M, W, I], null, 'an identity not held'),
  forward(
    'dashPayPayments',
    [M, I],
    'dashPayPayments',
    [M, I],
    [{ ...payment, ownerIdentityId: I, createdAtMs: '1765000000000' }],
  ),

  // Invitations
  forward('invitationDuffsLimits', [], 'invitationDuffsLimits', [], { minDuffs: '10000', maxDuffs: '100000000' }),
  forward('invitationMinimumDuffs', [M, W], 'invitationMinimumDuffs', [M, W], '120000'),
  forward(
    'createInvitation',
    [M, W, { amountDuffs: '120000', fundingAccount: 0, inviterIdentityId: I, inviterUsername: 'alice', nowUnix: '1765000000' }],
    'createInvitation',
    [M, W, { amountDuffs: '120000', fundingAccount: 0, inviterIdentityId: I, inviterUsername: 'alice', nowUnix: '1765000000' }],
    URI,
  ),
  forward(
    'createInvitation',
    [M, W, { amountDuffs: '120000', fundingAccount: 0, nowUnix: '1765000000' }],
    'createInvitation',
    [M, W, { amountDuffs: '120000', fundingAccount: 0, nowUnix: '1765000000' }],
    URI,
    'a pure funding voucher',
  ),
  forward(
    'parseInvitation',
    [M, W, URI],
    'parseInvitation',
    [M, W, URI],
    {
      structurallyValid: true,
      isInstant: true,
      hasInviter: true,
      inviterUsername: 'alice',
      amountDuffs: '0',
      expiryUnix: '0',
      inviterDisplayName: null,
      inviterAvatarUrl: null,
    },
  ),
  forward('invitations', [M, W], 'invitations', [M, W], [invitation]),
  forward(
    'claimInvitation',
    [M, W, { uri: URI, identityIndex: 2, keys: claimKeys, nowUnix: '1765000000' }],
    'claimInvitation',
    [M, W, { uri: URI, identityIndex: 2, keys: claimKeys, nowUnix: '1765000000' }],
    C,
  ),
  forward(
    'claimInvitationWithWaitResult',
    [M, W, { uri: URI, identityIndex: 2, keys: claimKeys, nowUnix: '1765000000' }],
    'claimInvitationWithWaitResult',
    [M, W, { uri: URI, identityIndex: 2, keys: claimKeys, nowUnix: '1765000000' }],
    { value: C, evidence: claimEffectProvedLater },
  ),
  forward(
    'reclaimInvitationAsTopUp',
    [M, W, { identityId: I, outPointTxid: 'cd'.repeat(32), outPointVout: 1 }],
    'reclaimInvitationAsTopUp',
    [M, W, { identityId: I, outPointTxid: 'cd'.repeat(32), outPointVout: 1 }],
    '12000000000',
  ),
  forward(
    'reclaimInvitationAsTopUpWithWaitResult',
    [M, W, { identityId: I, outPointTxid: 'cd'.repeat(32), outPointVout: 1 }],
    'reclaimInvitationAsTopUpWithWaitResult',
    [M, W, { identityId: I, outPointTxid: 'cd'.repeat(32), outPointVout: 1 }],
    { value: '12000000000', evidence: toppedUpEvidence },
  ),
  forward(
    'reclaimInvitationAsNewIdentity',
    [M, W, { outPointTxid: 'cd'.repeat(32), outPointVout: 1, identityIndex: 3, keys: [claimKeys[0]] }],
    'reclaimInvitationAsNewIdentity',
    [M, W, { outPointTxid: 'cd'.repeat(32), outPointVout: 1, identityIndex: 3, keys: [claimKeys[0]] }],
    C,
  ),
  forward(
    'reclaimInvitationAsNewIdentityWithWaitResult',
    [M, W, { outPointTxid: 'cd'.repeat(32), outPointVout: 1, identityIndex: 3, keys: [claimKeys[0]] }],
    'reclaimInvitationAsNewIdentityWithWaitResult',
    [M, W, { outPointTxid: 'cd'.repeat(32), outPointVout: 1, identityIndex: 3, keys: [claimKeys[0]] }],
    { value: C, evidence: adoptedEvidence },
  ),
];
