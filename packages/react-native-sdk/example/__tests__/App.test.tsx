/**
 * Smoke tests of the app against a mocked native module: every screen
 * renders with its testIDs, a press makes exactly one native call with the
 * form's raw values, and what native returns or rejects with is shown as it
 * came.
 *
 * @format
 */

import { Platform } from 'react-native';
import ReactTestRenderer from 'react-test-renderer';
import { NATIVE_ERROR_CODE } from '@dashevo/react-native-sdk';
import { maskedText } from '../src/masking';
import { TABS } from '../src/navigation/tabs';
import {
  allByTestId,
  edit,
  FILES,
  input,
  inputValue,
  open,
  output,
  press,
  pressable,
  renderApp,
  settle,
  shownTestIds,
  text,
  type,
  unmountApp,
} from '../jest/harness';
import {
  emitNativeEvent,
  nativeCalls,
  nativeModule,
  resetNativeModule,
  subscriptionCount,
} from '../jest/nativeDashSdkMock';

const WALLET_ID = 'ab'.repeat(32);
const IDENTITY_ID = 'cd'.repeat(32);

beforeEach(async () => {
  resetNativeModule();
  await renderApp();
});

afterEach(unmountApp);

/** Whether the field is a password field of the platform (`secureTextEntry`). */
function secureEntry(testID: string): boolean {
  return input(testID).props.secureTextEntry === true;
}

test('every tab renders, the Sync home shows the event log, and each screen its calls', async () => {
  for (const { key } of TABS) {
    expect(allByTestId(`tab-${key}`).length).toBeGreaterThan(0);
    expect(allByTestId(`home-${key}`).length).toBeGreaterThan(0);
  }
  expect(shownTestIds().has('home-sync')).toBe(true);
  for (const id of [
    'session-managerId-input',
    'session-walletId-input',
    'session-identityId-input',
    'dev-reload-button',
    'events-subscribe-button',
    'events-unsubscribe-button',
    'events-clear-button',
    'events-status',
    'events-count',
    'events-types',
    'events-output',
  ]) {
    expect(shownTestIds().has(id)).toBe(true);
  }
  const screens: Record<string, string[]> = {
    wallet: [
      'openManager',
      'closeManager',
      'configureShielded',
      'loadWallets',
      'generateMnemonic',
      'validateMnemonic',
      'createWallet',
      'deleteWallet',
      'walletIdentityIds',
      'discoverIdentities',
    ],
    names: ['resolveName', 'searchNames'],
    profiles: [
      'getOwnProfile',
      'getContactProfile',
      'fetchProfile',
      'paymentAddressString',
      'startDashPaySync',
      'stopDashPaySync',
      'setDashPaySyncInterval',
      'dashPaySyncNow',
    ],
  };
  for (const [key, calls] of Object.entries(screens)) {
    await open(key);
    for (const call of calls) {
      pressable(`${call}-button`);
      expect(text(`${call}-status`)).toBe('idle');
      expect(text(`${call}-output`)).toBe('');
    }
  }
  expect(nativeCalls()).toStrictEqual({});
});

test('a screen keeps its fields while another tab is shown, and loses them once popped', async () => {
  await open('names');
  await type('resolveName-name-input', 'alice');
  await press('tab-wallets');
  await press('open-wallet');
  await press('tab-identities');
  expect(inputValue('resolveName-name-input')).toBe('alice');

  await press('back-button');
  expect(shownTestIds().has('home-identities')).toBe(true);
  await press('open-names');
  expect(inputValue('resolveName-name-input')).toBe('');
});

test('openManager leaves out what the form leaves out, shows the result and fills managerId', async () => {
  nativeModule.openManager.mockResolvedValue('manager-1');
  await open('wallet');

  await press('openManager-button');

  expect(nativeCalls()).toStrictEqual({
    openManager: [[{ network: 'testnet' }]],
  });
  expect(output('openManager')).toEqual({
    call: 1,
    ok: true,
    value: 'manager-1',
  });
  expect(text('openManager-status')).toBe('ok');
  expect(inputValue('session-managerId-input')).toBe('manager-1');
});

test('openManager passes every chosen option unchanged', async () => {
  nativeModule.openManager.mockResolvedValue('manager-2');
  await open('wallet');

  await press('openManager-network-mainnet');
  await press('openManager-androidKeySecurityPolicy-deviceBound');
  await press('openManager-contextProvider-trusted');
  await type('openManager-iosStorePath-input', '/tmp/store');
  await press('openManager-storesPostQuantumAddresses-true');
  await press('openManager-button');

  expect(nativeCalls()).toStrictEqual({
    openManager: [
      [
        {
          network: 'mainnet',
          androidKeySecurityPolicy: 'deviceBound',
          contextProvider: 'trusted',
          iosStorePath: '/tmp/store',
          storesPostQuantumAddresses: true,
        },
      ],
    ],
  });
});

test('openManager opens a devnet by its name, with a quorum URL only when one is typed', async () => {
  nativeModule.openManager.mockResolvedValue('manager-4');
  await open('wallet');
  expect(shownTestIds().has('openManager-devnetName-input')).toBe(false);

  await press('openManager-network-devnet');
  await press('openManager-button');
  await type('openManager-devnetName-input', 'mezcal');
  await press('openManager-button');
  await type(
    'openManager-devnetQuorumUrl-input',
    'https://quorums.example.org',
  );
  await press('openManager-button');
  // What was typed for the devnet is not sent for another network.
  await press('openManager-network-testnet');
  await press('openManager-button');

  expect(nativeCalls()).toStrictEqual({
    openManager: [
      [{ network: 'devnet', devnet: { name: '' } }],
      [{ network: 'devnet', devnet: { name: 'mezcal' } }],
      [
        {
          network: 'devnet',
          devnet: { name: 'mezcal', quorumUrl: 'https://quorums.example.org' },
        },
      ],
      [{ network: 'testnet' }],
    ],
  });
});

test('the files suggested for a devnet carry its name', async () => {
  nativeModule.openManager.mockResolvedValue('manager-5');
  await open('wallet');
  await press('openManager-network-devnet');
  await type('openManager-devnetName-input', 'mezcal');
  await press('openManager-button');
  // The open manager's devnet counts, not what the form holds next.
  await type('openManager-devnetName-input', 'other');

  expect(inputValue('configureShielded-dbPath-input')).toBe(
    `${FILES}/shielded-devnet-mezcal.db`,
  );
  await open('syncCore');
  expect(inputValue('startSpv-dataDir-input')).toBe(
    `${FILES}/SPV/devnet-mezcal`,
  );
});

test('openManager passes storesPostQuantumAddresses false, and leaves it out when omitted', async () => {
  nativeModule.openManager.mockResolvedValue('manager-3');
  await open('wallet');

  await press('openManager-storesPostQuantumAddresses-false');
  await press('openManager-button');
  await press('openManager-storesPostQuantumAddresses-omitted');
  await press('openManager-button');

  expect(nativeCalls()).toStrictEqual({
    openManager: [
      [{ network: 'testnet', storesPostQuantumAddresses: false }],
      [{ network: 'testnet' }],
    ],
  });
});

test('configureShielded suggests a path in the files folder that follows the network until edited', async () => {
  await open('wallet');
  expect(inputValue('configureShielded-dbPath-input')).toBe(
    `${FILES}/shielded-testnet.db`,
  );
  await press('openManager-network-mainnet');
  expect(inputValue('configureShielded-dbPath-input')).toBe(
    `${FILES}/shielded-mainnet.db`,
  );
  await type('configureShielded-dbPath-input', '');
  await press('openManager-network-testnet');
  expect(inputValue('configureShielded-dbPath-input')).toBe('');

  nativeModule.configureShielded.mockResolvedValue(null);
  await type('session-managerId-input', 'm');
  await press('configureShielded-button');
  expect(nativeCalls()).toStrictEqual({ configureShielded: [['m', '']] });
});

test('a DashSdkError rejection shows every field the package set', async () => {
  nativeModule.closeManager.mockRejectedValue(
    Object.assign(new Error('unknown manager id'), {
      code: NATIVE_ERROR_CODE,
      userInfo: {
        domain: 'bridge',
        code: null,
        consensusCode: null,
        consensusKind: null,
        delivery: null,
        heldAssetLock: null,
        retryable: false,
        message: 'unknown manager id',
      },
    }),
  );

  await open('wallet');
  await type('session-managerId-input', 'not-a-manager');
  await press('closeManager-button');

  expect(nativeCalls()).toStrictEqual({ closeManager: [['not-a-manager']] });
  expect(text('closeManager-status')).toBe('error');
  expect(output('closeManager')).toEqual({
    call: 1,
    ok: false,
    error: {
      kind: 'DashSdkError',
      domain: 'bridge',
      code: null,
      consensusCode: null,
      consensusKind: null,
      delivery: null,
      retryable: false,
      platformRefusal: false,
      message: 'unknown manager id',
    },
  });
});

test('a rejection that names a held asset lock shows it, and one that names none leaves it out', async () => {
  const heldAssetLock = {
    txid: 'ab'.repeat(32),
    vout: 1,
    outPointHex: `${'ab'.repeat(32)}:1`,
  };
  nativeModule.closeManager.mockRejectedValue(
    Object.assign(new Error('lock held'), {
      code: NATIVE_ERROR_CODE,
      userInfo: {
        domain: 'wallet',
        code: 7,
        consensusCode: null,
        consensusKind: null,
        delivery: 'lockHeld',
        heldAssetLock,
        retryable: false,
        message: 'lock held',
      },
    }),
  );

  await open('wallet');
  await press('closeManager-button');

  expect(output('closeManager')).toMatchObject({
    ok: false,
    error: { delivery: 'lockHeld', heldAssetLock },
  });
});

test('any other rejection is shown with its own fields', async () => {
  nativeModule.loadWallets.mockRejectedValue(new TypeError('not a string'));
  await open('wallet');

  await press('loadWallets-button');

  expect(nativeCalls()).toStrictEqual({ loadWallets: [['']] });
  expect(output('loadWallets')).toEqual({
    call: 1,
    ok: false,
    error: {
      kind: 'other',
      name: 'TypeError',
      message: 'not a string',
      code: null,
      userInfo: null,
      text: 'TypeError: not a string',
    },
  });
});

test('createWallet passes the mnemonic as typed, leaves out empty fields, and fills walletId', async () => {
  nativeModule.createWallet.mockResolvedValue(WALLET_ID);
  await open('wallet');

  await type('session-managerId-input', 'm');
  await type('createWallet-mnemonic-input', ' some words ');
  await type('createWallet-birthHeight-input', '0');
  await press('createWallet-button');

  expect(nativeCalls()).toStrictEqual({
    createWallet: [['m', { mnemonic: ' some words ', birthHeight: 0 }]],
    // The screen's own read of what holds the wallet: for the new id, and once it is added
    shieldedTransferHold: [
      ['m', WALLET_ID],
      ['m', WALLET_ID],
    ],
  });
  expect(inputValue('session-walletId-input')).toBe(WALLET_ID);
  // The phrase is cleared once the wallet exists.
  expect(inputValue('createWallet-mnemonic-input')).toBe('');
});

test('createWallet passes mnemonicStorage only when one is chosen', async () => {
  nativeModule.createWallet.mockResolvedValue(WALLET_ID);
  await open('wallet');

  await type('session-managerId-input', 'm');
  await type('createWallet-mnemonic-input', 'some words');
  await press('createWallet-mnemonicStorage-hostHeld');
  await press('createWallet-button');

  expect(nativeCalls()).toStrictEqual({
    createWallet: [
      ['m', { mnemonic: 'some words', mnemonicStorage: 'hostHeld' }],
    ],
    // The screen's own read of what holds the wallet: for the new id, and once it is added
    shieldedTransferHold: [
      ['m', WALLET_ID],
      ['m', WALLET_ID],
    ],
  });
});

test('unlockWalletWithMnemonic passes the mnemonic as typed, masks it, and clears it once it succeeds', async () => {
  await open('wallet');
  expect(secureEntry('unlockWalletWithMnemonic-mnemonic-input')).toBe(false);

  await type('session-managerId-input', 'm');
  await type('session-walletId-input', WALLET_ID);
  nativeModule.unlockWalletWithMnemonic.mockRejectedValueOnce(
    new Error('refused'),
  );
  await type('unlockWalletWithMnemonic-mnemonic-input', ' some words ');
  await press('unlockWalletWithMnemonic-button');

  expect(text('unlockWalletWithMnemonic-status')).toBe('error');
  expect(inputValue('unlockWalletWithMnemonic-mnemonic-input')).toBe(
    maskedText(' some words '),
  );

  await press('unlockWalletWithMnemonic-button');
  await press('lockWallet-button');

  expect(nativeCalls()).toStrictEqual({
    unlockWalletWithMnemonic: [
      ['m', WALLET_ID, ' some words '],
      ['m', WALLET_ID, ' some words '],
    ],
    lockWallet: [['m', WALLET_ID]],
    // The screen's own read of what holds the wallet
    shieldedTransferHold: [['m', WALLET_ID]],
  });
  expect(inputValue('unlockWalletWithMnemonic-mnemonic-input')).toBe('');
});

test('generateMnemonic passes the word count, masks the phrase until revealed, and fills createWallet', async () => {
  const phrase = 'abandon '.repeat(11).concat('about');
  nativeModule.generateMnemonic.mockResolvedValue(phrase);
  await open('wallet');

  await type('generateMnemonic-wordCount-input', '12');
  await press('generateMnemonic-button');

  expect(nativeCalls()).toStrictEqual({ generateMnemonic: [[12]] });
  expect(text('generateMnemonic-status')).toBe('ok');
  expect(text('generateMnemonic-output')).not.toContain('abandon');
  await press('generateMnemonic-reveal-button');
  expect(output('generateMnemonic')).toStrictEqual({
    call: 1,
    ok: true,
    value: phrase,
  });
  await press('generateMnemonic-reveal-button');
  expect(text('generateMnemonic-output')).not.toContain('abandon');
  // The phrase reaches the native field only as bullets, and createWallet
  // gets it whole.
  expect(inputValue('createWallet-mnemonic-input')).toBe(maskedText(phrase));
  nativeModule.createWallet.mockResolvedValue(WALLET_ID);
  await type('session-managerId-input', 'm');
  await press('createWallet-button');
  expect(nativeCalls().createWallet).toStrictEqual([
    ['m', { mnemonic: phrase }],
  ]);
});

test('a generated phrase edited in the masked field reaches createWallet with the edit', async () => {
  const phrase = 'abandon '.repeat(11).concat('about');
  nativeModule.generateMnemonic.mockResolvedValue(phrase);
  nativeModule.createWallet.mockResolvedValue(WALLET_ID);
  await open('wallet');
  await type('session-managerId-input', 'm');
  await type('generateMnemonic-wordCount-input', '12');
  await press('generateMnemonic-button');

  // Backspace over the last word's final letter, then type a word at the
  // start: iOS reports each edit's text with the caret after it.
  const shown = maskedText(phrase);
  await edit(
    'createWallet-mnemonic-input',
    shown.slice(0, -1),
    shown.length - 1,
  );
  await edit(
    'createWallet-mnemonic-input',
    `zoo ${shown.slice(0, -1)}`,
    'zoo '.length,
  );
  expect(inputValue('createWallet-mnemonic-input')).toBe(
    maskedText(`zoo ${phrase.slice(0, -1)}`),
  );

  await press('createWallet-button');
  expect(nativeCalls().createWallet).toStrictEqual([
    ['m', { mnemonic: `zoo ${phrase.slice(0, -1)}` }],
  ]);
});

test('two edits of a masked field reported before it renders again both count', async () => {
  nativeModule.validateMnemonic.mockResolvedValue(false);
  await open('wallet');
  const field = input('validateMnemonic-phrase-input');

  await ReactTestRenderer.act(async () => {
    field.props.onChangeText('a');
    field.props.onChangeText(`${maskedText('a')}b`);
  });
  await press('validateMnemonic-button');

  expect(nativeCalls()).toStrictEqual({ validateMnemonic: [['ab']] });
});

test('on Android a secret field is a password field that holds the text', async () => {
  const os = jest.replaceProperty(Platform, 'OS', 'android');
  try {
    nativeModule.validateMnemonic.mockResolvedValue(true);
    await open('wallet');
    expect(secureEntry('validateMnemonic-phrase-input')).toBe(true);

    await type('validateMnemonic-phrase-input', ' some words ');
    expect(inputValue('validateMnemonic-phrase-input')).toBe(' some words ');
    await press('validateMnemonic-button');

    expect(nativeCalls()).toStrictEqual({
      validateMnemonic: [[' some words ']],
    });
  } finally {
    os.restore();
  }
});

test('a generated phrase is dropped from generateMnemonic once createWallet succeeds, and kept when it fails', async () => {
  const phrase = 'abandon '.repeat(11).concat('about');
  nativeModule.generateMnemonic.mockResolvedValue(phrase);
  nativeModule.createWallet.mockRejectedValueOnce(new Error('store failed'));
  nativeModule.createWallet.mockResolvedValueOnce(WALLET_ID);
  await open('wallet');
  await type('session-managerId-input', 'm');

  await press('generateMnemonic-button');
  await press('createWallet-button');
  expect(text('createWallet-status')).toBe('error');
  expect(text('generateMnemonic-status')).toBe('ok');
  expect(allByTestId('generateMnemonic-reveal-button').length).toBeGreaterThan(
    0,
  );

  await press('createWallet-button');
  expect(text('createWallet-status')).toBe('ok');
  expect(text('generateMnemonic-status')).toBe('idle');
  expect(text('generateMnemonic-output')).toBe('');
  expect(allByTestId('generateMnemonic-reveal-button')).toHaveLength(0);
});

test("configureShielded suggests the open manager's network after the screen is left and opened again", async () => {
  nativeModule.openManager.mockResolvedValue('manager-main');
  await open('wallet');
  await press('openManager-network-mainnet');
  await press('openManager-button');

  await press('back-button');
  await press('open-wallet');

  expect(inputValue('session-managerId-input')).toBe('manager-main');
  expect(inputValue('configureShielded-dbPath-input')).toBe(
    `${FILES}/shielded-mainnet.db`,
  );

  nativeModule.closeManager.mockResolvedValue(null);
  await press('closeManager-button');
  expect(inputValue('configureShielded-dbPath-input')).toBe(
    `${FILES}/shielded-testnet.db`,
  );
});

test("overlapping openManager and closeManager calls keep each manager's own network", async () => {
  let resolveMain: (id: string) => void = () => undefined;
  let resolveTest: (id: string) => void = () => undefined;
  nativeModule.openManager
    .mockReturnValueOnce(
      new Promise<string>(resolve => {
        resolveMain = resolve;
      }),
    )
    .mockReturnValueOnce(
      new Promise<string>(resolve => {
        resolveTest = resolve;
      }),
    );
  await open('wallet');
  await press('openManager-network-mainnet');
  await press('openManager-button');
  await press('openManager-network-testnet');
  await press('openManager-button');

  // The mainnet open ends last: its id fills the session, with its network.
  await settle(() => resolveTest('manager-test'));
  await settle(() => resolveMain('manager-main'));
  expect(inputValue('session-managerId-input')).toBe('manager-main');
  expect(inputValue('configureShielded-dbPath-input')).toBe(
    `${FILES}/shielded-mainnet.db`,
  );

  // Closing the other manager leaves this one's network recorded.
  nativeModule.closeManager.mockResolvedValue(null);
  await type('session-managerId-input', 'manager-test');
  await press('closeManager-button');
  await type('session-managerId-input', 'manager-main');
  expect(inputValue('configureShielded-dbPath-input')).toBe(
    `${FILES}/shielded-mainnet.db`,
  );
});

test('a generateMnemonic still running when createWallet succeeds is dropped when it ends', async () => {
  const phrase = 'abandon '.repeat(11).concat('about');
  let resolvePhrase: (value: string) => void = () => undefined;
  nativeModule.generateMnemonic.mockReturnValueOnce(
    new Promise<string>(resolve => {
      resolvePhrase = resolve;
    }),
  );
  nativeModule.createWallet.mockResolvedValue(WALLET_ID);
  await open('wallet');
  await type('session-managerId-input', 'm');

  await press('generateMnemonic-button');
  await type('createWallet-mnemonic-input', 'typed words');
  await press('createWallet-button');
  await settle(() => resolvePhrase(phrase));

  expect(text('generateMnemonic-status')).toBe('idle');
  expect(text('generateMnemonic-output')).toBe('');
  expect(inputValue('createWallet-mnemonic-input')).toBe('');
});

test('validateMnemonic passes the phrase as typed, from a masked field', async () => {
  nativeModule.validateMnemonic.mockResolvedValue(false);
  await open('wallet');
  expect(secureEntry('validateMnemonic-phrase-input')).toBe(false);

  await type('validateMnemonic-phrase-input', ' some words ');
  await press('validateMnemonic-button');

  expect(nativeCalls()).toStrictEqual({
    validateMnemonic: [[' some words ']],
  });
  expect(output('validateMnemonic')).toStrictEqual({
    call: 1,
    ok: true,
    value: false,
  });
});

test('the mnemonic field is masked, single line, and kept after a failed call', async () => {
  await open('wallet');
  expect(secureEntry('createWallet-mnemonic-input')).toBe(false);
  expect(input('createWallet-mnemonic-input').props.multiline).toBeFalsy();

  nativeModule.createWallet.mockRejectedValue(new Error('refused'));
  await type('createWallet-mnemonic-input', 'some words');
  await press('createWallet-button');

  expect(text('createWallet-status')).toBe('error');
  expect(inputValue('createWallet-mnemonic-input')).toBe(
    maskedText('some words'),
  );
  expect(inputValue('session-walletId-input')).toBe('');
  await press('createWallet-button');
  expect(nativeCalls().createWallet).toStrictEqual([
    ['', { mnemonic: 'some words' }],
    ['', { mnemonic: 'some words' }],
  ]);
});

test('every secret field is masked by the app on iOS, so iOS treats none as a password field', async () => {
  for (const [screenKey, testIDs] of [
    [
      'wallet',
      [
        'validateMnemonic-phrase-input',
        'createWallet-mnemonic-input',
        'unlockWalletWithMnemonic-mnemonic-input',
      ],
    ],
    [
      'masternodeLoad',
      [
        'masternodeLoad-votingKey-input',
        'masternodeLoad-ownerKey-input',
        'masternodeLoad-payoutKey-input',
      ],
    ],
  ] as const) {
    await open(screenKey);
    for (const testID of testIDs) {
      expect(secureEntry(testID)).toBe(false);
      await type(testID, 'secret text');
      expect(inputValue(testID)).toBe(maskedText('secret text'));
    }
  }
});

test('number fields reach native unchanged, invalid and missing ones included', async () => {
  nativeModule.discoverIdentities.mockResolvedValue([IDENTITY_ID]);
  nativeModule.searchNames.mockResolvedValue([]);

  await type('session-managerId-input', 'm');
  await type('session-walletId-input', 'w');
  await open('wallet');
  await type('discoverIdentities-startIndex-input', '-1.5');
  await type('discoverIdentities-gapLimit-input', 'abc');
  await press('discoverIdentities-button');
  await open('names');
  await press('searchNames-button');

  const calls = nativeCalls();
  expect(calls.discoverIdentities).toStrictEqual([
    ['m', 'w', { startIndex: -1.5, gapLimit: NaN }],
  ]);
  expect(calls.searchNames).toStrictEqual([['m', 'w', '', undefined]]);
  expect(inputValue('session-identityId-input')).toBe(IDENTITY_ID);
});

test('results are shown as native resolved them: undefined leaves value out, null shows it', async () => {
  nativeModule.resolveName.mockResolvedValue(null);
  // A call that returns nothing: the iOS module resolves `nil`, which
  // reaches JavaScript as undefined; the Android module resolves `null`.
  nativeModule.startDashPaySync.mockResolvedValue(undefined);
  nativeModule.stopDashPaySync.mockResolvedValue(null);

  await open('names');
  await type('resolveName-name-input', 'nobody');
  await press('resolveName-button');
  await open('profiles');
  await press('startDashPaySync-button');
  await press('stopDashPaySync-button');

  expect(output('resolveName')).toStrictEqual({
    call: 1,
    ok: true,
    value: null,
  });
  expect(output('startDashPaySync')).toStrictEqual({ call: 1, ok: true });
  expect(output('stopDashPaySync')).toStrictEqual({
    call: 1,
    ok: true,
    value: null,
  });
});

test('profile calls use the session ids and the screen fields', async () => {
  for (const name of [
    'getOwnProfile',
    'getContactProfile',
    'fetchProfile',
    'paymentAddressString',
    'setDashPaySyncInterval',
    'dashPaySyncNow',
  ]) {
    nativeModule[name].mockResolvedValue(null);
  }

  await type('session-managerId-input', 'm');
  await type('session-walletId-input', 'w');
  await type('session-identityId-input', 'i');
  await open('profiles');
  await type('getContactProfile-contactIdentityId-input', 'c');
  await type('fetchProfile-identityId-input', 'f');
  await press('paymentAddressString-kind-shielded');
  await press('paymentAddressString-network-mainnet');
  await type('paymentAddressString-bytes-input', '00');
  await type('setDashPaySyncInterval-seconds-input', '0');
  for (const name of [
    'getOwnProfile',
    'getContactProfile',
    'fetchProfile',
    'paymentAddressString',
    'setDashPaySyncInterval',
    'dashPaySyncNow',
  ]) {
    await press(`${name}-button`);
  }

  expect(nativeCalls()).toStrictEqual({
    getOwnProfile: [['m', 'w', 'i']],
    getContactProfile: [['m', 'w', 'i', 'c']],
    fetchProfile: [['m', 'f']],
    paymentAddressString: [['shielded', '00', 'mainnet']],
    setDashPaySyncInterval: [['m', '0']],
    dashPaySyncNow: [['m']],
  });
});

test('each press is one call, numbered, also while an earlier one runs', async () => {
  let resolveFirst: (value: unknown) => void = () => {};
  nativeModule.dashPaySyncNow
    .mockImplementationOnce(
      () =>
        new Promise(resolve => {
          resolveFirst = resolve;
        }),
    )
    .mockResolvedValueOnce({ success: 0, errors: 0, syncUnixSeconds: '0' });
  await open('profiles');

  await press('dashPaySyncNow-button');
  expect(text('dashPaySyncNow-status')).toBe('running');
  await press('dashPaySyncNow-button');
  expect(text('dashPaySyncNow-status')).toBe('running');
  expect(output('dashPaySyncNow')).toEqual({
    call: 2,
    ok: true,
    value: { success: 0, errors: 0, syncUnixSeconds: '0' },
  });

  await settle(() =>
    resolveFirst({ success: 1, errors: 0, syncUnixSeconds: '1700000000' }),
  );
  expect(text('dashPaySyncNow-status')).toBe('ok');
  expect(output('dashPaySyncNow')).toMatchObject({ call: 1, ok: true });
  expect(nativeModule.dashPaySyncNow).toHaveBeenCalledTimes(2);
});

test('the event log on the Sync home subscribes, shows events as they came, and unsubscribes', async () => {
  const event = {
    type: 'dashPaySyncing',
    managerId: 'm',
    syncing: true,
  };

  // One addListener subscribes to every module that sends events, and the
  // sync indicator above the tabs holds its own subscription.
  const before = subscriptionCount();
  await press('events-subscribe-button');
  expect(text('events-status')).toBe('subscriptions: 1');
  expect(subscriptionCount()).toBeGreaterThan(before);

  await settle(() => emitNativeEvent(event));
  expect(text('events-count')).toBe('received: 1');
  expect(text('events-types')).toBe('types: dashPaySyncing 1');
  expect(JSON.parse(text('events-output'))).toEqual([
    { received: 1, subscription: 1, event },
  ]);

  await press('events-unsubscribe-button');
  expect(text('events-status')).toBe('subscriptions: 0');
  expect(subscriptionCount()).toBe(before);
  await settle(() => emitNativeEvent(event));
  expect(text('events-count')).toBe('received: 1');

  await press('events-clear-button');
  expect(text('events-count')).toBe('received: 0');
  expect(text('events-types')).toBe('types: ');
  expect(text('events-output')).toBe('');
});
