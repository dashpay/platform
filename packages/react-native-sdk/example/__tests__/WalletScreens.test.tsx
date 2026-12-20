/**
 * The wallet screens' flows: what each makes of the SDK's results and which
 * calls it chains, with the session's handles. The app logic is what the
 * reference apps do in their own code; each call is still the plain one.
 * The jest preset runs as iOS.
 *
 * @format
 */

import {
  inputValue,
  isShown,
  allByTestId,
  open,
  output,
  press,
  renderApp,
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

test('should show the generated phrase only when revealed, and create the wallet only after the quiz', async () => {
  nativeModule.generateMnemonic.mockResolvedValue(PHRASE);
  nativeModule.createWallet.mockResolvedValue('dd'.repeat(32));
  await open('walletSeedBackup');

  await press('seedBackup-wordCount-12');
  await press('seedBackup-generate-button');
  expect(text('seedBackup-words')).not.toContain('abandon');
  await press('seedBackup-reveal-button');
  expect(text('seedBackup-words')).toContain('1. abandon');

  await press('seedBackup-create-button');
  expect(text('seedBackup-create-status')).toBe('error');

  // "ability" is the second word: tapped first, it starts over.
  await press('seedBackup-chip-1');
  expect(text('seedBackup-progress')).toBe('0 of 12 words');
  expect(isShown(allByTestId('seedBackup-mistake')[0])).toBe(true);
  for (let index = 0; index < 12; index += 1) {
    await press(`seedBackup-chip-${index}`);
  }
  expect(text('seedBackup-progress')).toBe('12 of 12 words');

  await press('seedBackup-create-button');
  expect(nativeCalls()).toStrictEqual({
    generateMnemonic: [[12]],
    createWallet: [['m', { mnemonic: PHRASE }]],
  });
  expect(inputValue('session-walletId-input')).toBe('dd'.repeat(32));
});

test('should recover an orphan mnemonic with its iOS metadata, and drop the old entry under a new id', async () => {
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
  await press(`walletStored-recover-${ORPHAN}-button`);

  expect(text(`walletStored-recover-${ORPHAN}-status`)).toBe('ok');
  expect(nativeCalls()).toStrictEqual({
    storedWallets: [['m']],
    walletIdsWithMnemonic: [['m']],
    walletMnemonic: [['m', ORPHAN]],
    walletKeychainMetadata: [['m', ORPHAN]],
    createWallet: [
      ['m', { mnemonic: PHRASE, name: 'Savings', birthHeight: 900 }],
    ],
    deleteWalletMnemonic: [['m', ORPHAN]],
  });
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

  expect(nativeCalls().storedTransactions).toStrictEqual([['m', ['t1', 't2']]]);
});

test('should check each key on iOS by deriving it at its slot, with no repair', async () => {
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
  nativeModule.deriveIdentityKeyAtSlot
    .mockResolvedValueOnce({})
    .mockRejectedValueOnce(new Error('derived key differs'));
  await open('walletKeyHealth');

  await press('walletIdentityKeys-button');
  await press('walletKeyHealth-check-button');

  const name = 'bb'.repeat(32);
  expect(nativeCalls().deriveIdentityKeyAtSlot).toStrictEqual([
    [
      'm',
      WALLET,
      { identityIndex: 2, keyId: 1, keyType: 0, expectedPublicKeyData: '01' },
    ],
    [
      'm',
      WALLET,
      { identityIndex: 2, keyId: 2, keyType: 0, expectedPublicKeyData: '02' },
    ],
  ]);
  expect(output('walletKeyHealth-check')).toStrictEqual({
    call: 1,
    ok: true,
    value: {
      [`${name}-1`]: 'healthy',
      [`${name}-2`]: 'error: derived key differs',
    },
  });
  expect(allByTestId(`walletKeyHealth-repair-${name}-2-button`)).toHaveLength(
    0,
  );
});
