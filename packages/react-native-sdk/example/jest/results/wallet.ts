/**
 * What the native mock resolves with in `__tests__/Coverage.test.tsx`, per
 * call of the package's `wallet.ts`, where a screen's fill-in reads the
 * result. Every call not listed in any `results/*.ts` resolves `null`.
 */
const walletId = 'aa'.repeat(32);
const txid = '11'.repeat(32);
const address = 'yXdUpyNT4QN2ZGHAzK9tGfV8QnGtt2WS9r';
const account = {
  accountType: 0,
  accountIndex: 0,
  standardTag: 0,
  registrationIndex: 0,
  keyClass: 0,
  userIdentityId: null,
  friendIdentityId: null,
};

export const RESULTS: Readonly<Record<string, unknown>> = {
  generateMnemonic: 'abandon '.repeat(11).concat('about'),
  storedWallets: [
    {
      walletId,
      walletGroupId: null,
      networkRaw: 1,
      name: 'Main',
      description: null,
      birthHeight: 1200000,
      syncedHeight: 1250000,
      lastSynced: '1766200000',
      isImported: false,
      createdAtMs: '1766200000000',
      lastUpdatedMs: '1766200000000',
    },
  ],
  walletIdsWithMnemonic: [walletId, 'cc'.repeat(32)],
  walletAccounts: [
    {
      ...account,
      accountTypeName: 'BIP44',
      balanceConfirmed: '150000000',
      balanceUnconfirmed: '0',
      externalHighestUsed: 0,
      internalHighestUsed: -1,
      extendedPublicKeyBytes: null,
      createdAtMs: '1766200000000',
      lastUpdatedMs: '1766200000000',
    },
  ],
  walletCoreAddresses: [
    {
      address,
      account,
      publicKey: null,
      keyType: 0,
      poolTypeTag: 0,
      addressIndex: 0,
      derivationPath: "m/44'/1'/0'/0/0",
      isUsed: false,
      firstSeenHeight: 0,
      lastSeenHeight: 0,
      balance: '0',
      createdAtMs: '1766200000000',
      lastUpdatedMs: '1766200000000',
    },
  ],
  walletTxos: [
    {
      outpoint: `${txid}00000000`,
      txid,
      vout: 0,
      amount: '150000000',
      address,
      height: 1250001,
      isCoinbase: false,
      isConfirmed: true,
      isInstantLocked: true,
      isLocked: false,
      isSpent: false,
      spendingTxid: null,
      createdAtMs: '1766200000000',
      lastUpdatedMs: '1766200000000',
    },
  ],
  storedTransactions: [
    {
      txid,
      transactionData: '03000000',
      context: 3,
      blockHeight: 1250001,
      blockHash: null,
      blockTimestamp: 1766200000,
      blockPosition: null,
      direction: 0,
      transactionType: 'Standard',
      transactionTypeKind: 0,
      netAmount: '150000000',
      fee: null,
      label: '',
      firstSeen: '1766200000',
      createdAtMs: '1766200000000',
      lastUpdatedMs: '1766200000000',
    },
  ],
  walletIdentityKeys: [
    {
      identityId: 'bb'.repeat(32),
      identityIndex: 0,
      keyId: 0,
      purpose: '0',
      securityLevel: '0',
      keyType: '0',
      publicKeyData: `03${'44'.repeat(32)}`,
      readOnly: false,
      disabledAt: null,
      hasPrivateKeyIdentifier: true,
    },
  ],
  accountBalances: [
    {
      typeTag: 0,
      standardTag: 0,
      index: 0,
      registrationIndex: 0,
      keyClass: 0,
      userIdentityId: '00'.repeat(32),
      friendIdentityId: '00'.repeat(32),
      confirmed: '150000000',
      unconfirmed: '0',
      immature: '0',
      locked: '0',
      keysUsed: 1,
      keysTotal: 30,
    },
  ],
  walletKeychainMetadata: {
    name: 'Main',
    description: null,
    networks: ['testnet'],
    birthHeight: 1200000,
  },
};
