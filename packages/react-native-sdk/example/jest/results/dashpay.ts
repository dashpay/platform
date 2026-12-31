/**
 * What the native mock resolves with in `__tests__/Coverage.test.tsx`, per
 * call of the package's `dashpay.ts`, where a screen's fill-in reads the result
 * (a list, an object). Every call not listed in any `results/*.ts` resolves
 * `null`.
 */
import { written } from './evidence';

const OWNER = '11'.repeat(32);
const BOB = '22'.repeat(32);
const CAROL = '33'.repeat(32);

/** One stored contact request row. */
export function storedRequest(
  contactIdentityId: string,
  isOutgoing: boolean,
  overrides: Record<string, unknown> = {},
): Record<string, unknown> {
  return {
    ownerIdentityId: OWNER,
    contactIdentityId,
    isOutgoing,
    senderKeyIndex: 1,
    recipientKeyIndex: 2,
    accountReference: 0,
    coreHeightCreatedAt: 1200000,
    createdAtMillis: '1765000000000',
    autoAcceptProof: null,
    paymentChannelBroken: false,
    contactAlias: null,
    contactNote: null,
    contactHidden: false,
    contactAccountLabel: null,
    ...overrides,
  };
}

export const RESULTS: Readonly<Record<string, unknown>> = {
  paymentAddressSupport: { core: true, platform: true, shielded: false },
  paymentAddressBytes: `8c${'44'.repeat(20)}`,
  dashPayContactRequests: [
    storedRequest(BOB, true, { contactAlias: 'Bob' }),
    storedRequest(BOB, false, { contactAlias: 'Bob', contactAccountLabel: 'Main' }),
    storedRequest(CAROL, false),
  ],
  dashPayIgnoredSenders: [
    { ownerIdentityId: OWNER, ignoredSenderId: CAROL, ignoredAtMs: '1765000000000' },
  ],
  dashPayPayments: [
    {
      ownerIdentityId: OWNER,
      counterpartyIdentityId: BOB,
      amountDuffs: '150000',
      direction: 0,
      status: 1,
      txid: 'ab'.repeat(32),
      memo: 'lunch',
      createdAtMs: '1765000000000',
    },
  ],
  invitationMinimumDuffs: '120000',
  invitations: [
    {
      outPointHex: `${'dc'.repeat(32)}:1`,
      outPointTxid: 'dc'.repeat(32),
      outPointVout: 1,
      walletId: 'aa'.repeat(32),
      fundingIndex: 0,
      amountDuffs: '120000',
      expiryUnix: '1765086400',
      createdAtSecs: '1765000000',
      hasInviter: true,
      status: 0,
      reclaimInFlight: false,
    },
  ],
  claimInvitation: '55'.repeat(32),
  claimInvitationWithWaitResult: { value: '55'.repeat(32), evidence: written('identity_create') },
  createProfileWithWaitResult: { value: { displayName: 'Alice' }, evidence: written('dashpay_profile_create') },
  updateProfileWithWaitResult: { value: { displayName: 'Alice' }, evidence: written('dashpay_profile_replace') },
  setContactInfoWithWaitResult: { value: 'published', evidence: written('dashpay_contact_info_create') },
  sendContactRequestFromQrWithWaitResult: {
    value: { outcome: 'sent', missingShieldedAddress: null },
    evidence: written('dashpay_contact_request'),
  },
  acceptPublicContactRequestWithWaitResult: {
    value: { missingShieldedAddress: null },
    evidence: written('dashpay_contact_request'),
  },
  // The DashPay writes paid from the shielded pool.
  acceptPrivateContactRequestWithWaitResult: {
    value: { missingShieldedAddress: null },
    evidence: written('dashpay_private_contact_request'),
  },
  sendKeyExchangeContactRequestWithWaitResult: {
    value: 'sent',
    evidence: written('dashpay_key_exchange_contact_request'),
  },
  sendKeyExchangeContactRequestFromCodeWithWaitResult: {
    value: { outcome: 'sent', hasContactCodeProof: null },
    evidence: written('dashpay_key_exchange_contact_request'),
  },
  acceptContactRequestThroughKeyExchangeWithWaitResult: written('dashpay_key_exchange_contact_request'),
};
