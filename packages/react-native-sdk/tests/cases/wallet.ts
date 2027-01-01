/**
 * Forwarding cases of `wallet.ts` (native module `DashSdkWallet`), run by
 * `tests/forwarding.test.ts`.
 */
import { forward, I, M, W } from '../helpers/forwarding';
import type { ForwardCase } from '../helpers/forwarding';

const phrase = 'abandon '.repeat(11).concat('about');
const txid = '11'.repeat(32);
const address = 'yXdUpyNT4QN2ZGHAzK9tGfV8QnGtt2WS9r';

const accountKey = {
  accountType: 0,
  accountIndex: 0,
  standardTag: 0,
  registrationIndex: 0,
  keyClass: 0,
  userIdentityId: null,
  friendIdentityId: null,
};

export const storedWallet = {
  walletId: W,
  walletGroupId: null,
  networkRaw: 1,
  name: 'Main',
  description: null,
  birthHeight: 1_200_000,
  syncedHeight: 1_250_000,
  lastSynced: '1766200000',
  isImported: false,
  createdAtMs: '1766200000000',
  lastUpdatedMs: '1766200000500',
};

export const storedAccount = {
  ...accountKey,
  accountTypeName: 'BIP44',
  balanceConfirmed: '150000000',
  balanceUnconfirmed: '0',
  externalHighestUsed: 3,
  internalHighestUsed: -1,
  extendedPublicKeyBytes: '04'.repeat(78),
  createdAtMs: '1766200000000',
  lastUpdatedMs: '1766200000000',
};

export const storedCoreAddress = {
  address,
  account: accountKey,
  publicKey: `02${'22'.repeat(32)}`,
  keyType: 0,
  poolTypeTag: 0,
  addressIndex: 4,
  derivationPath: "m/44'/1'/0'/0/4",
  isUsed: false,
  firstSeenHeight: 0,
  lastSeenHeight: 0,
  balance: '0',
  createdAtMs: '1766200000000',
  lastUpdatedMs: '1766200000000',
};

export const storedTxo = {
  outPointHex: `${txid}:0`,
  txid,
  vout: 0,
  amount: '150000000',
  address,
  height: 1_250_001,
  isCoinbase: false,
  isConfirmed: true,
  isInstantLocked: true,
  isLocked: false,
  isSpent: false,
  spendingTxid: null,
  createdAtMs: '1766200000000',
  lastUpdatedMs: '1766200000000',
};

export const storedTransaction = {
  txid,
  transactionData: '0300000001',
  context: 3,
  blockHeight: 1_250_001,
  blockHash: '33'.repeat(32),
  blockTimestamp: 1_766_200_000,
  blockPosition: 2,
  direction: 1,
  transactionType: 'Standard',
  transactionTypeKind: 0,
  netAmount: '-150000226',
  fee: '226',
  label: '',
  firstSeen: '1766200000',
  createdAtMs: '1766200000000',
  lastUpdatedMs: '1766200000000',
};

export const storedIdentityKey = {
  identityId: I,
  identityIndex: 0,
  keyId: 1,
  purpose: '0',
  securityLevel: '2',
  keyType: '0',
  publicKeyData: `03${'44'.repeat(32)}`,
  readOnly: false,
  disabledAt: null,
  hasPrivateKeyIdentifier: true,
};

const accountBalance = {
  typeTag: 0,
  standardTag: 0,
  index: 0,
  registrationIndex: 0,
  keyClass: 0,
  userIdentityId: '00'.repeat(32),
  friendIdentityId: '00'.repeat(32),
  confirmed: '18446744073709551615',
  unconfirmed: '0',
  immature: '0',
  locked: '0',
  keysUsed: 4,
  keysTotal: 30,
};

/** An open shield from an identity, as iOS sends it. */
export const pendingOperation = {
  id: '0a'.repeat(16),
  walletId: W,
  kind: { kind: 'shieldFromIdentity' as const, identityId: I },
  status: { kind: 'dispatched' as const },
  isOpen: true,
  outcomeApplied: false,
  isStalled: false,
  canAbandon: true,
  createdAtUnixSeconds: '1766200000',
  lastAttemptAtUnixSeconds: '1766200060',
  closedAtUnixSeconds: null,
  rebroadcasts: 1,
};

const metadata = { name: 'Main', description: null, networks: ['testnet'], birthHeight: 1_200_000 };
const sendArgs = {
  recipients: [
    { address, amount: '100000' },
    { address: 'yLk8Z5hQ6kq2Nu2Ri1Q3qkT8T5aHn7LGg1', amount: '250000' },
  ],
  accountType: 'allSpendable' as const,
  accountIndex: 0,
};

/** The calls of `wallet.ts`, over the native module `DashSdkWallet`. */
export const cases: ForwardCase[] = [
  // Mnemonics
  forward('generateMnemonic', [12], 'generateMnemonic', [12], phrase),
  forward('generateMnemonic', [25], 'generateMnemonic', [25], phrase, 'a count the SDKs refuse is passed unchanged'),
  forward('validateMnemonic', [phrase], 'validateMnemonic', [phrase], true),
  forward('validateMnemonic', ['not a phrase'], 'validateMnemonic', ['not a phrase'], false, 'an invalid phrase'),

  // Secure storage
  forward('walletMnemonic', [M, W], 'walletMnemonic', [M, W], phrase),
  forward('walletMnemonic', [M, W], 'walletMnemonic', [M, W], null, 'none stored, on Android'),
  forward('walletIdsWithMnemonic', [M], 'walletIdsWithMnemonic', [M], [W]),
  forward('deleteWalletMnemonic', [M, W], 'deleteWalletMnemonic', [M, W], undefined),
  forward('walletKeychainMetadata', [M, W], 'walletKeychainMetadata', [M, W], metadata),
  forward('walletKeychainMetadata', [M, W], 'walletKeychainMetadata', [M, W], null, 'none stored'),
  forward('setWalletKeychainMetadata', [M, W, { name: 'Renamed' }], 'setWalletKeychainMetadata', [M, W, { name: 'Renamed' }], undefined),
  forward('deleteWalletKeychainMetadata', [M, W], 'deleteWalletKeychainMetadata', [M, W], undefined),

  // Stored rows
  forward('storedWallets', [M], 'storedWallets', [M], [storedWallet]),
  forward('walletAccounts', [M, W], 'walletAccounts', [M, W], [storedAccount]),
  forward('walletCoreAddresses', [M, W], 'walletCoreAddresses', [M, W], [storedCoreAddress]),
  forward('walletTxos', [M, W], 'walletTxos', [M, W], [storedTxo]),
  forward('storedTransactions', [M, W, [txid]], 'storedTransactions', [M, W, [txid]], [storedTransaction]),
  forward(
    'storedTransactions',
    [M, W, [txid]],
    'storedTransactions',
    [M, W, [txid]],
    [{ ...storedTransaction, direction: null, netAmount: null, fee: null }],
    'this wallet not yet accounted',
  ),
  forward('storedTransactions', [M, W, []], 'storedTransactions', [M, W, []], [], 'no txids'),
  forward('walletIdentityKeys', [M, W], 'walletIdentityKeys', [M, W], [storedIdentityKey]),

  // Balances and unlock
  forward('accountBalances', [M, W], 'accountBalances', [M, W], [accountBalance]),
  forward('walletBalance', [M, W], 'walletBalance', [M, W], {
    confirmed: '150000000',
    unconfirmed: '0',
    immature: '0',
    locked: '0',
  }),
  forward('unlockWallet', [M, W], 'unlockWallet', [M, W], true),
  forward('unlockWallet', [M, W], 'unlockWallet', [M, W], false, 'a watch-only wallet'),
  forward('walletUnlockStatus', [M, W], 'walletUnlockStatus', [M, W], {
    pendingAccountBuilds: 2,
    seedMismatch: false,
    draining: true,
  }),
  forward('walletUnlockStatus', [M, W], 'walletUnlockStatus', [M, W], null, 'none published'),

  // Keys
  forward('accountExtendedPublicKey', ['04'.repeat(78)], 'accountExtendedPublicKey', ['04'.repeat(78)], 'tpubD6Nz'),
  forward(
    'providerKey',
    [M, W, { kind: 'votingECDSA', index: 0, includePrivate: true }],
    'providerKey',
    [M, W, { kind: 'votingECDSA', index: 0, includePrivate: true }],
    {
      index: 0,
      publicKey: `02${'55'.repeat(32)}`,
      legacyPublicKey: null,
      nodeId: null,
      privateKey: '66'.repeat(32),
      address,
      privateKeyWif: 'not-a-real-wif',
    },
  ),
  forward('coreAddressPrivateKey', [M, W, address], 'coreAddressPrivateKey', [M, W, address], {
    hex: '77'.repeat(32),
    wif: 'not-a-real-wif',
  }),

  // Core payments
  forward('sendCoreTransaction', [M, W, sendArgs], 'sendCoreTransaction', [M, W, sendArgs], {
    kind: 'accepted',
    txid,
  }),
  forward(
    'sendCoreTransaction',
    [M, W, { recipients: [{ address, amount: '1' }] }],
    'sendCoreTransaction',
    [M, W, { recipients: [{ address, amount: '1' }] }],
    { kind: 'unknown', txid, reason: 'no answer', delivery: 'maybeSent', retryable: false },
    'an unconfirmed broadcast resolves',
  ),
  forward('validateCoreAddress', [address, 'testnet'], 'validateCoreAddress', [address, 'testnet'], true),
  forward('requestTestnetFaucet', [address], 'requestTestnetFaucet', [address], { kind: 'sent', txid, amount: 1 }),
  forward(
    'requestTestnetFaucet',
    [address],
    'requestTestnetFaucet',
    [address],
    { kind: 'rateLimited', message: 'try later' },
    'a refusal resolves',
  ),

  // Pending operations
  forward('pendingOperations', [M, W], 'pendingOperations', [M, W], [pendingOperation]),
  forward(
    'pendingOperations',
    [M, W],
    'pendingOperations',
    [M, W],
    [
      { ...pendingOperation, kind: { kind: 'unknown', tag: 23 }, status: { kind: 'unknown', raw: 8 } },
      { ...pendingOperation, kind: { kind: 'named by a newer SDK' }, status: { kind: 'named by a newer SDK' } },
      pendingOperation,
    ],
    'kinds and statuses this version does not know leave the list whole',
  ),
  forward('pendingOperationStoreStatus', [M], 'pendingOperationStoreStatus', [M], 'database'),
  ...[true, false].map((acknowledgePossibleExecution) => forward(
      'abandonPendingOperation',
      [M, W, { operationId: pendingOperation.id, acknowledgePossibleExecution }],
      'abandonPendingOperation',
      [M, W, { operationId: pendingOperation.id, acknowledgePossibleExecution }],
      undefined,
      `the acknowledgement ${acknowledgePossibleExecution} as given`,
    )),

  // Key health
  forward(
    'deriveIdentityKeyAtSlot',
    [M, W, { identityIndex: 0, keyId: 1, keyType: 0, expectedPublicKeyData: `03${'44'.repeat(32)}` }],
    'deriveIdentityKeyAtSlot',
    [M, W, { identityIndex: 0, keyId: 1, keyType: 0, expectedPublicKeyData: `03${'44'.repeat(32)}` }],
    {
      keyType: 0,
      identityIndex: 0,
      keyIndex: 1,
      derivationPath: "m/9'/1'/5'/0'/0'/0'/1'",
      publicKeyData: `03${'44'.repeat(32)}`,
      publicKeyHash: '88'.repeat(20),
    },
  ),
  forward(
    'probeIdentityKeyRecoverability',
    [M, `03${'44'.repeat(32)}`, 0],
    'probeIdentityKeyRecoverability',
    [M, `03${'44'.repeat(32)}`, 0],
    true,
  ),
  forward(
    'probeIdentityKeyRecoverability',
    [M, `03${'44'.repeat(32)}`],
    'probeIdentityKeyRecoverability',
    [M, `03${'44'.repeat(32)}`, null],
    false,
    'an omitted key type crosses as null',
  ),
  forward('repairIdentityKey', [M, W, I, 1], 'repairIdentityKey', [M, W, I, 1], `privkey.03${'44'.repeat(32)}`),
];
