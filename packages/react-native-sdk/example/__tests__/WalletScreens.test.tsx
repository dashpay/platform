/**
 * The wallet screens' flows: what each makes of the SDK's results and which
 * calls it chains, with the session's handles. The app logic is what the
 * reference apps do in their own code; each call is still the plain one.
 * The jest preset runs as iOS.
 *
 * @format
 */

import { Platform } from 'react-native';
import {
  inputValue,
  isShown,
  allByTestId,
  open,
  output,
  press,
  renderApp,
  screen,
  settle,
  text,
  type,
  unmountApp,
} from '../jest/harness';
import {
  nativeCalls,
  nativeModule,
  resetNativeModule,
} from '../jest/nativeDashSdkMock';

const PHRASE =
  'abandon ability able about above absent absorb abstract absurd abuse access accident';
const WALLET = 'aa'.repeat(32);
const ORPHAN = 'cc'.repeat(32);

beforeEach(async () => {
  resetNativeModule();
  await renderApp();
  await type('session-managerId-input', 'm');
  await type('session-walletId-input', WALLET);
});

afterEach(unmountApp);

/** Every string the screen `key` renders, hidden or not, button titles included. */
function renderedStrings(key: string): string {
  const strings = (children: unknown): string[] =>
    Array.isArray(children)
      ? children.flatMap(strings)
      : typeof children === 'string'
      ? [children]
      : [];
  return screen(key)
    .findAll(node => typeof node.type === 'string')
    .flatMap(node => strings(node.props.children))
    .join(' ');
}

/** Whether any word of the phrase is rendered on the seed backup screen. */
function showsAPhraseWord(): boolean {
  const rendered = renderedStrings('walletSeedBackup');
  return ['abandon', 'absurd', 'accident'].some(word =>
    rendered.includes(word),
  );
}

/** Opens a manager for `network` that resolves as `id`, so the session knows its network. */
async function openManagerFor(id: string, network: 'testnet' | 'mainnet') {
  nativeModule.openManager.mockResolvedValueOnce(id);
  await open('wallet');
  await press(`openManager-network-${network}`);
  await press('openManager-button');
}

test('should render no word of the phrase unless revealed, and create the wallet only after the quiz', async () => {
  nativeModule.generateMnemonic.mockResolvedValue(PHRASE);
  nativeModule.createWallet.mockResolvedValue('dd'.repeat(32));
  await open('walletSeedBackup');

  await press('seedBackup-wordCount-12');
  await press('seedBackup-generate-button');
  // Neither the phrase nor a quiz chip shows a word before a reveal.
  expect(showsAPhraseWord()).toBe(false);
  expect(allByTestId('seedBackup-chip-0')).toHaveLength(0);
  await press('seedBackup-reveal-button');
  expect(text('seedBackup-words')).toContain('1. abandon');
  await press('seedBackup-reveal-button');
  expect(showsAPhraseWord()).toBe(false);

  await press('seedBackup-create-button');
  expect(text('seedBackup-create-status')).toBe('error');

  // Showing the quiz hides the phrase.
  await press('seedBackup-reveal-button');
  await press('seedBackup-quiz-button');
  expect(text('seedBackup-words')).not.toContain('abandon');
  expect(allByTestId('seedBackup-chip-0').length).toBeGreaterThan(0);

  // "ability" is the second word: tapped first, it starts over.
  await press('seedBackup-chip-1');
  expect(text('seedBackup-progress')).toBe('0 of 12 words');
  expect(isShown(allByTestId('seedBackup-mistake')[0])).toBe(true);
  for (let index = 0; index < 12; index += 1) {
    await press(`seedBackup-chip-${index}`);
  }
  expect(text('seedBackup-progress')).toBe('12 of 12 words');
  // Confirmed: the chips are gone and the confirmed words are not shown.
  expect(showsAPhraseWord()).toBe(false);

  await press('seedBackup-create-button');
  expect(nativeCalls()).toStrictEqual({
    generateMnemonic: [[12]],
    createWallet: [['m', { mnemonic: PHRASE }]],
  });
  expect(inputValue('session-walletId-input')).toBe('dd'.repeat(32));
});

test('should drop a phrase whose generate ends after the wallet was created', async () => {
  let late: (phrase: string) => void = () => undefined;
  nativeModule.generateMnemonic
    .mockResolvedValueOnce(PHRASE)
    .mockReturnValueOnce(new Promise<string>(resolve => (late = resolve)));
  nativeModule.createWallet.mockResolvedValue('dd'.repeat(32));
  await open('walletSeedBackup');

  await press('seedBackup-generate-button');
  await press('seedBackup-quiz-button');
  for (let index = 0; index < 12; index += 1) {
    await press(`seedBackup-chip-${index}`);
  }
  // A second generate is still running when the wallet is created.
  await press('seedBackup-generate-button');
  await press('seedBackup-create-button');
  expect(text('seedBackup-create-status')).toBe('ok');
  await settle(() => late(PHRASE));

  expect(output('seedBackup-generate')).toStrictEqual({
    call: 1,
    ok: true,
    value: { dropped: 'a later generate or a create replaced it' },
  });
  expect(text('seedBackup-progress')).toBe('0 of 0 words');
  await press('seedBackup-reveal-button');
  expect(showsAPhraseWord()).toBe(false);
});

test('should recover an orphan on the manager of its stored network, from its birth height, and keep the old entry', async () => {
  await openManagerFor('m', 'testnet');
  nativeModule.storedWallets.mockResolvedValue([{ walletId: WALLET }]);
  nativeModule.walletIdsWithMnemonic.mockResolvedValue([WALLET, ORPHAN]);
  nativeModule.walletMnemonic.mockResolvedValue(PHRASE);
  nativeModule.walletKeychainMetadata.mockResolvedValue({
    name: 'Savings',
    description: null,
    networks: ['testnet'],
    birthHeight: 900,
  });
  nativeModule.createWallet.mockResolvedValue('ee'.repeat(32));
  await open('walletStored');

  await press('storedWallets-button');
  await press('walletIdsWithMnemonic-button');
  expect(allByTestId(`walletStored-orphan-${WALLET}`)).toHaveLength(0);
  await press(`walletStored-orphan-${ORPHAN}`);
  await press('walletStored-recover-button');

  expect(text('walletStored-recover-status')).toBe('ok');
  expect(output('walletStored-recover')).toStrictEqual({
    call: 1,
    ok: true,
    value: {
      walletId: 'ee'.repeat(32),
      managerId: 'm',
      sameId: false,
      listsRead: true,
      note: 'recovered under another id: the old entry is kept, delete it here once the wallet is checked',
    },
  });
  const calls = nativeCalls();
  expect(calls.openManager).toHaveLength(1);
  delete calls.openManager;
  expect(calls).toStrictEqual({
    storedWallets: [['m'], ['m']],
    walletIdsWithMnemonic: [['m'], ['m']],
    walletMnemonic: [['m', ORPHAN]],
    walletKeychainMetadata: [['m', ORPHAN]],
    createWallet: [
      ['m', { mnemonic: PHRASE, name: 'Savings', birthHeight: 900 }],
    ],
  });
});

test('should recover from height 0 when no birth height is stored, on another opened manager of the stored network', async () => {
  await openManagerFor('main', 'mainnet');
  await openManagerFor('m', 'testnet');
  nativeModule.storedWallets.mockResolvedValue([]);
  nativeModule.walletIdsWithMnemonic.mockResolvedValue([ORPHAN]);
  nativeModule.walletMnemonic.mockResolvedValue(PHRASE);
  nativeModule.walletKeychainMetadata.mockResolvedValue({
    name: null,
    description: null,
    networks: ['mainnet'],
    birthHeight: null,
  });
  nativeModule.createWallet.mockResolvedValue(ORPHAN);
  await open('walletStored');

  await press('storedWallets-button');
  await press('walletIdsWithMnemonic-button');
  await press(`walletStored-orphan-${ORPHAN}`);
  await press('walletStored-recover-button');

  expect(nativeCalls().createWallet).toStrictEqual([
    ['main', { mnemonic: PHRASE, birthHeight: 0 }],
  ]);
  expect(nativeCalls().deleteWalletMnemonic).toBeUndefined();
});

test('should refuse to recover when no manager is open for the stored network, creating nothing', async () => {
  await openManagerFor('m', 'testnet');
  nativeModule.storedWallets.mockResolvedValue([]);
  nativeModule.walletIdsWithMnemonic.mockResolvedValue([ORPHAN]);
  nativeModule.walletMnemonic.mockResolvedValue(PHRASE);
  nativeModule.walletKeychainMetadata.mockResolvedValue({
    name: null,
    description: null,
    networks: ['mainnet'],
    birthHeight: 5,
  });
  await open('walletStored');

  await press('storedWallets-button');
  await press('walletIdsWithMnemonic-button');
  await press(`walletStored-orphan-${ORPHAN}`);
  await press('walletStored-recover-button');

  expect(text('walletStored-recover-status')).toBe('error');
  expect(text('walletStored-recover-output')).toContain(
    'open a manager for mainnet in this app first',
  );
  expect(nativeCalls().createWallet).toBeUndefined();
  expect(nativeCalls().deleteWalletMnemonic).toBeUndefined();
});

test('should show no orphan until both lists are read for this manager, and check again before deleting one', async () => {
  nativeModule.walletIdsWithMnemonic.mockResolvedValue([WALLET, ORPHAN]);
  nativeModule.storedWallets.mockRejectedValueOnce(new Error('store closed'));
  await open('walletStored');

  // A mnemonic list alone, or with a failed wallet read, finds no orphan.
  await press('walletIdsWithMnemonic-button');
  await press('storedWallets-button');
  expect(allByTestId(`walletStored-orphan-${WALLET}`)).toHaveLength(0);
  expect(allByTestId('walletStored-orphans-unknown').length).toBeGreaterThan(
    0,
  );

  nativeModule.storedWallets.mockResolvedValueOnce([{ walletId: WALLET }]);
  await press('storedWallets-button');
  expect(allByTestId(`walletStored-orphan-${ORPHAN}`).length).toBeGreaterThan(
    0,
  );

  // Another manager in the session: the lists read for "m" no longer count.
  await type('session-managerId-input', 'other');
  expect(allByTestId(`walletStored-orphan-${ORPHAN}`)).toHaveLength(0);
  await type('session-managerId-input', 'm');

  // The orphan's wallet was stored since the lists were read: refused.
  nativeModule.storedWallets.mockResolvedValueOnce([{ walletId: ORPHAN }]);
  await press(`walletStored-orphan-${ORPHAN}`);
  await press('walletStored-delete-button');
  expect(text('walletStored-delete-status')).toBe('error');
  expect(nativeCalls().deleteWalletMnemonic).toBeUndefined();

  nativeModule.storedWallets.mockResolvedValueOnce([{ walletId: WALLET }]);
  await press('walletStored-delete-button');
  expect(text('walletStored-delete-status')).toBe('ok');
  expect(nativeCalls().deleteWalletMnemonic).toStrictEqual([['m', ORPHAN]]);
  expect(nativeCalls().deleteWalletKeychainMetadata).toStrictEqual([
    ['m', ORPHAN],
  ]);
  expect(allByTestId(`walletStored-orphan-${ORPHAN}`)).toHaveLength(0);
});

test('should always mask a provider key result, also after includePrivate is set back to no', async () => {
  nativeModule.providerKey.mockResolvedValue({ privateKeyHex: 'f00dbabe' });
  await open('walletProviderKeys');

  await press('providerKey-includePrivate-yes');
  await press('providerKey-button');
  await press('providerKey-includePrivate-no');

  expect(text('providerKey-output')).not.toContain('f00dbabe');
  await press('providerKey-reveal-button');
  expect(text('providerKey-output')).toContain('f00dbabe');
});

test('should find the next unused receive address from the stored rows and draw its QR code', async () => {
  const account = {
    accountType: 0,
    accountIndex: 0,
    standardTag: 0,
    registrationIndex: 0,
    keyClass: 0,
    userIdentityId: null,
    friendIdentityId: null,
  };
  const row = (address: string, addressIndex: number, isUsed = false) => ({
    address,
    account,
    poolTypeTag: 0,
    addressIndex,
    derivationPath: `m/44'/1'/0'/0/${addressIndex}`,
    isUsed,
  });
  nativeModule.walletCoreAddresses.mockResolvedValue([
    row('yUsed', 0, true),
    row('yReceived', 1),
    row('yNextAddressForTheTestOnly', 2),
  ]);
  nativeModule.walletTxos.mockResolvedValue([{ address: 'yReceived' }]);
  await open('walletReceive');

  await press('walletReceive-load-button');

  expect(text('walletReceive-address')).toBe('yNextAddressForTheTestOnly');
  expect(text('walletReceive-path')).toBe("m/44'/1'/0'/0/2");
  expect(allByTestId('walletReceive-qr').length).toBeGreaterThan(0);
  expect(inputValue('requestTestnetFaucet-address-input')).toBe(
    'yNextAddressForTheTestOnly',
  );
});

test('should send every recipient in duffs, a pasted payment link included', async () => {
  nativeModule.sendCoreTransaction.mockResolvedValue({
    kind: 'accepted',
    txid: '11',
  });
  await open('walletSend');

  await type('walletSend-address-0-input', 'yFirst');
  await type('walletSend-amount-0-input', '1.5');
  await type('walletSend-paste-input', 'dash:ySecond?amount=0.25');
  await press('walletSend-paste-button');
  await press('sendCoreTransaction-button');

  expect(nativeCalls()).toStrictEqual({
    sendCoreTransaction: [
      [
        'm',
        WALLET,
        {
          recipients: [
            { address: 'yFirst', amount: '150000000' },
            { address: 'ySecond', amount: '25000000' },
          ],
        },
      ],
    ],
  });
  expect(output('sendCoreTransaction')).toStrictEqual({
    call: 1,
    ok: true,
    value: { kind: 'accepted', txid: '11' },
  });
});

test('should list the transactions of the txids that created or spent the outputs', async () => {
  nativeModule.walletTxos.mockResolvedValue([
    { txid: 't1', spendingTxid: 't2' },
    { txid: 't1', spendingTxid: null },
  ]);
  nativeModule.storedTransactions.mockResolvedValue([]);
  await open('walletTransactions');

  await press('walletTransactions-load-button');
  expect(inputValue('storedTransactions-txids-input')).toBe('t1,t2');
  await press('storedTransactions-button');

  expect(nativeCalls().walletTxos).toStrictEqual([['m', WALLET]]);
  expect(nativeCalls().storedTransactions).toStrictEqual([
    ['m', WALLET, ['t1', 't2']],
  ]);
});

test("should read the transactions as the screen's wallet sees them, and show an unknown side as unavailable", async () => {
  const row = {
    txid: 't1',
    transactionData: '03',
    context: 1,
    blockHeight: 0,
    blockHash: null,
    blockTimestamp: 0,
    blockPosition: null,
    direction: 1,
    transactionType: 'Standard',
    transactionTypeKind: 0,
    netAmount: '-1022600',
    fee: '22600',
    label: '',
    firstSeen: '2',
    createdAtMs: '0',
    lastUpdatedMs: '0',
  };
  nativeModule.storedTransactions.mockResolvedValue([
    row,
    {
      ...row,
      txid: 't2',
      firstSeen: '1',
      direction: null,
      netAmount: null,
      fee: null,
    },
  ]);
  await open('walletTransactions');
  await type('walletTransactions-walletId-input', ORPHAN);
  await type('storedTransactions-txids-input', 't1,t2');
  await press('storedTransactions-button');

  expect(nativeCalls().storedTransactions).toStrictEqual([
    ['m', ORPHAN, ['t1', 't2']],
  ]);
  expect(text('walletTransactions-row-0')).toBe(
    'Outgoing -0.01022600 DASHInstantSend, t1',
  );
  expect(text('walletTransactions-row-1')).toBe(
    'Direction unavailable Amount unavailableInstantSend, t2',
  );

  await press('walletTransactions-row-1');
  expect(renderedStrings('walletTransactionDetail')).not.toContain(
    'stored this transaction last',
  );
  expect(text('walletTransactionDetail-direction')).toContain(
    'Direction unavailable',
  );
  expect(text('walletTransactionDetail-amount')).toContain('unavailable');
  expect(text('walletTransactionDetail-fee')).toContain('unknown');
});

test("should drop the previous wallet's txids, rows and output, and a read still running for it, when the wallet changes", async () => {
  const row = {
    txid: 't1',
    transactionData: '03',
    context: 1,
    blockHeight: 0,
    blockHash: null,
    blockTimestamp: 0,
    blockPosition: null,
    direction: 1,
    transactionType: 'Standard',
    transactionTypeKind: 0,
    netAmount: '-1022600',
    fee: '22600',
    label: '',
    firstSeen: '1',
    createdAtMs: '0',
    lastUpdatedMs: '0',
  };
  nativeModule.storedTransactions.mockResolvedValueOnce([row]);
  await open('walletTransactions');
  await type('storedTransactions-txids-input', 't1');
  await press('storedTransactions-button');
  expect(allByTestId('walletTransactions-row-0')).not.toHaveLength(0);
  expect(text('storedTransactions-output')).not.toBe('');

  nativeModule.walletTxos.mockResolvedValueOnce([
    { txid: 't1', spendingTxid: null },
  ]);
  await press('walletTransactions-load-button');
  expect(text('walletTransactions-load-status')).toBe('ok');
  expect(allByTestId('walletTransactions-load-output')).not.toHaveLength(0);

  await type('walletTransactions-walletId-input', ORPHAN);
  expect(allByTestId('walletTransactions-row-0')).toHaveLength(0);
  expect(text('storedTransactions-output')).toBe('');
  expect(text('storedTransactions-status')).toBe('idle');
  expect(inputValue('storedTransactions-txids-input')).toBe('');
  expect(text('walletTransactions-load-status')).toBe('idle');
  expect(allByTestId('walletTransactions-load-output')).toHaveLength(0);

  let settleOld: (rows: unknown[]) => void = () => {};
  nativeModule.storedTransactions.mockReturnValueOnce(
    new Promise(resolve => {
      settleOld = resolve;
    }),
  );
  await type('storedTransactions-txids-input', 't1');
  await press('storedTransactions-button');
  await type('walletTransactions-walletId-input', WALLET);
  await settle(() => settleOld([row]));

  expect(nativeCalls().storedTransactions).toStrictEqual([
    ['m', WALLET, ['t1']],
    ['m', ORPHAN, ['t1']],
  ]);
  expect(allByTestId('walletTransactions-row-0')).toHaveLength(0);
  expect(text('storedTransactions-output')).toBe('');

  let settleOutputs: (txos: unknown[]) => void = () => {};
  nativeModule.walletTxos.mockReturnValueOnce(
    new Promise(resolve => {
      settleOutputs = resolve;
    }),
  );
  await press('walletTransactions-load-button');
  await type('walletTransactions-walletId-input', ORPHAN);
  await settle(() => settleOutputs([{ txid: 't9', spendingTxid: null }]));

  expect(nativeCalls().walletTxos).toStrictEqual([
    ['m', WALLET],
    ['m', WALLET],
  ]);
  expect(inputValue('storedTransactions-txids-input')).toBe('');
  expect(text('walletTransactions-load-status')).toBe('error');
});

test("should say on Android, in the list and the detail, that a transaction's direction, amount and fee are the last storing wallet's", async () => {
  const os = jest.replaceProperty(Platform, 'OS', 'android');
  try {
    nativeModule.storedTransactions.mockResolvedValue([
      {
        txid: 't1',
        transactionData: '03',
        context: 2,
        blockHeight: 1,
        blockHash: null,
        blockTimestamp: 0,
        blockPosition: null,
        direction: 0,
        transactionType: 'Standard',
        transactionTypeKind: 0,
        netAmount: '1000000',
        fee: null,
        label: '',
        firstSeen: '1',
        createdAtMs: '0',
        lastUpdatedMs: '0',
      },
    ]);
    await open('walletTransactions');
    expect(renderedStrings('walletTransactions')).toContain(
      'those of the wallet that stored the row last',
    );
    expect(renderedStrings('walletTransactions')).not.toContain(
      'as the wallet above sees them',
    );

    await type('storedTransactions-txids-input', 't1');
    await press('storedTransactions-button');
    await press('walletTransactions-row-0');
    expect(renderedStrings('walletTransactionDetail')).toContain(
      'those of the wallet that stored this transaction last',
    );
  } finally {
    os.restore();
  }
});

test('should check each key with the SDK probe, and repair one that is not usable', async () => {
  const key = (keyId: number) => ({
    identityId: 'bb'.repeat(32),
    identityIndex: 2,
    keyId,
    purpose: '0',
    securityLevel: '2',
    keyType: '0',
    publicKeyData: `0${keyId}`,
    readOnly: false,
    disabledAt: null,
    hasPrivateKeyIdentifier: true,
  });
  nativeModule.walletIdentityKeys.mockResolvedValue([key(1), key(2)]);
  nativeModule.probeIdentityKeyRecoverability
    .mockResolvedValueOnce(true)
    .mockResolvedValueOnce(false);
  nativeModule.repairIdentityKey.mockResolvedValue('identity_privkey.x');
  await open('walletKeyHealth');

  await press('walletIdentityKeys-button');
  await press('walletKeyHealth-check-button');

  const name = 'bb'.repeat(32);
  expect(nativeCalls().probeIdentityKeyRecoverability).toStrictEqual([
    ['m', '01', 0],
    ['m', '02', 0],
  ]);
  expect(output('walletKeyHealth-check')).toStrictEqual({
    call: 1,
    ok: true,
    value: {
      [`${name}-1`]: 'healthy',
      [`${name}-2`]: 'unrecoverable',
    },
  });
  expect(allByTestId(`walletKeyHealth-repair-${name}-1-button`)).toHaveLength(0);

  await press(`walletKeyHealth-repair-${name}-2-button`);
  expect(nativeCalls().repairIdentityKey).toStrictEqual([['m', WALLET, name, 2]]);
});
