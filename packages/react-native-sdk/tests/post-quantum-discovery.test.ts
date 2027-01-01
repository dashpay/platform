/**
 * The search for a wallet's post-quantum addresses
 * (`discoverPostQuantumAddresses` in `addresses.ts`): what reaches native,
 * how its result is read, and that a stop is never lost. Also the native
 * methods `tests/helpers/specs.ts` lists as `DISCOVERY_METHODS`, which no
 * forwarding case reaches.
 */
import { readFileSync } from 'fs';
import * as path from 'path';
import * as api from '../src/index';
import type { NativePostQuantumDiscovery } from '../src/NativeDashSdkAddresses';
import type { PostQuantumDiscovery, PostQuantumDiscoveryEnd } from '../src/index';
import { M, W } from './helpers/forwarding';
import { shape } from './helpers/shapes';
import { DISCOVERY_METHODS, readSpecs } from './helpers/specs';
import { nativeModuleOf, resetNativeModule } from './react-native-mock';

const native = () => nativeModuleOf('DashSdkAddresses');

/** Every end, spelled as the native modules spell it. */
const ENDS: PostQuantumDiscoveryEnd[] = [
  'notEnded', 'complete', 'networkWithoutAddressType', 'unresolved', 'passLimit', 'stopped', 'syncClosed',
];

const complete: NativePostQuantumDiscovery = {
  end: 'complete', derived: '40', passes: 3, showsEveryCredit: true,
};

/** What a search resolves with that never reached native. */
const neverCalled: PostQuantumDiscovery = {
  end: 'stopped', derived: '0', passes: 0, showsEveryCredit: false, isComplete: false,
};

/** The search ids native was given, in order. */
const searchIds = () => native().discoverPostQuantumAddresses.mock.calls.map((args) => args[3] as string);
const stoppedIds = () => native().stopPostQuantumDiscovery.mock.calls.map((args) => args[0] as string);

/** Makes the next native search wait; returns what settles it. */
function pendingSearch(): { resolve: (result: unknown) => void; reject: (error: unknown) => void } {
  const settle = { resolve: (_result: unknown) => {}, reject: (_error: unknown) => {} };
  native().discoverPostQuantumAddresses.mockImplementationOnce(() => new Promise((resolve, reject) => {
    settle.resolve = resolve;
    settle.reject = reject;
  }));
  return settle;
}

/** What the call reads from a native `result`. */
function read(result: unknown): Promise<PostQuantumDiscovery> {
  native().discoverPostQuantumAddresses.mockResolvedValueOnce(result);
  return api.discoverPostQuantumAddresses(M, W);
}

beforeEach(() => {
  resetNativeModule();
});

describe('post-quantum address search', () => {
  it('should be covered here for both of its native methods', () => {
    const methods = readSpecs().find((spec) => spec.module === 'DashSdkAddresses')?.methods;

    expect(DISCOVERY_METHODS).toStrictEqual(['discoverPostQuantumAddresses', 'stopPostQuantumDiscovery']);
    expect(methods).toEqual(expect.arrayContaining(DISCOVERY_METHODS));
  });

  it('should make one native call with the options, and an id in place of the stop', async () => {
    native().discoverPostQuantumAddresses.mockResolvedValue(complete);

    await api.discoverPostQuantumAddresses(M, W);
    await api.discoverPostQuantumAddresses(M, W, { keyType: 12, stop: new api.PostQuantumDiscoveryStop() });

    expect(native().discoverPostQuantumAddresses.mock.calls).toStrictEqual([
      [M, W, {}, expect.any(String)],
      [M, W, { keyType: 12 }, expect.any(String)],
    ]);
    expect(new Set(searchIds()).size).toBe(2);
    expect(native().stopPostQuantumDiscovery).not.toHaveBeenCalled();
  });

  it('should turn a native rejection into a DashSdkError', async () => {
    const userInfo = {
      domain: 'wallet',
      code: 6,
      consensusCode: null,
      consensusKind: null,
      delivery: null,
      retryable: false,
      message: 'no mnemonic stored for the supplied wallet_id',
    };
    native().discoverPostQuantumAddresses.mockRejectedValueOnce(
      Object.assign(new Error(userInfo.message), { code: api.NATIVE_ERROR_CODE, userInfo }),
    );

    const failure = api.discoverPostQuantumAddresses(M, W);

    await expect(failure).rejects.toBeInstanceOf(api.DashSdkError);
    await expect(failure).rejects.toMatchObject({ domain: 'wallet', code: 6 });
  });
});

describe('post-quantum address search result', () => {
  it('should keep the public result within its native shape, besides isComplete', () => {
    expect(shape<Omit<PostQuantumDiscovery, 'isComplete'>, NativePostQuantumDiscovery>(true)).toBe(true);
  });

  it.each(ENDS)('should read the end %s as it came, and only complete as complete', async (end) => {
    expect(await read({ ...complete, end })).toStrictEqual({
      end,
      derived: '40',
      passes: 3,
      showsEveryCredit: end !== 'notEnded',
      isComplete: end === 'complete',
    });
  });

  it('should take whether the balance may be short from native, not from the end', async () => {
    expect((await read({ ...complete, showsEveryCredit: false })).showsEveryCredit).toBe(false);
    expect((await read({ ...complete, end: 'networkWithoutAddressType' })).showsEveryCredit).toBe(true);
  });

  it.each([
    ['an end of a later version', 'somethingNew'],
    ['a name every object has', 'toString'],
    ['a number', 1],
    ['null', null],
    ['nothing', undefined],
  ])('should read %s as notEnded, never as complete, and trust no balance with it', async (_title, end) => {
    expect(await read({ ...complete, end })).toMatchObject({
      end: 'notEnded', showsEveryCredit: false, isComplete: false,
    });
  });

  it.each([undefined, null, 1, 'true'])('should read a showsEveryCredit of %p as false', async (showsEveryCredit) => {
    expect((await read({ ...complete, showsEveryCredit })).showsEveryCredit).toBe(false);
  });
});

describe('PostQuantumDiscoveryStop', () => {
  it('should stop its own running search, once, and no other', async () => {
    const first = pendingSearch();
    const second = pendingSearch();
    const stop = new api.PostQuantumDiscoveryStop();
    const stopped = api.discoverPostQuantumAddresses(M, W, { stop });
    const other = api.discoverPostQuantumAddresses(M, W);

    stop.stop();
    stop.stop();

    expect(stoppedIds()).toStrictEqual([searchIds()[0]]);
    first.resolve({ ...complete, end: 'stopped', showsEveryCredit: false });
    second.resolve(complete);
    expect((await stopped).end).toBe('stopped');
    expect((await other).end).toBe('complete');
  });

  it('should not call native with a stop used before: it could read the seed before the stop', async () => {
    const stop = new api.PostQuantumDiscoveryStop();
    stop.stop();

    expect(await api.discoverPostQuantumAddresses(M, W, { stop })).toStrictEqual(neverCalled);

    expect(native().discoverPostQuantumAddresses).not.toHaveBeenCalled();
    expect(native().stopPostQuantumDiscovery).not.toHaveBeenCalled();
  });

  it('should send nothing once the search returned or was refused', async () => {
    const stop = new api.PostQuantumDiscoveryStop();
    native().discoverPostQuantumAddresses.mockResolvedValueOnce(complete);
    await api.discoverPostQuantumAddresses(M, W, { stop });
    native().discoverPostQuantumAddresses.mockRejectedValueOnce(new Error('closed'));
    await expect(api.discoverPostQuantumAddresses(M, W, { stop })).rejects.toThrow('closed');

    stop.stop();

    expect(native().stopPostQuantumDiscovery).not.toHaveBeenCalled();
  });
});

describe('lockWallet', () => {
  it('should first stop the searches of its wallet that native took, and no others', async () => {
    const lock = () => nativeModuleOf('DashSdk').lockWallet;
    const settles = [pendingSearch(), pendingSearch(), pendingSearch()];
    const all = [
      api.discoverPostQuantumAddresses(M, W.toUpperCase()),
      api.discoverPostQuantumAddresses(M, 'cc'.repeat(32)),
      api.discoverPostQuantumAddresses('manager-2', W),
    ];
    let stopsBefore: string[] = [];
    lock().mockImplementation(async () => { stopsBefore = stoppedIds(); });

    await api.lockWallet(M, W);
    expect(stopsBefore).toStrictEqual([searchIds()[0]]);
    // Told once, however often it is locked.
    await api.lockWallet(M, W);
    expect(stoppedIds()).toStrictEqual([searchIds()[0]]);

    settles.forEach(({ resolve }) => resolve(complete));
    await Promise.all(all);
  });
});

describe('a reset of the Platform address sync state', () => {
  const sync = () => nativeModuleOf('DashSdkSync').resetPlatformAddressSyncState;
  const resolved = { ...complete, end: 'stopped', showsEveryCredit: false };

  /** Makes the next reset wait; returns what settles it. */
  function pendingReset(): { resolve: () => void; reject: (error: unknown) => void } {
    const settle = { resolve: () => {}, reject: (_error: unknown) => {} };
    sync().mockImplementationOnce(() => new Promise<void>((resolve, reject) => {
      settle.resolve = resolve;
      settle.reject = reject;
    }));
    return settle;
  }

  it('should stop the running searches of its manager before it, and no other manager\'s', async () => {
    const settles = [pendingSearch(), pendingSearch(), pendingSearch()];
    const first = api.discoverPostQuantumAddresses(M, W);
    const other = api.discoverPostQuantumAddresses('manager-2', W);
    const second = api.discoverPostQuantumAddresses(M, 'cc'.repeat(32));
    let stopsBefore: string[] = [];
    sync().mockImplementationOnce(async () => { stopsBefore = stoppedIds(); });

    await api.resetPlatformAddressSyncState(M);

    const [firstId, , secondId] = searchIds();
    expect(stopsBefore).toStrictEqual([firstId, secondId]);
    expect(stoppedIds()).toStrictEqual([firstId, secondId]);
    settles.forEach(({ resolve }) => resolve(resolved));
    await Promise.all([first, other, second]);
  });

  it('should not call native for a search while a reset has not settled, except of another manager', async () => {
    const firstReset = pendingReset();
    const secondReset = pendingReset();
    const resets = [api.resetPlatformAddressSyncState(M), api.resetPlatformAddressSyncState(M)];
    native().discoverPostQuantumAddresses.mockResolvedValue(complete);

    expect(await api.discoverPostQuantumAddresses(M, W)).toStrictEqual(neverCalled);
    expect((await api.discoverPostQuantumAddresses('manager-2', W)).end).toBe('complete');
    firstReset.resolve();
    await resets[0];
    expect(await api.discoverPostQuantumAddresses(M, W)).toStrictEqual(neverCalled);

    expect(native().discoverPostQuantumAddresses.mock.calls.map(([manager]) => manager)).toStrictEqual(['manager-2']);
    secondReset.resolve();
    await resets[1];
    expect((await api.discoverPostQuantumAddresses(M, W)).end).toBe('complete');
  });

  it.each(['resolved', 'rejected'])('should leave a search alone that is called after it %s', async (how) => {
    const reset = pendingReset();
    const done = api.resetPlatformAddressSyncState(M).catch(() => undefined);
    if (how === 'resolved') {
      reset.resolve();
    } else {
      reset.reject(new Error('a search did not end'));
    }
    await done;
    native().discoverPostQuantumAddresses.mockResolvedValue(complete);

    await api.discoverPostQuantumAddresses(M, W);
    // One that returned is not stopped by the next reset either.
    await api.resetPlatformAddressSyncState(M);

    expect(stoppedIds()).toStrictEqual([]);
  });

  it('should not use up the stop object of a search it ended', async () => {
    const search = pendingSearch();
    const stop = new api.PostQuantumDiscoveryStop();
    const ended = api.discoverPostQuantumAddresses(M, W, { stop });
    await api.resetPlatformAddressSyncState(M);
    search.resolve(resolved);
    await ended;
    const again = pendingSearch();
    const next = api.discoverPostQuantumAddresses(M, W, { stop });
    const [first, second] = searchIds();
    expect(stoppedIds()).toStrictEqual([first]);

    stop.stop();

    expect(stoppedIds()).toStrictEqual([first, second]);
    again.resolve(resolved);
    await next;
  });
});

describe('native halves of the post-quantum address search', () => {
  const ROOT = path.join(__dirname, '..');
  const KOTLIN = 'android/src/main/java/org/dashfoundation/dashsdk/reactnative/AddressesResults.kt';

  // The Swift half runs on a device only, hence the check of the sources.
  it('should end the Android search as its promise settles, not only in a body that may never run', () => {
    const module = readFileSync(path.join(ROOT, KOTLIN.replace('AddressesResults', 'DashSdkAddressesModule')), 'utf8');

    expect(module).toContain('calls.run(promise, onSettled = { begun?.let(discoveries::end) })');
  });

  it.each([
    ['iOS', 'ios/DashSdkAddressesMarshal.swift', /case \.(\w+): "(\w+)"/g],
    ['Android', KOTLIN, /P2pqkhDiscoveryEnd\.([A-Z_]+) -> "(\w+)"/g],
  ])('should name every end on %s as the public type does', (_platform, file, pattern) => {
    const source = readFileSync(path.join(ROOT, file), 'utf8');
    const start = source.search(/fun[c]? postQuantumDiscoveryEnd\(/);
    const names = [...source.slice(start, start + 900).matchAll(pattern)]
      .map(([, sdkCase, name]) => [sdkCase.replace(/_/g, '').toLowerCase(), name]);

    expect(names).toStrictEqual(ENDS.map((end) => [end.toLowerCase(), end]));
  });
});
