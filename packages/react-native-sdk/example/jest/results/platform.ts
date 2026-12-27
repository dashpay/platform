/**
 * What the native mock resolves with in `__tests__/Coverage.test.tsx`, per
 * call of the package's `platform.ts`, where a screen's fill-in reads the result
 * (a list, an object). Every call not listed in any `results/*.ts` resolves
 * `null`.
 */
const transaction = {
  hash: 'cd'.repeat(32),
  code: 0,
  executed: true,
  gasUsed: '12345',
  resultData: '',
  type: 'IdentityCreditTransfer',
  ownerId: '5DbLwAxGBzUzo81VewMUwn4b5P4bpv9FNFybi25XB5Bk',
};

export const RESULTS: Readonly<Record<string, unknown>> = {
  getBlocks: {
    proved: true,
    blocks: [
      {
        height: '42',
        hash: 'ee'.repeat(32),
        timeMs: '1700000000000',
        coreChainLockedHeight: 2000000,
        appHash: 'ff'.repeat(32),
        proposerProTxHash: 'ab'.repeat(32),
        transactions: [transaction],
      },
    ],
  },
  getOwnerTransactionsInBlock: {
    proved: true,
    height: '42',
    transactions: [transaction],
  },
  getStateTransitionStatusByHash: {
    proved: true,
    status: 'inBlock',
    blockHeight: '42',
    blockHash: 'ee'.repeat(32),
    blockTimeMs: '1700000000000',
    transaction,
    height: null,
    error: null,
    nodeHeight: null,
  },
  storageCounts: [{ model: 'PersistentWallet', count: '1' }],
  keychainService: 'org.dashfoundation.wallet',
  listKeychainItems: [
    {
      service: 'org.dashfoundation.wallet',
      account: 'wallet.mnemonic.aa',
      createdAtMs: '1700000000000',
      modifiedAtMs: null,
      accessibleLevel: 'dk',
      synchronizable: false,
      label: null,
      itemDescription: null,
      comment: null,
      creator: null,
      genericMetadata: null,
      genericDataBytes: 0,
    },
  ],
  listWalletStorageEntryNames: ['mnemonic.aa'],
};
