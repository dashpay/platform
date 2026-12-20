/**
 * Every call of `@dashevo/react-native-sdk` is wired: each exported call has
 * a button on exactly one tab (and `addListener` the event log's subscribe
 * button), one press makes exactly one native call of the same name, and
 * whatever it resolves or rejects with is shown unchanged.
 *
 * The list of calls is read from the package itself, so a call added to the
 * package without a button here fails this file.
 *
 * @format
 */

import * as sdk from '@dashevo/react-native-sdk';
import { NATIVE_ERROR_CODE } from '@dashevo/react-native-sdk';
import { SCREENS } from '../src/screens';
import {
  allByTestId,
  output,
  press,
  pressable,
  renderApp,
  screen,
  settle,
  text,
  unmountApp,
} from '../jest/harness';
import {
  nativeCalls,
  nativeModule,
  resetNativeModule,
} from '../jest/nativeDashSdkMock';

jest.mock('../../src/NativeDashSdk', () => ({
  __esModule: true,
  default: require('../jest/nativeDashSdkMock').nativeModule,
}));

/** Which tab holds the button of each call, in display order. */
const WIRING: Record<string, readonly string[]> = {
  wallet: [
    'openManager',
    'closeManager',
    'configureShielded',
    'loadWallets',
    'createWallet',
    'deleteWallet',
    'unlockWallet',
    'lockWallet',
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
  shielded: [
    'bindShielded',
    'startShieldedSync',
    'stopShieldedSync',
    'setShieldedSyncInterval',
    'syncShieldedNow',
    'shieldedBalance',
    'shieldedActivity',
    'shieldedDefaultAddress',
    'prepareShieldedIdentityAddress',
    'shieldedIdentityBalance',
    'parseShieldedTipAmount',
    'reviewShieldedTip',
    'sendShieldedTip',
    'shieldedTransfer',
    'shieldFromPlatformAddress',
    'shieldFromIdentity',
  ],
  contacts: [
    'sendContactRequest',
    'sendPrivateContactRequest',
    'syncContactRequests',
    'syncPrivateContactRequests',
    'contactLists',
    'acceptContactRequest',
    'privateContact',
    'reserveContactPaymentAddress',
  ],
};

const WIRED = Object.values(WIRING).flat();

/** The package's exported functions that are not calls: its error helpers. */
const NOT_CALLS = ['DashSdkError', 'isDashSdkError'];

/** Every function the package exports as a call, `addListener` included. */
const SDK_CALLS = Object.entries(sdk)
  .filter(
    ([name, value]) => typeof value === 'function' && !NOT_CALLS.includes(name),
  )
  .map(([name]) => name)
  .sort();

/**
 * What the native mock resolves with, per call: the shape each call's own
 * fill-in reads (a list, a review). Every other call resolves `null`.
 */
const RESULTS: Record<string, unknown> = {
  openManager: 'manager-1',
  loadWallets: [],
  createWallet: 'ab'.repeat(32),
  walletIdentityIds: [],
  discoverIdentities: [],
  parseShieldedTipAmount: '50000000000',
  reviewShieldedTip: {
    recipient: { identityId: 'cd'.repeat(32), address: 'ef'.repeat(43) },
    change: { kind: 'new' },
    unresolved: false,
  },
};

beforeEach(async () => {
  resetNativeModule();
  await renderApp();
});

afterEach(unmountApp);

test('the package exports 44 calls besides addListener', () => {
  expect(SDK_CALLS).toContain('addListener');
  expect(SDK_CALLS.filter(name => name !== 'addListener')).toHaveLength(44);
});

test('every call of the package has a button, on exactly one tab, and addListener the event log', () => {
  expect(SCREENS.map(({ key }) => key)).toStrictEqual(Object.keys(WIRING));
  expect(new Set(WIRED).size).toBe(WIRED.length);
  expect([...WIRED, 'addListener'].sort()).toStrictEqual(SDK_CALLS);

  for (const [key, calls] of Object.entries(WIRING)) {
    for (const call of calls) {
      pressable(`${call}-button`, screen(key));
      for (const other of SCREENS.filter(entry => entry.key !== key)) {
        expect(allByTestId(`${call}-button`, screen(other.key))).toHaveLength(
          0,
        );
      }
      expect(text(`${call}-status`)).toBe('idle');
      expect(text(`${call}-output`)).toBe('');
    }
  }
  pressable('events-subscribe-button', screen('wallet'));
  expect(nativeCalls()).toStrictEqual({});
});

test.each(WIRED)(
  '%s: one press is one native call of the same name, its result shown as it came',
  async call => {
    const result = call in RESULTS ? RESULTS[call] : null;
    nativeModule[call].mockResolvedValue(result);

    await press(`${call}-button`);

    const calls = nativeCalls();
    expect(Object.keys(calls)).toStrictEqual([call]);
    expect(calls[call]).toHaveLength(1);
    expect(text(`${call}-status`)).toBe('ok');
    expect(output(call)).toStrictEqual({ call: 1, ok: true, value: result });
  },
);

test.each(WIRED)(
  '%s: a DashSdkError rejection shows every field as native sent it',
  async call => {
    const userInfo = {
      domain: 'wallet',
      code: 85,
      consensusCode: 40722,
      consensusKind: 'state',
      delivery: 'maybeSent',
      retryable: true,
      message: `${call} refused`,
    };
    nativeModule[call].mockRejectedValue(
      Object.assign(new Error(`${call} refused`), {
        code: NATIVE_ERROR_CODE,
        userInfo,
      }),
    );

    await press(`${call}-button`);

    expect(text(`${call}-status`)).toBe('error');
    expect(output(call)).toStrictEqual({
      call: 1,
      ok: false,
      error: { kind: 'DashSdkError', ...userInfo },
    });
  },
);

test('the bar lists every call still running, by press, until it settles', async () => {
  const pending: Record<string, (value: unknown) => void> = {};
  for (const call of ['syncShieldedNow', 'sendShieldedTip']) {
    nativeModule[call].mockImplementation(
      () =>
        new Promise(resolve => {
          pending[call] = resolve;
        }),
    );
  }
  expect(text('inflight-status')).toBe('in flight: 0');
  expect(text('inflight-output')).toBe('');

  await press('syncShieldedNow-button');
  await press('sendShieldedTip-button');

  expect(text('inflight-status')).toBe('in flight: 2');
  expect(JSON.parse(text('inflight-output'))).toStrictEqual([
    'syncShieldedNow #1',
    'sendShieldedTip #1',
  ]);
  expect(text('syncShieldedNow-status')).toBe('running');

  await settle(() => pending.syncShieldedNow(undefined));

  expect(text('inflight-status')).toBe('in flight: 1');
  expect(JSON.parse(text('inflight-output'))).toStrictEqual([
    'sendShieldedTip #1',
  ]);
  expect(text('syncShieldedNow-status')).toBe('ok');

  await settle(() => pending.sendShieldedTip(undefined));

  expect(text('inflight-status')).toBe('in flight: 0');
  expect(text('inflight-output')).toBe('');
});

test('a running call that rejects leaves the list too, by its own press', async () => {
  const rejects: ((error: unknown) => void)[] = [];
  nativeModule.sendShieldedTip.mockImplementation(
    () =>
      new Promise((_resolve, reject) => {
        rejects.push(reject);
      }),
  );

  await press('sendShieldedTip-button');
  await press('sendShieldedTip-button');

  expect(text('inflight-status')).toBe('in flight: 2');
  expect(JSON.parse(text('inflight-output'))).toStrictEqual([
    'sendShieldedTip #1',
    'sendShieldedTip #2',
  ]);

  await settle(() =>
    rejects[0](
      Object.assign(new Error('tip pending'), {
        code: NATIVE_ERROR_CODE,
        userInfo: {
          domain: 'wallet',
          code: 85,
          consensusCode: null,
          consensusKind: null,
          delivery: 'notSent',
          retryable: false,
          message: 'tip pending',
        },
      }),
    ),
  );

  expect(text('inflight-status')).toBe('in flight: 1');
  expect(JSON.parse(text('inflight-output'))).toStrictEqual([
    'sendShieldedTip #2',
  ]);
  expect(text('sendShieldedTip-status')).toBe('running');
  expect(output('sendShieldedTip')).toMatchObject({
    call: 1,
    ok: false,
    error: { kind: 'DashSdkError', code: 85, delivery: 'notSent' },
  });

  await settle(() => rejects[1](new TypeError('not an object')));

  expect(text('inflight-status')).toBe('in flight: 0');
  expect(text('inflight-output')).toBe('');
  expect(text('sendShieldedTip-status')).toBe('error');
  expect(output('sendShieldedTip')).toMatchObject({
    call: 2,
    ok: false,
    error: { kind: 'other', name: 'TypeError', message: 'not an object' },
  });
});
