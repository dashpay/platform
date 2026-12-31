/**
 * Forwarding cases of `core.ts` (native module `DashSdk`), run by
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

const profile = {
  displayName: 'Alice',
  publicMessage: null,
  avatarUrl: 'https://example.org/a.png',
  avatarHash: 'ee'.repeat(32),
  avatarFingerprint: 'ff'.repeat(8),
  corePaymentAddress: `00${'11'.repeat(20)}`,
  platformPaymentAddress: null,
  shieldedAddress: ADDR,
};

const openOptions = {
  network: 'testnet' as const,
  contextProvider: 'trusted' as const,
  iosStorePath: '/data/store.sqlite',
  storesPostQuantumAddresses: true,
  androidKeySecurityPolicy: 'deviceBound' as const,
};
const devnetOptions = {
  network: 'devnet' as const,
  devnet: { name: 'mezcal', quorumUrl: 'https://quorums.example.org' },
};
const walletOptions = { mnemonic: 'abandon '.repeat(11).concat('about'), name: 'Main', birthHeight: 0 };
export const tipArgs = {
  walletId: W,
  source: { kind: 'identity' as const, identityId: I },
  username: 'alice',
  expectedRecipient: { identityId: C, address: ADDR },
  contactIdentityId: C,
  amount: '150000000000',
  memo: 'thanks',
};
const transferArgs = { walletId: W, account: 1, recipient: ADDR, amount: '1000', memo: 'rent' };
const shieldPlatformArgs = { walletId: W, shieldedAccount: 0, paymentAccount: 2, amount: '5000' };
const shieldIdentityArgs = { walletId: W, shieldedAccount: 0, identityId: I, amount: '7000' };
const contactArgs = { senderId: I, recipientId: C, intent: 'first' as const, accountLabel: 'Alice', autoAcceptProof: '0102' };
const privateContactArgs = { ...contactArgs, intent: 'again' as const, account: 3, shieldedAddress: 'leaveOut' as const };

/** The calls of `core.ts`, over the native module `DashSdk`. */
export const cases: ForwardCase[] = [
  // Setup
  forward('openManager', [openOptions], 'openManager', [openOptions], M),
  forward('openManager', [devnetOptions], 'openManager', [devnetOptions], M),
  forward('closeManager', [M], 'closeManager', [M], undefined),
  forward('configureShielded', [M, '/data/shielded.db'], 'configureShielded', [M, '/data/shielded.db'], undefined),
  forward('loadWallets', [M], 'loadWallets', [M], [W]),
  forward('createWallet', [M, walletOptions], 'createWallet', [M, walletOptions], W),
  forward('deleteWallet', [M, W], 'deleteWallet', [M, W], undefined),
  forward(
    'unlockWalletWithMnemonic',
    [M, W, 'abandon about'],
    'unlockWalletWithMnemonic',
    [M, W, 'abandon about'],
    undefined,
  ),
  forward('lockWallet', [M, W], 'lockWallet', [M, W], undefined),
  forward('walletIdentityIds', [M, W], 'walletIdentityIds', [M, W], [I]),
  forward(
    'discoverIdentities',
    [M, W, { startIndex: 2, gapLimit: 10 }],
    'discoverIdentities',
    [M, W, { startIndex: 2, gapLimit: 10 }],
    [I],
  ),
  forward('discoverIdentities', [M, W], 'discoverIdentities', [M, W, {}], [], 'no options passes an empty object'),
  // Names
  forward('resolveName', [M, W, 'alice.dash'], 'resolveName', [M, W, 'alice.dash'], I),
  forward('resolveName', [M, W, 'nobody'], 'resolveName', [M, W, 'nobody'], null, 'unregistered name'),
  forward('searchNames', [M, W, 'ali', 10], 'searchNames', [M, W, 'ali', 10], [{ fullName: 'alice.dash', identityId: I }]),
  // Profiles
  forward('getOwnProfile', [M, W, I], 'getOwnProfile', [M, W, I], profile),
  forward('getContactProfile', [M, W, I, C], 'getContactProfile', [M, W, I, C], null),
  forward('fetchProfile', [M, C], 'fetchProfile', [M, C], profile),
  forward(
    'paymentAddressString',
    ['shielded', ADDR, 'testnet'],
    'paymentAddressString',
    ['shielded', ADDR, 'testnet'],
    'tdash1zexample',
  ),
  // Shielded pool
  forward('bindShielded', [M, W, [0, 1]], 'bindShielded', [M, W, [0, 1]], undefined),
  forward('startShieldedSync', [M], 'startShieldedSync', [M], undefined),
  forward('stopShieldedSync', [M], 'stopShieldedSync', [M], undefined),
  forward('setShieldedSyncInterval', [M, '60'], 'setShieldedSyncInterval', [M, '60'], undefined),
  forward('syncShieldedNow', [M], 'syncShieldedNow', [M], undefined),
  forward('shieldedBalance', [M, W], 'shieldedBalance', [M, W], {
    walletId: W,
    revision: '7',
    state: {
      kind: 'ready',
      ordinarySpendableCredits: '9007199254740993',
      ordinaryReservedCredits: '9007199254740995',
      ordinaryBalanceEstablished: true,
      accounts: [{ account: 0, spendableCredits: '9007199254740993', reservedCredits: '9007199254740995', established: true, lastScannedIndex: '12', source: 'scannedThisSession' }],
    },
  }),
  forward('shieldedActivity', [M, W], 'shieldedActivity', [M, W], [
    {
      account: 0,
      entryId: 'ab'.repeat(32),
      kind: 3,
      direction: 1,
      status: 0,
      amount: '9007199254740993',
      fee: '1200000',
      blockHeight: null,
      createdAtMs: '1797600000000',
      identityId: null,
      counterparty: ADDR,
      memo: null,
      memoText: null,
      noteCommitments: ['0a'.repeat(32), '0b'.repeat(32)],
    },
    {
      account: 0,
      entryId: 'cd'.repeat(32),
      kind: 2,
      direction: 0,
      status: 1,
      amount: '1000',
      fee: null,
      blockHeight: '777',
      createdAtMs: '0',
      identityId: null,
      counterparty: null,
      // A text memo "rent": kind 1 (little-endian), then the zero-padded text.
      memo: `0100000072656e74${'00'.repeat(28)}`,
      memoText: 'rent',
      noteCommitments: ['0c'.repeat(32)],
    },
  ]),
  forward('shieldedDefaultAddress', [M, W, 0], 'shieldedDefaultAddress', [M, W, 0], ADDR),
  forward('prepareShieldedIdentityAddress', [M, W, I], 'prepareShieldedIdentityAddress', [M, W, I], ADDR),
  forward('shieldedIdentityBalance', [M, W, I], 'shieldedIdentityBalance', [M, W, I], {
    kind: 'available',
    account: 3,
    credits: '5000',
  }),
  forward('receivedShieldedPayments', [M, W, I], 'receivedShieldedPayments', [M, W, I], {
    isEstablished: true,
    isAccountProved: true,
    isEveryContactKnown: false,
    loneTransferFee: '150000000',
    movableCredits: '0',
    unspentFromContacts: '123000000',
    payments: [
      {
        noteCommitment: '0c'.repeat(32),
        paidTo: { kind: 'contact', contactId: C },
        credits: '123000000',
        seenAtHeight: '777',
        firstSeenMs: null,
        isSpent: false,
        needsOthersToSpend: true,
      },
    ],
  }),
  forward('parseShieldedTipAmount', [M, '1.5'], 'parseShieldedTipAmount', [M, '1.5'], '150000000000'),
  forward('reviewShieldedTip', [M, W, { kind: 'identity', identityId: I }, 'alice', C], 'reviewShieldedTip', [M, W, { kind: 'identity', identityId: I }, 'alice', C], {
    recipient: { identityId: C, address: ADDR },
    change: { kind: 'changed', previous: { identityId: I, address: ADDR } },
    unresolved: false,
  }),
  forward('reviewShieldedTip', [M, W, { kind: 'account', account: 5 }, 'alice'], 'reviewShieldedTip', [M, W, { kind: 'account', account: 5 }, 'alice', null], {
    recipient: { identityId: C, address: ADDR },
    change: { kind: 'maybePaid', recipient: { identityId: C, address: ADDR } },
    unresolved: true,
  }, 'no contact passes null'),
  forward('sendShieldedTip', [M, tipArgs], 'sendShieldedTip', [M, tipArgs], undefined),
  forward(
    'sendShieldedTipWithWaitResult',
    [M, tipArgs],
    'sendShieldedTipWithWaitResult',
    [M, tipArgs],
    written('shielded_transfer'),
  ),
  forward('shieldedTransfer', [M, transferArgs], 'shieldedTransfer', [M, transferArgs], undefined),
  forward(
    'shieldedTransferWithWaitResult',
    [M, transferArgs],
    'shieldedTransferWithWaitResult',
    [M, transferArgs],
    written('shielded_transfer'),
  ),
  forward('shieldFromPlatformAddress', [M, shieldPlatformArgs], 'shieldFromPlatformAddress', [M, shieldPlatformArgs], undefined),
  forward('shieldFromIdentity', [M, shieldIdentityArgs], 'shieldFromIdentity', [M, shieldIdentityArgs], '99000'),
  forward(
    'shieldFromIdentityWithWaitResult',
    [M, shieldIdentityArgs],
    'shieldFromIdentityWithWaitResult',
    [M, shieldIdentityArgs],
    { value: '99000', evidence: written('shield_from_identity') },
  ),
  // Contacts
  forward('startDashPaySync', [M], 'startDashPaySync', [M], undefined),
  forward('stopDashPaySync', [M], 'stopDashPaySync', [M], undefined),
  forward('setDashPaySyncInterval', [M, '30'], 'setDashPaySyncInterval', [M, '30'], undefined),
  forward('dashPaySyncNow', [M], 'dashPaySyncNow', [M], { success: 2, errors: 0, syncUnixSeconds: '1797600000' }),
  forward('sendContactRequest', [M, W, contactArgs], 'sendContactRequest', [M, W, contactArgs], {
    outcome: 'alreadySent',
    missingShieldedAddress: null,
  }),
  forward(
    'sendContactRequestWithWaitResult',
    [M, W, contactArgs],
    'sendContactRequestWithWaitResult',
    [M, W, contactArgs],
    { value: { outcome: 'sent', missingShieldedAddress: null }, evidence: written('dashpay_contact_request') },
  ),
  forward(
    'sendPrivateContactRequest',
    [M, W, privateContactArgs],
    'sendPrivateContactRequest',
    [M, W, privateContactArgs],
    { outcome: 'sent', missingShieldedAddress: { reason: 'notWanted', isExpected: true } },
  ),
  forward(
    'sendPrivateContactRequestWithWaitResult',
    [M, W, privateContactArgs],
    'sendPrivateContactRequestWithWaitResult',
    [M, W, privateContactArgs],
    {
      value: { outcome: 'sent', missingShieldedAddress: { reason: 'notWanted', isExpected: true } },
      evidence: written('dashpay_private_contact_request'),
    },
  ),
  forward('syncContactRequests', [M, W], 'syncContactRequests', [M, W], undefined),
  forward('syncPrivateContactRequests', [M, W, 5], 'syncPrivateContactRequests', [M, W, 5], {
    requestCount: 2,
    pagesRead: 5,
    rejectedCount: 0,
    nextPosition: '18446744073709551615',
    complete: false,
    unpersistedIdentityCount: 0,
  }),
  forward('syncPrivateContactRequests', [M, W], 'syncPrivateContactRequests', [M, W, null], {
    requestCount: 0,
    pagesRead: 1,
    rejectedCount: 0,
    nextPosition: '0',
    complete: true,
    unpersistedIdentityCount: 0,
  }, 'no page limit passes null'),
  forward('contactLists', [M, W, I], 'contactLists', [M, W, I], { incoming: [C], outgoing: [], established: [] }),
  forward('acceptContactRequest', [M, W, I, C, 0], 'acceptContactRequest', [M, W, I, C, 0, null], {
    missingShieldedAddress: { reason: 'networkDoesNotCarryIt', isExpected: true },
  }),
  forward(
    'acceptContactRequest',
    [M, W, I, C, 0, 'leaveOut'],
    'acceptContactRequest',
    [M, W, I, C, 0, 'leaveOut'],
    { missingShieldedAddress: { reason: 'notWanted', isExpected: true } },
    'no shielded address wanted',
  ),
  forward('privateContact', [M, W, I, C], 'privateContact', [M, W, I, C], {
    receivedPrivately: true,
    sentPrivately: false,
    shieldedAddress: ADDR,
  }),
  forward(
    'reserveContactPaymentAddress',
    [M, W, I, C],
    'reserveContactPaymentAddress',
    [M, W, I, C],
    'yNPbcFfabtNmmxKdGwhHomdYfVs6gikbPf',
  ),
];
