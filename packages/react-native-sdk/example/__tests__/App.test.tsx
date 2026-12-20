/**
 * Smoke tests of the app against a mocked native module: every screen
 * renders with its testIDs, a press makes exactly one native call with the
 * form's raw values, and what native returns or rejects with is shown as it
 * came.
 *
 * @format
 */

import React from 'react';
import { TextInput } from 'react-native';
import ReactTestRenderer, {
  ReactTestInstance,
  ReactTestRenderer as Renderer,
} from 'react-test-renderer';
import { NATIVE_ERROR_CODE } from '@dashevo/react-native-sdk';
import App from '../src/App';
import { SCREENS } from '../src/screens';
import {
  emitNativeEvent,
  nativeCalls,
  nativeModule,
  resetNativeModule,
  subscriptionCount,
} from '../jest/nativeDashSdkMock';

jest.mock('../../src/NativeDashSdk', () => ({
  __esModule: true,
  default: require('../jest/nativeDashSdkMock').nativeModule,
}));

const FILES = '/data/user/0/org.dashfoundation.dashsdk.example/files';
const WALLET_ID = 'ab'.repeat(32);
const IDENTITY_ID = 'cd'.repeat(32);

let renderer: Renderer;

beforeEach(async () => {
  resetNativeModule();
  await ReactTestRenderer.act(async () => {
    renderer = ReactTestRenderer.create(<App filesDirectory={FILES} />);
  });
});

afterEach(async () => {
  await ReactTestRenderer.act(async () => renderer.unmount());
});

/** Every element carrying `testID`; a composite and its host element both do. */
function allByTestId(testID: string): ReactTestInstance[] {
  return renderer.root.findAll(node => node.props.testID === testID);
}

function pressable(testID: string): ReactTestInstance {
  const node = allByTestId(testID).find(
    candidate => typeof candidate.props.onPress === 'function',
  );
  if (node === undefined) {
    throw new Error(`no pressable ${testID}`);
  }
  return node;
}

async function press(testID: string): Promise<void> {
  await ReactTestRenderer.act(async () => {
    pressable(testID).props.onPress();
  });
}

async function type(testID: string, value: string): Promise<void> {
  const node = allByTestId(testID).find(
    candidate => typeof candidate.props.onChangeText === 'function',
  );
  if (node === undefined) {
    throw new Error(`no input ${testID}`);
  }
  await ReactTestRenderer.act(async () => {
    node.props.onChangeText(value);
  });
}

function inputValue(testID: string): string {
  const node = allByTestId(testID).find(
    candidate => typeof candidate.props.onChangeText === 'function',
  );
  if (node === undefined) {
    throw new Error(`no input ${testID}`);
  }
  return node.props.value;
}

function text(testID: string): string {
  const node = allByTestId(testID).find(
    candidate => typeof candidate.type === 'string',
  );
  if (node === undefined) {
    throw new Error(`no host element ${testID}`);
  }
  const { children } = node.props;
  return Array.isArray(children) ? children.join('') : String(children ?? '');
}

function output(call: string): unknown {
  return JSON.parse(text(`${call}-output`));
}

test('every screen and its tab render with their testIDs', () => {
  for (const { key } of SCREENS) {
    expect(allByTestId(`tab-${key}`).length).toBeGreaterThan(0);
    expect(allByTestId(`screen-${key}`).length).toBeGreaterThan(0);
  }
  const calls = [
    'openManager',
    'closeManager',
    'configureShielded',
    'loadWallets',
    'createWallet',
    'deleteWallet',
    'walletIdentityIds',
    'discoverIdentities',
    'resolveName',
    'searchNames',
    'getOwnProfile',
    'getContactProfile',
    'fetchProfile',
    'paymentAddressString',
    'startDashPaySync',
    'stopDashPaySync',
    'setDashPaySyncInterval',
    'dashPaySyncNow',
  ];
  for (const call of calls) {
    pressable(`${call}-button`);
    expect(text(`${call}-status`)).toBe('idle');
    expect(text(`${call}-output`)).toBe('');
  }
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
    'events-output',
  ]) {
    expect(allByTestId(id).length).toBeGreaterThan(0);
  }
  expect(nativeCalls()).toStrictEqual({});
});

test('openManager leaves out what the form leaves out, shows the result and fills managerId', async () => {
  nativeModule.openManager.mockResolvedValue('manager-1');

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

  await press('openManager-network-mainnet');
  await press('openManager-androidKeySecurityPolicy-deviceBound');
  await press('openManager-contextProvider-trusted');
  await type('openManager-iosStorePath-input', '/tmp/store');
  await press('openManager-button');

  expect(nativeCalls()).toStrictEqual({
    openManager: [
      [
        {
          network: 'mainnet',
          androidKeySecurityPolicy: 'deviceBound',
          contextProvider: 'trusted',
          iosStorePath: '/tmp/store',
        },
      ],
    ],
  });
});

test('configureShielded suggests a path in the files folder that follows the network until edited', async () => {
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
        retryable: false,
        message: 'unknown manager id',
      },
    }),
  );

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
      message: 'unknown manager id',
    },
  });
});

test('any other rejection is shown with its own fields', async () => {
  nativeModule.loadWallets.mockRejectedValue(new TypeError('not a string'));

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

  await type('session-managerId-input', 'm');
  await type('createWallet-mnemonic-input', ' some words ');
  await type('createWallet-birthHeight-input', '0');
  await press('createWallet-button');

  expect(nativeCalls()).toStrictEqual({
    createWallet: [['m', { mnemonic: ' some words ', birthHeight: 0 }]],
  });
  expect(inputValue('session-walletId-input')).toBe(WALLET_ID);
  // The phrase is cleared once the wallet exists.
  expect(inputValue('createWallet-mnemonic-input')).toBe('');
});

test('the mnemonic field is masked, single line, and kept after a failed call', async () => {
  const field = allByTestId('createWallet-mnemonic-input').find(
    candidate => candidate.type === TextInput,
  );
  expect(field?.props.secureTextEntry).toBe(true);
  expect(field?.props.multiline).toBeFalsy();

  nativeModule.createWallet.mockRejectedValue(new Error('refused'));
  await type('createWallet-mnemonic-input', 'some words');
  await press('createWallet-button');

  expect(text('createWallet-status')).toBe('error');
  expect(inputValue('createWallet-mnemonic-input')).toBe('some words');
  expect(inputValue('session-walletId-input')).toBe('');
});

test('number fields reach native unchanged, invalid and missing ones included', async () => {
  nativeModule.discoverIdentities.mockResolvedValue([IDENTITY_ID]);
  nativeModule.searchNames.mockResolvedValue([]);

  await type('session-managerId-input', 'm');
  await type('session-walletId-input', 'w');
  await type('discoverIdentities-startIndex-input', '-1.5');
  await type('discoverIdentities-gapLimit-input', 'abc');
  await press('discoverIdentities-button');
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

  await type('resolveName-name-input', 'nobody');
  await press('resolveName-button');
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

  await press('dashPaySyncNow-button');
  expect(text('dashPaySyncNow-status')).toBe('running');
  await press('dashPaySyncNow-button');
  expect(text('dashPaySyncNow-status')).toBe('running');
  expect(output('dashPaySyncNow')).toEqual({
    call: 2,
    ok: true,
    value: { success: 0, errors: 0, syncUnixSeconds: '0' },
  });

  await ReactTestRenderer.act(async () => {
    resolveFirst({ success: 1, errors: 0, syncUnixSeconds: '1700000000' });
  });
  expect(text('dashPaySyncNow-status')).toBe('ok');
  expect(output('dashPaySyncNow')).toMatchObject({ call: 1, ok: true });
  expect(nativeModule.dashPaySyncNow).toHaveBeenCalledTimes(2);
});

test('the event log subscribes, shows events as they came, and unsubscribes', async () => {
  const event = {
    type: 'dashPaySyncing',
    managerId: 'm',
    syncing: true,
  };

  await press('events-subscribe-button');
  expect(text('events-status')).toBe('subscriptions: 1');
  expect(subscriptionCount()).toBe(1);

  await ReactTestRenderer.act(async () => emitNativeEvent(event));
  expect(text('events-count')).toBe('received: 1');
  expect(JSON.parse(text('events-output'))).toEqual([
    { received: 1, subscription: 1, event },
  ]);

  await press('events-unsubscribe-button');
  expect(text('events-status')).toBe('subscriptions: 0');
  expect(subscriptionCount()).toBe(0);
  await ReactTestRenderer.act(async () => emitNativeEvent(event));
  expect(text('events-count')).toBe('received: 1');

  await press('events-clear-button');
  expect(text('events-count')).toBe('received: 0');
  expect(text('events-output')).toBe('');
});
