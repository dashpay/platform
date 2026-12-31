/**
 * Every call of `@dashevo/react-native-sdk` is wired: each exported call has
 * a button on exactly one screen of the registry (and `addListener` the event
 * log's subscribe button on the Sync tab's home), every listed screen opens
 * from its row, one press makes exactly one native call of the same name (after a
 * question for the accepts that are paid from the shielded balance),
 * and whatever it resolves or rejects with is shown unchanged.
 *
 * The calls are read from the package and the screens from the registry, so
 * a call added to any module without a button on any screen fails this file,
 * and an area adds screens and calls without editing it. A screen whose
 * fill-in reads a result's shape lists that result in `jest/results/<area>.ts`.
 *
 * @format
 */

import * as sdk from '@dashevo/react-native-sdk';
import { NATIVE_ERROR_CODE } from '@dashevo/react-native-sdk';
import { SCREENS } from '../src/navigation/registry';
import { TABS } from '../src/navigation/tabs';
import {
  allByTestId,
  isShown,
  open,
  output,
  press,
  pressable,
  renderApp,
  screen,
  settle,
  shownTestIds,
  text,
  unmountApp,
} from '../jest/harness';
import {
  nativeCalls,
  nativeModule,
  resetNativeModule,
} from '../jest/nativeDashSdkMock';
import { RESULTS as addresses } from '../jest/results/addresses';
import { RESULTS as contracts } from '../jest/results/contracts';
import { RESULTS as core } from '../jest/results/core';
import { RESULTS as dashpay } from '../jest/results/dashpay';
import { RESULTS as identities } from '../jest/results/identities';
import { RESULTS as names } from '../jest/results/names';
import { RESULTS as voting } from '../jest/results/voting';
import { RESULTS as platform } from '../jest/results/platform';
import { RESULTS as shielded } from '../jest/results/shielded';
import { RESULTS as sync } from '../jest/results/sync';
import { RESULTS as tokens } from '../jest/results/tokens';
import { RESULTS as wallet } from '../jest/results/wallet';

/** What the native mock resolves with, per call; every other call resolves `null`. */
const RESULTS: Readonly<Record<string, unknown>> = {
  ...core,
  ...wallet,
  ...sync,
  ...addresses,
  ...identities,
  ...names,
  ...voting,
  ...dashpay,
  ...shielded,
  ...contracts,
  ...tokens,
  ...platform,
};

/** The package's exported functions that are not calls: its error helpers and a class. */
const NOT_CALLS = [
  'DashSdkError',
  'isDashSdkError',
  'PostQuantumDiscoveryStop',
];

/** Every function the package exports as a call, `addListener` included. */
const SDK_CALLS = Object.entries(sdk)
  .filter(
    ([name, value]) => typeof value === 'function' && !NOT_CALLS.includes(name),
  )
  .map(([name]) => name)
  .sort();

/** The calls that have a button: every call but `addListener`. */
const CALLS = SDK_CALLS.filter(name => name !== 'addListener');

/** The screens holding each call's button, found by opening every screen. */
let wiring: Record<string, string[]> = {};

async function findWiring(): Promise<Record<string, string[]>> {
  const found: Record<string, string[]> = {};
  for (const entry of SCREENS) {
    // A screen renders with any params, missing ones included.
    await open(entry.key);
    for (const call of CALLS) {
      if (allByTestId(`${call}-button`, screen(entry.key)).length > 0) {
        found[call] = [...(found[call] ?? []), entry.key];
      }
    }
    await press('back-button');
  }
  return found;
}

// Opens every screen of every area once: with all areas' screens this takes
// longer than Jest's 5 s default.
beforeAll(async () => {
  resetNativeModule();
  await renderApp();
  wiring = await findWiring();
  await unmountApp();
}, 120_000);

beforeEach(async () => {
  resetNativeModule();
  await renderApp();
});

afterEach(unmountApp);

/** Opens the screen holding the call's button. */
async function openCallScreen(call: string): Promise<void> {
  const [key] = wiring[call] ?? [];
  if (key === undefined) {
    throw new Error(`no screen has a ${call} button`);
  }
  await open(key);
}

/** The call's output as JSON, revealing it first when the call's result is a secret. */
async function shownOutput(call: string): Promise<unknown> {
  const reveal = allByTestId(`${call}-reveal-button`).filter(isShown);
  if (reveal.length > 0) {
    await press(`${call}-reveal-button`);
  }
  return output(call);
}

test('the package exports its calls, from every module, besides addListener', () => {
  expect(SDK_CALLS).toContain('addListener');
  expect(CALLS).toEqual(
    expect.arrayContaining(['openManager', 'generateMnemonic']),
  );
  expect(CALLS.length).toBeGreaterThanOrEqual(44);
});

test('every screen has a unique key, and every listed screen opens from its row on its tab', async () => {
  expect(new Set(SCREENS.map(({ key }) => key)).size).toBe(SCREENS.length);
  const tabs = TABS.map(({ key }) => key);
  for (const entry of SCREENS) {
    expect(tabs).toContain(entry.tab);
  }

  for (const entry of SCREENS.filter(({ section }) => section !== undefined)) {
    await press(`tab-${entry.tab}`);
    expect(shownTestIds().has(`home-${entry.tab}`)).toBe(true);

    await press(`open-${entry.key}`);
    expect(shownTestIds().has(`screen-${entry.key}`)).toBe(true);
    expect(text('header-title')).toBe(entry.title);

    await press('back-button');
    expect(shownTestIds().has(`home-${entry.tab}`)).toBe(true);
    expect(allByTestId(`screen-${entry.key}`)).toHaveLength(0);
  }
  expect(nativeCalls()).toStrictEqual({});
}, 120_000);

test('every call of the package has a button on exactly one screen, and addListener the event log on the Sync home', async () => {
  const unwired = CALLS.filter(call => wiring[call] === undefined);
  const repeated = CALLS.filter(call => (wiring[call] ?? []).length > 1);
  expect(unwired).toStrictEqual([]);
  expect(repeated).toStrictEqual([]);

  for (const call of CALLS) {
    await openCallScreen(call);
    pressable(`${call}-button`, screen(wiring[call][0]));
    expect(text(`${call}-status`)).toBe('idle');
    expect(text(`${call}-output`)).toBe('');
  }

  await press('tab-sync');
  // The Sync tab's own screens opened above are still on its stack.
  while (!shownTestIds().has('home-sync')) {
    await press('back-button');
  }
  pressable('events-subscribe-button');
  expect(nativeCalls()).toStrictEqual({});
}, 120_000);

/** The calls that need a read before they are made: whether the user has to agree to pay, or whose code it is. */
const READS_FIRST: Readonly<Record<string, readonly string[]>> = {
  acceptContactRequest: ['privateContact'],
  // The code is read first, by its own button, which also checks how its owner is reached.
  sendContactRequestFromQr: [
    'contactCodeUsername',
    'resolveName',
    'syncKeyExchangeContactRequests',
    'contactRequestRoute',
  ],
  // Its twin sends to the same owner, once the same read found it.
  sendContactRequestFromQrWithWaitResult: [
    'contactCodeUsername',
    'resolveName',
    'syncKeyExchangeContactRequests',
    'contactRequestRoute',
  ],
};

/** Presses the button of `call`, and agrees where it asks before it pays. */
async function make(call: string): Promise<void> {
  if (call === 'sendContactRequestFromQr' || call === 'sendContactRequestFromQrWithWaitResult') {
    nativeModule.contactCodeUsername.mockResolvedValue('bob');
    nativeModule.resolveName.mockResolvedValue('22'.repeat(32));
    await press('dashpay.qr.read');
  }
  await press(`${call}-button`);
  if (shownTestIds().has(`${call}-question.accept`)) {
    await press(`${call}-question.accept`);
  }
}

test.each(CALLS)(
  '%s: one press is one native call of the same name, its result shown as it came',
  async call => {
    const result = call in RESULTS ? RESULTS[call] : null;
    // `acceptContactRequest` makes the public accept for any other request.
    nativeModule.privateContact.mockResolvedValue({ receivedPrivately: true });
    nativeModule[call].mockResolvedValue(result);
    await openCallScreen(call);

    await make(call);

    const calls = nativeCalls();
    expect(Object.keys(calls).sort()).toStrictEqual(
      [...(READS_FIRST[call] ?? []), call].sort(),
    );
    expect(calls[call]).toHaveLength(1);
    expect(text(`${call}-status`)).toBe('ok');
    expect(await shownOutput(call)).toStrictEqual({
      call: 1,
      ok: true,
      value: result,
    });
  },
);

test.each(CALLS)(
  '%s: a DashSdkError rejection shows every field as native sent it',
  async call => {
    const userInfo = {
      domain: 'wallet',
      code: 85,
      consensusCode: 40722,
      consensusKind: 'state',
      delivery: 'maybeSent',
      retryable: true,
      platformRefusal: true,
      message: `${call} refused`,
    };
    nativeModule[call].mockRejectedValue(
      Object.assign(new Error(`${call} refused`), {
        code: NATIVE_ERROR_CODE,
        userInfo,
      }),
    );
    if (READS_FIRST[call] !== undefined) {
      nativeModule.privateContact.mockResolvedValue({
        receivedPrivately: true,
      });
    }
    await openCallScreen(call);

    await make(call);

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

  await open('shielded');
  await press('syncShieldedNow-button');
  await press('sendShieldedTip-button');

  expect(text('inflight-status')).toBe('in flight: 2');
  expect(JSON.parse(text('inflight-output'))).toStrictEqual([
    'syncShieldedNow #1',
    'sendShieldedTip #1',
  ]);
  expect(text('syncShieldedNow-status')).toBe('running');

  // A call keeps running while the user leaves its tab.
  await press('tab-dashpay');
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

  await open('shielded');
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
