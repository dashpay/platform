import { readFileSync } from 'fs';
import path from 'path';

import * as api from '../src/index';
import {
  emitNativeEvent,
  nativeModule,
  resetNativeModule,
  subscriptionCount,
} from './react-native-mock';

const M = 'manager-1';
const W = 'aa'.repeat(32);
const I = 'bb'.repeat(32);
const C = 'cc'.repeat(32);
const ADDR = 'dd'.repeat(43);

type Api = typeof api;
type FnName = {
  [K in keyof Api]: Api[K] extends (...args: any[]) => Promise<unknown> ? K : never;
}[keyof Api];
type ArgsOf<K extends FnName> = Api[K] extends (...args: infer P) => Promise<unknown> ? P : never;

interface ForwardCase {
  title: string;
  fn: FnName;
  args: unknown[];
  method: string;
  nativeArgs: unknown[];
  result: unknown;
}

/**
 * One public call, the native method it must reach with exactly `nativeArgs`,
 * and the value native resolves with, which the call must return unchanged.
 */
function forward<K extends FnName>(
  fn: K,
  args: ArgsOf<K>,
  method: string,
  nativeArgs: unknown[],
  result: unknown,
  note = '',
): ForwardCase {
  return {
    title: note === '' ? fn : `${fn} (${note})`,
    fn,
    args,
    method,
    nativeArgs,
    result,
  };
}

const profile = {
  displayName: 'Alice',
  publicMessage: null,
  avatarUrl: 'https://example.org/a.png',
  avatarHash: 'ee'.repeat(32),
  avatarFingerprint: 'ff'.repeat(8),
  corePaymentAddress: `00${'11'.repeat(20)}`,
  platformPaymentAddress: null,
  shieldedAddress: ADDR,
};

const openOptions = {
  network: 'testnet' as const,
  contextProvider: 'trusted' as const,
  iosStorePath: '/data/store.sqlite',
  androidKeySecurityPolicy: 'deviceBound' as const,
};
const walletOptions = { mnemonic: 'abandon '.repeat(11).concat('about'), name: 'Main', birthHeight: 0 };
const tipArgs = {
  walletId: W,
  source: { kind: 'identity' as const, identityId: I },
  username: 'alice',
  expectedRecipient: { identityId: C, address: ADDR },
  contactIdentityId: C,
  amount: '150000000000',
  memo: 'thanks',
};
const transferArgs = { walletId: W, account: 1, recipient: ADDR, amount: '1000', memo: 'rent' };
const shieldPlatformArgs = { walletId: W, shieldedAccount: 0, paymentAccount: 2, amount: '5000' };
const shieldIdentityArgs = { walletId: W, shieldedAccount: 0, identityId: I, amount: '7000' };
const contactArgs = { senderId: I, recipientId: C, accountLabel: 'Alice', autoAcceptProof: '0102' };
const privateContactArgs = { ...contactArgs, account: 3 };

const cases: ForwardCase[] = [
  // Setup
  forward('openManager', [openOptions], 'openManager', [openOptions], M),
  forward('closeManager', [M], 'closeManager', [M], undefined),
  forward('configureShielded', [M, '/data/shielded.db'], 'configureShielded', [M, '/data/shielded.db'], undefined),
  forward('loadWallets', [M], 'loadWallets', [M], [W]),
  forward('createWallet', [M, walletOptions], 'createWallet', [M, walletOptions], W),
  forward('deleteWallet', [M, W], 'deleteWallet', [M, W], undefined),
  forward('unlockWallet', [M, W, 'abandon about'], 'unlockWallet', [M, W, 'abandon about'], undefined),
  forward('lockWallet', [M, W], 'lockWallet', [M, W], undefined),
  forward('walletIdentityIds', [M, W], 'walletIdentityIds', [M, W], [I]),
  forward(
    'discoverIdentities',
    [M, W, { startIndex: 2, gapLimit: 10 }],
    'discoverIdentities',
    [M, W, { startIndex: 2, gapLimit: 10 }],
    [I],
  ),
  forward('discoverIdentities', [M, W], 'discoverIdentities', [M, W, {}], [], 'no options passes an empty object'),
  // Names
  forward('resolveName', [M, W, 'alice.dash'], 'resolveName', [M, W, 'alice.dash'], I),
  forward('resolveName', [M, W, 'nobody'], 'resolveName', [M, W, 'nobody'], null, 'unregistered name'),
  forward('searchNames', [M, W, 'ali', 10], 'searchNames', [M, W, 'ali', 10], [{ fullName: 'alice.dash', identityId: I }]),
  // Profiles
  forward('getOwnProfile', [M, W, I], 'getOwnProfile', [M, W, I], profile),
  forward('getContactProfile', [M, W, I, C], 'getContactProfile', [M, W, I, C], null),
  forward('fetchProfile', [M, C], 'fetchProfile', [M, C], profile),
  forward(
    'paymentAddressString',
    ['shielded', ADDR, 'testnet'],
    'paymentAddressString',
    ['shielded', ADDR, 'testnet'],
    'tdash1zexample',
  ),
  // Shielded pool
  forward('bindShielded', [M, W, [0, 1]], 'bindShielded', [M, W, [0, 1]], undefined),
  forward('startShieldedSync', [M], 'startShieldedSync', [M], undefined),
  forward('stopShieldedSync', [M], 'stopShieldedSync', [M], undefined),
  forward('setShieldedSyncInterval', [M, '60'], 'setShieldedSyncInterval', [M, '60'], undefined),
  forward('syncShieldedNow', [M], 'syncShieldedNow', [M], undefined),
  forward('shieldedBalance', [M, W], 'shieldedBalance', [M, W], {
    walletId: W,
    revision: '7',
    state: {
      kind: 'ready',
      ordinarySpendableCredits: '9007199254740993',
      ordinaryBalanceEstablished: true,
      accounts: [{ account: 0, spendableCredits: '9007199254740993', established: true, lastScannedIndex: '12', source: 'scannedThisSession' }],
    },
  }),
  forward('shieldedActivity', [M, W], 'shieldedActivity', [M, W], [
    {
      account: 0,
      entryId: 'ab'.repeat(32),
      kind: 3,
      direction: 1,
      status: 0,
      amount: '9007199254740993',
      fee: '1200000',
      blockHeight: null,
      createdAtMs: '1797600000000',
      identityId: null,
      counterparty: ADDR,
      memo: null,
    },
  ]),
  forward('shieldedDefaultAddress', [M, W, 0], 'shieldedDefaultAddress', [M, W, 0], ADDR),
  forward('prepareShieldedIdentityAddress', [M, W, I], 'prepareShieldedIdentityAddress', [M, W, I], ADDR),
  forward('shieldedIdentityBalance', [M, W, I], 'shieldedIdentityBalance', [M, W, I], {
    kind: 'available',
    account: 3,
    credits: '5000',
  }),
  forward('parseShieldedTipAmount', [M, '1.5'], 'parseShieldedTipAmount', [M, '1.5'], '150000000000'),
  forward('reviewShieldedTip', [M, W, 'alice', C], 'reviewShieldedTip', [M, W, 'alice', C], {
    recipient: { identityId: C, address: ADDR },
    change: { kind: 'changed', previous: { identityId: I, address: ADDR } },
    unresolved: false,
  }),
  forward('reviewShieldedTip', [M, W, 'alice'], 'reviewShieldedTip', [M, W, 'alice', null], {
    recipient: { identityId: C, address: ADDR },
    change: { kind: 'new' },
    unresolved: true,
  }, 'no contact passes null'),
  forward('sendShieldedTip', [M, tipArgs], 'sendShieldedTip', [M, tipArgs], undefined),
  forward('shieldedTransfer', [M, transferArgs], 'shieldedTransfer', [M, transferArgs], undefined),
  forward('shieldFromPlatformAddress', [M, shieldPlatformArgs], 'shieldFromPlatformAddress', [M, shieldPlatformArgs], undefined),
  forward('shieldFromIdentity', [M, shieldIdentityArgs], 'shieldFromIdentity', [M, shieldIdentityArgs], '99000'),
  // Contacts
  forward('startDashPaySync', [M], 'startDashPaySync', [M], undefined),
  forward('stopDashPaySync', [M], 'stopDashPaySync', [M], undefined),
  forward('setDashPaySyncInterval', [M, '30'], 'setDashPaySyncInterval', [M, '30'], undefined),
  forward('dashPaySyncNow', [M], 'dashPaySyncNow', [M], { success: 2, errors: 0, syncUnixSeconds: '1797600000' }),
  forward('sendContactRequest', [M, W, contactArgs], 'sendContactRequest', [M, W, contactArgs], undefined),
  forward(
    'sendPrivateContactRequest',
    [M, W, privateContactArgs],
    'sendPrivateContactRequest',
    [M, W, privateContactArgs],
    undefined,
  ),
  forward('syncContactRequests', [M, W], 'syncContactRequests', [M, W], undefined),
  forward('syncPrivateContactRequests', [M, W, 5], 'syncPrivateContactRequests', [M, W, 5], {
    requestCount: 2,
    pagesRead: 5,
    rejectedCount: 0,
    nextPosition: '18446744073709551615',
    complete: false,
    unpersistedIdentityCount: 0,
  }),
  forward('syncPrivateContactRequests', [M, W], 'syncPrivateContactRequests', [M, W, null], {
    requestCount: 0,
    pagesRead: 1,
    rejectedCount: 0,
    nextPosition: '0',
    complete: true,
    unpersistedIdentityCount: 0,
  }, 'no page limit passes null'),
  forward('contactLists', [M, W, I], 'contactLists', [M, W, I], { incoming: [C], outgoing: [], established: [] }),
  forward('acceptContactRequest', [M, W, I, C, 0], 'acceptContactRequest', [M, W, I, C, 0], undefined),
  forward('privateContact', [M, W, I, C], 'privateContact', [M, W, I, C], {
    receivedPrivately: true,
    sentPrivately: false,
    shieldedAddress: ADDR,
  }),
  forward(
    'reserveContactPaymentAddress',
    [M, W, I, C],
    'reserveContactPaymentAddress',
    [M, W, I, C],
    'yNPbcFfabtNmmxKdGwhHomdYfVs6gikbPf',
  ),
];

function invoke(c: ForwardCase): Promise<unknown> {
  return (api[c.fn] as (...args: unknown[]) => Promise<unknown>)(...c.args);
}

function specMethodNames(): string[] {
  const spec = readFileSync(path.join(__dirname, '..', 'src', 'NativeDashSdk.ts'), 'utf8');
  const body = spec.slice(spec.indexOf('export interface Spec'));
  return [...body.matchAll(/^ {2}([a-zA-Z]+)\(/gm)].map((match) => match[1]);
}

beforeEach(() => {
  resetNativeModule();
});

describe('forwarding', () => {
  it.each(cases.map((c) => [c.title, c]))(
    'should forward the exact arguments and return the native result unchanged: %s',
    async (_title, c) => {
      nativeModule[c.method].mockResolvedValueOnce(c.result);

      const result = await invoke(c);

      expect(nativeModule[c.method]).toHaveBeenCalledTimes(1);
      expect(nativeModule[c.method].mock.calls[0]).toStrictEqual(c.nativeArgs);
      expect(result).toBe(c.result);
    },
  );

  it('should pass argument objects through without copying them', async () => {
    nativeModule.sendShieldedTip.mockResolvedValueOnce(undefined);

    await api.sendShieldedTip(M, tipArgs);

    expect(nativeModule.sendShieldedTip.mock.calls[0][1]).toBe(tipArgs);
  });

  it('should have a forwarding case for every exported function', () => {
    const exported = Object.entries(api)
      .filter(([name, value]) => typeof value === 'function'
        && !['addListener', 'isDashSdkError', 'DashSdkError'].includes(name))
      .map(([name]) => name)
      .sort();
    const covered = [...new Set(cases.map((c) => c.fn))].sort();

    expect(covered).toStrictEqual(exported);
  });

  it('should reach every method of the native spec', () => {
    const reached = [...new Set(cases.map((c) => c.method))].sort();

    expect(reached).toStrictEqual(specMethodNames().sort());
  });
});

describe('errors', () => {
  it.each(cases.map((c) => [c.title, c]))(
    'should reject with domain, code, delivery and retryable intact: %s',
    async (_title, c) => {
      const userInfo = {
        domain: 'wallet',
        code: 18,
        consensusCode: 40722,
        consensusKind: 'state',
        delivery: 'maybeSent',
        retryable: false,
        message: 'shielded spend unconfirmed',
      };
      const rejection = Object.assign(new Error('shielded spend unconfirmed'), {
        code: api.NATIVE_ERROR_CODE,
        userInfo,
      });
      nativeModule[c.method].mockRejectedValueOnce(rejection);

      const error = await invoke(c).then(
        () => { throw new Error('expected a rejection'); },
        (reason: unknown) => reason,
      );

      expect(error).toBeInstanceOf(api.DashSdkError);
      expect(api.isDashSdkError(error)).toBe(true);
      const sdkError = error as api.DashSdkError;
      expect(sdkError.domain).toBe('wallet');
      expect(sdkError.code).toBe(18);
      expect(sdkError.consensusCode).toBe(40722);
      expect(sdkError.consensusKind).toBe('state');
      expect(sdkError.delivery).toBe('maybeSent');
      expect(sdkError.retryable).toBe(false);
      expect(sdkError.message).toBe('shielded spend unconfirmed');
      expect(sdkError.cause).toBe(rejection);
    },
  );

  it('should keep a null code and delivery as native sent them', async () => {
    nativeModule.closeManager.mockRejectedValueOnce({
      code: api.NATIVE_ERROR_CODE,
      message: 'unknown manager id',
      userInfo: {
        domain: 'bridge',
        code: null,
        consensusCode: null,
        consensusKind: null,
        delivery: null,
        retryable: false,
        message: 'unknown manager id',
      },
    });

    await expect(api.closeManager('missing')).rejects.toMatchObject({
      domain: 'bridge',
      code: null,
      consensusCode: null,
      consensusKind: null,
      delivery: null,
      retryable: false,
      message: 'unknown manager id',
    });
  });

  it('should rethrow a rejection without the module error code unchanged', async () => {
    const other = Object.assign(new Error('something else'), { code: 'E_OTHER', userInfo: { domain: 'wallet' } });
    nativeModule.loadWallets.mockRejectedValueOnce(other);

    await expect(api.loadWallets(M)).rejects.toBe(other);
  });

  it('should rethrow an error thrown synchronously by native unchanged', async () => {
    const thrown = new TypeError('Expected argument 0 to be a String');
    nativeModule.loadWallets.mockImplementationOnce(() => { throw thrown; });

    await expect(api.loadWallets(M)).rejects.toBe(thrown);
  });

  it('should read nothing from values that are not module rejections', () => {
    expect(api.DashSdkError.fromNative(undefined)).toBeNull();
    expect(api.DashSdkError.fromNative('DASH_SDK_ERROR')).toBeNull();
    expect(api.DashSdkError.fromNative({ code: api.NATIVE_ERROR_CODE })).toBeNull();
    expect(api.isDashSdkError(new Error('plain'))).toBe(false);
  });
});

describe('events', () => {
  const balanceEvent = {
    type: 'shieldedBalance',
    managerId: M,
    walletId: W,
    revision: '3',
    state: { kind: 'unbound' },
  };
  const progressEvent = { type: 'shieldedSyncProgress', managerId: M, scanned: '2048', blockHeight: '120000' };

  it('should deliver each native event to the listener unchanged', () => {
    const received: api.DashSdkEvent[] = [];
    const subscription = api.addListener((event) => received.push(event));

    emitNativeEvent(balanceEvent);
    emitNativeEvent(progressEvent);
    subscription.remove();

    expect(received).toHaveLength(2);
    expect(received[0]).toBe(balanceEvent);
    expect(received[1]).toBe(progressEvent);
  });

  it('should stop delivering after remove()', () => {
    const listener = jest.fn();
    const subscription = api.addListener(listener);

    emitNativeEvent(progressEvent);
    subscription.remove();
    emitNativeEvent(progressEvent);

    expect(listener).toHaveBeenCalledTimes(1);
    expect(subscriptionCount()).toBe(0);
  });

  it('should deliver to every listener and remove only the one removed', () => {
    const first = jest.fn();
    const second = jest.fn();
    const firstSubscription = api.addListener(first);
    const secondSubscription = api.addListener(second);

    firstSubscription.remove();
    emitNativeEvent(balanceEvent);
    secondSubscription.remove();

    expect(first).not.toHaveBeenCalled();
    expect(second).toHaveBeenCalledWith(balanceEvent);
  });
});
