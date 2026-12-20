/**
 * The wallet screens' app logic (`walletLogic.ts`, `QrCode.tsx`): what the
 * reference apps compute in their own code from the SDK's plain results.
 *
 * @format
 */

import type {
  StoredCoreAddress,
  StoredTransaction,
  StoredTxo,
  StoredWallet,
} from '@dashevo/react-native-sdk';
import { qrRows } from '../src/screens/wallet/QrCode';
import {
  dashToDuffs,
  displayTxid,
  duffsToDash,
  nextReceiveAddress,
  orphanWalletIds,
  parsePaymentLink,
  quizTap,
  recoveryManager,
  shuffledIndexes,
  sortTransactions,
  walletTxids,
} from '../src/screens/wallet/walletLogic';

const ACCOUNT = {
  accountType: 0,
  accountIndex: 0,
  standardTag: 0,
  registrationIndex: 0,
  keyClass: 0,
  userIdentityId: null,
  friendIdentityId: null,
};

function address(
  name: string,
  index: number,
  change: Partial<StoredCoreAddress> = {},
): StoredCoreAddress {
  return {
    address: name,
    account: ACCOUNT,
    publicKey: null,
    keyType: 0,
    poolTypeTag: 0,
    addressIndex: index,
    derivationPath: `m/44'/1'/0'/0/${index}`,
    isUsed: false,
    firstSeenHeight: 0,
    lastSeenHeight: 0,
    balance: '0',
    createdAtMs: '0',
    lastUpdatedMs: '0',
    ...change,
  };
}

function txo(at: string, change: Partial<StoredTxo> = {}): StoredTxo {
  return {
    outpoint: '00',
    txid: null,
    vout: 0,
    amount: '1',
    address: at,
    height: 0,
    isCoinbase: false,
    isConfirmed: true,
    isInstantLocked: false,
    isLocked: false,
    isSpent: false,
    spendingTxid: null,
    createdAtMs: '0',
    lastUpdatedMs: '0',
    ...change,
  };
}

function transaction(
  txid: string,
  context: number,
  firstSeen: string,
): StoredTransaction {
  return {
    txid,
    transactionData: '',
    context,
    blockHeight: 0,
    blockHash: null,
    blockTimestamp: 0,
    blockPosition: null,
    direction: 0,
    transactionType: 'Standard',
    transactionTypeKind: 0,
    netAmount: '0',
    fee: null,
    label: '',
    firstSeen,
    createdAtMs: '0',
    lastUpdatedMs: '0',
  };
}

test('should convert DASH and duffs exactly, without floating point', () => {
  expect(dashToDuffs('1')).toBe('100000000');
  expect(dashToDuffs('0.5')).toBe('50000000');
  expect(dashToDuffs('.25')).toBe('25000000');
  expect(dashToDuffs(' 21000000.00000001 ')).toBe('2100000000000001');
  expect(dashToDuffs('0.123456789')).toBeUndefined();
  expect(dashToDuffs('1,5')).toBeUndefined();
  expect(dashToDuffs('')).toBeUndefined();
  expect(dashToDuffs('.')).toBeUndefined();
  expect(duffsToDash('150000000')).toBe('1.50000000');
  expect(duffsToDash('-226')).toBe('-0.00000226');
  expect(duffsToDash('18446744073709551615')).toBe('184467440737.09551615');
});

test('should read a recipient as both reference apps parse a scanned payment', () => {
  expect(parsePaymentLink('  yAddr  ')).toStrictEqual({ address: 'yAddr' });
  expect(parsePaymentLink('DASH:yAddr')).toStrictEqual({ address: 'yAddr' });
  expect(parsePaymentLink('dash://yAddr?label=x&amount=0.25')).toStrictEqual({
    address: 'yAddr',
    amount: '0.25',
  });
  expect(parsePaymentLink('dash:yAddr?amount=0')).toStrictEqual({
    address: 'yAddr',
  });
  expect(parsePaymentLink('dash:yAddr?amount=1%2E5')).toStrictEqual({
    address: 'yAddr',
    amount: '1.5',
  });
  expect(parsePaymentLink('two words')).toBeUndefined();
  expect(parsePaymentLink('dash:')).toBeUndefined();
  expect(parsePaymentLink('')).toBeUndefined();
});

test('should run the seed quiz in phrase order, starting over on a wrong tap', () => {
  const words = ['apple', 'banana', 'apple'];
  expect(quizTap(words, 0, 'apple')).toStrictEqual({
    confirmed: 1,
    mistake: false,
  });
  expect(quizTap(words, 1, 'apple')).toStrictEqual({
    confirmed: 0,
    mistake: true,
  });
  expect(quizTap(words, 2, 'apple')).toStrictEqual({
    confirmed: 3,
    mistake: false,
  });
  expect(quizTap(words, 3, 'apple')).toStrictEqual({
    confirmed: 0,
    mistake: true,
  });

  const order = shuffledIndexes(12, () => 0.42);
  expect([...order].sort((a, b) => a - b)).toStrictEqual(
    Array.from({ length: 12 }, (_, index) => index),
  );
});

test('should find orphans case-insensitively and the next unused receive address', () => {
  const stored = [{ walletId: 'AA' } as StoredWallet];
  expect(orphanWalletIds(['aa', 'bb'], stored)).toStrictEqual(['bb']);

  const rows = [
    address('used', 0, { isUsed: true }),
    address('received', 1),
    address('change', 0, { poolTypeTag: 1 }),
    address('next', 3),
    address('later', 4),
    address('otherAccount', 2, {
      account: { ...ACCOUNT, accountIndex: 1 },
    }),
    address('bip32', 0, { account: { ...ACCOUNT, standardTag: 1 } }),
  ];
  expect(nextReceiveAddress(rows, [txo('received')])?.address).toBe('next');
  expect(nextReceiveAddress(rows, [], 1)?.address).toBe('otherAccount');
  expect(nextReceiveAddress([], [])).toBeUndefined();
});

test('should list each txid of the outputs once and sort mempool first, then newest', () => {
  expect(
    walletTxids([
      txo('a', { txid: 't1', spendingTxid: 't2' }),
      txo('b', { txid: 't1' }),
      txo('c', { txid: 't3' }),
    ]),
  ).toStrictEqual(['t1', 't2', 't3']);
  const sorted = sortTransactions([
    transaction('old', 3, '100'),
    transaction('new', 2, '300'),
    transaction('pending', 0, '50'),
  ]);
  expect(sorted.map(row => row.txid)).toStrictEqual(['pending', 'new', 'old']);
  expect(displayTxid('0102ff')).toBe('ff0201');
});

test('should draw a QR code of the address as square rows of runs', () => {
  const rows = qrRows('dash:yXdUpyNT4QN2ZGHAzK9tGfV8QnGtt2WS9r');
  expect(rows).toHaveLength(29);
  for (const runs of rows) {
    expect(runs.reduce((sum, run) => sum + run.length, 0)).toBe(29);
  }
  // A finder pattern opens the first row: seven dark modules.
  expect(rows[0][0]).toStrictEqual({ dark: true, length: 7 });
});

test('should recover on the manager opened for the stored network, else refuse, and without metadata on the session manager', () => {
  const networks = { m: 'testnet', main: 'mainnet' } as const;
  expect(recoveryManager('m', networks, ['testnet', 'mainnet'])).toStrictEqual({
    managerId: 'm',
  });
  expect(recoveryManager('m', networks, ['mainnet'])).toStrictEqual({
    managerId: 'main',
  });
  expect(recoveryManager('m', networks, null)).toStrictEqual({
    managerId: 'm',
  });
  expect(recoveryManager('m', networks, [])).toStrictEqual({ managerId: 'm' });
  expect(recoveryManager('typed', {}, undefined)).toStrictEqual({
    managerId: 'typed',
  });
  expect(recoveryManager('m', { m: 'testnet' }, ['devnet'])).toStrictEqual({
    refusal:
      'the wallet was stored for devnet: open a manager for devnet in this app first',
  });
  // A typed manager id whose network the app does not know is not trusted.
  expect(recoveryManager('typed', {}, ['testnet'])).toStrictEqual({
    refusal:
      'the wallet was stored for testnet: open a manager for testnet in this app first',
  });
});
