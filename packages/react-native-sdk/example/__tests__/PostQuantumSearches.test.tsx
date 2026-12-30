/**
 * The searches for post-quantum addresses: when the app asks for one, that a
 * stop and a deletion reach it, and what the Post-quantum addresses screen
 * says of how it ended.
 *
 * @format
 */

import type {
  PostQuantumDiscovery,
  PostQuantumDiscoveryEnd,
} from '@dashevo/react-native-sdk';
import {
  open,
  output,
  press,
  renderApp,
  settle,
  shownTestIds,
  text,
  type,
  unmountApp,
} from '../jest/harness';
import { AppState } from 'react-native';
import {
  emitNativeEvent,
  nativeModule,
  resetNativeModule,
} from '../jest/nativeDashSdkMock';
import {
  searchNote,
  searchStatus,
  searchWarning,
} from '../src/screens/addresses/postQuantumSearches';

const A = 'aa'.repeat(32);
const B = 'bb'.repeat(32);

const complete = {
  end: 'complete',
  derived: '20',
  passes: 2,
  showsEveryCredit: true,
};
const stopped = {
  end: 'stopped',
  derived: '0',
  passes: 0,
  showsEveryCredit: false,
};

interface Search {
  walletId: string;
  id: string;
  resolve: (result: unknown) => void;
  reject: (error: unknown) => void;
}

/** Every native search made, in order; a test settles each. */
let searches: Search[] = [];

/** Opens a manager on the form and loads the wallets A and B. */
async function loadBoth(stores: 'true' | 'omitted'): Promise<void> {
  nativeModule.openManager.mockResolvedValue('m');
  nativeModule.loadWallets.mockResolvedValue([A, B]);
  await open('wallet');
  await press(`openManager-storesPostQuantumAddresses-${stores}`);
  await press('openManager-button');
  await press('loadWallets-button');
}

/** Makes the next listeners, and the app's state at launch, a test's own. */
let changeState: (state: string) => Promise<void>;
function mockAppState(atLaunch: string): void {
  const handlers = new Set<(state: string) => void>();
  Object.assign(AppState, { currentState: atLaunch });
  jest
    .spyOn(AppState, 'addEventListener')
    .mockImplementation((_type, handler) => {
      handlers.add(handler as (state: string) => void);
      return {
        remove: () => handlers.delete(handler as (state: string) => void),
      } as unknown as ReturnType<typeof AppState.addEventListener>;
    });
  changeState = state => settle(() => handlers.forEach(on => on(state)));
}

/** What a balance pass of `managerId` came to for one wallet. */
const pass = (walletId: string, success = true, managerId = 'm') =>
  settle(() =>
    emitNativeEvent(
      {
        type: 'platformAddressSyncWalletResult',
        managerId,
        passId: '1',
        walletId,
        success,
      },
      'DashSdkSync',
    ),
  );

/** Fails the search made last. */
const failLast = () =>
  settle(() => searches[searches.length - 1].reject(new Error('no keys')));

const searched = () => searches.map(({ walletId }) => walletId);
const stops = () =>
  nativeModule.stopPostQuantumDiscovery.mock.calls.map(([id]) => id);

beforeEach(async () => {
  resetNativeModule();
  searches = [];
  nativeModule.discoverPostQuantumAddresses.mockImplementation(
    (_managerId, walletId, _options, id) =>
      new Promise((resolve, reject) => {
        searches.push({ walletId, id, resolve, reject });
      }),
  );
  mockAppState('active');
  await renderApp();
});

afterEach(async () => {
  // The package stops a search until it settled, also in the next test.
  await settle(() => searches.forEach(({ resolve }) => resolve(stopped)));
  await unmountApp();
});

test('should search each loaded wallet once, one after another, and show how it ended', async () => {
  await loadBoth('true');
  expect(searched()).toStrictEqual([A]);
  await open('postQuantumAddresses');
  expect(text('postQuantum-search-status')).toBe('Searching');

  await settle(() => searches[0].resolve(complete));
  expect(text('postQuantum-search-status')).toBe('Complete');
  expect(shownTestIds().has('postQuantum-search-warning')).toBe(false);
  expect(searched()).toStrictEqual([A, B]);
  await settle(() => searches[1].resolve(stopped));

  // The same wallets again: neither is searched, the stopped one included.
  await open('wallet');
  await press('loadWallets-button');
  expect(searched()).toStrictEqual([A, B]);
});

test('should not search on a manager that does not store the addresses', async () => {
  await loadBoth('omitted');

  expect(searches).toStrictEqual([]);
  await open('postQuantumAddresses');
  expect(text('postQuantum-search-status')).toBe('Not run yet');
  expect(shownTestIds().has('postQuantum-search-warning')).toBe(false);
});

test('should search a wallet that was restored, and again after an unlock', async () => {
  nativeModule.openManager.mockResolvedValue('m');
  nativeModule.createWallet.mockResolvedValue(A);
  nativeModule.unlockWalletWithMnemonic.mockResolvedValue(null);
  await open('wallet');
  await press('openManager-storesPostQuantumAddresses-true');
  await press('openManager-button');
  await press('createWallet-button');
  expect(searched()).toStrictEqual([A]);
  await settle(() => searches[0].reject(new Error('no mnemonic')));
  await open('postQuantumAddresses');
  expect(text('postQuantum-search-status')).toBe('Failed');
  expect(text('postQuantum-search-warning')).toContain('no mnemonic');

  await open('wallet');
  await press('unlockWalletWithMnemonic-button');
  expect(searched()).toStrictEqual([A, A]);
});

test('should stop the running search with the stop button', async () => {
  await type('session-managerId-input', 'm');
  await type('session-walletId-input', A);
  await open('postQuantumAddresses');
  await press('discoverPostQuantumAddresses-button');

  await press('discoverPostQuantumAddresses-stop-button');

  expect(stops()).toStrictEqual([searches[0].id]);
  await settle(() => searches[0].resolve(stopped));
  expect(output('discoverPostQuantumAddresses')).toMatchObject({
    ok: true,
    value: { end: 'stopped', isComplete: false },
  });
  expect(text('postQuantum-search-warning')).toContain(
    'may be missing credits: the search was stopped.',
  );
  expect(searches).toHaveLength(1);
});

test('should delete a wallet only once no search runs, and then search the others', async () => {
  await loadBoth('true');
  nativeModule.deleteWallet.mockResolvedValue(null);

  // The session holds A, the first id loaded; B waits for its turn.
  await press('deleteWallet-button');
  expect(stops()).toStrictEqual([searches[0].id]);
  expect(nativeModule.deleteWallet).not.toHaveBeenCalled();
  expect(searched()).toStrictEqual([A]);

  await settle(() => searches[0].resolve(stopped));

  expect(nativeModule.deleteWallet.mock.calls).toStrictEqual([['m', A]]);
  expect(nativeModule.deleteWallet.mock.invocationCallOrder[0]).toBeLessThan(
    nativeModule.discoverPostQuantumAddresses.mock.invocationCallOrder[1],
  );
  expect(searched()).toStrictEqual([A, B]);
  await open('postQuantumAddresses');
  expect(text('postQuantum-search-status')).toBe('Not run yet');
});

test('should search again after a deletion that was refused', async () => {
  await loadBoth('true');
  nativeModule.deleteWallet.mockRejectedValue(new Error('refused'));

  await press('deleteWallet-button');
  await settle(() => searches[0].resolve(stopped));

  expect(text('deleteWallet-status')).toBe('error');
  expect(searched()).toStrictEqual([A, A]);
  await settle(() => searches[1].resolve(complete));
  expect(searched()).toStrictEqual([A, A, B]);
});

test('should run no search in the background, and go on with all of them after it', async () => {
  await loadBoth('true');
  await changeState('inactive');
  expect(stops()).toStrictEqual([]);

  await changeState('background');
  expect(stops()).toStrictEqual([searches[0].id]);
  await settle(() => searches[0].resolve(stopped));
  await changeState('inactive');
  // Neither the stopped one nor B, which waited for its turn.
  expect(searched()).toStrictEqual([A]);
  await open('postQuantumAddresses');
  expect(text('postQuantum-search-status')).toBe('Searching');

  await changeState('active');
  expect(searches).toHaveLength(2);
  expect(stops()).toHaveLength(1);
  await settle(() => searches[1].resolve(complete));
  expect(searched().sort()).toStrictEqual([A, A, B].sort());
  await settle(() => searches[2].resolve(complete));
  expect(text('postQuantum-search-status')).toBe('Complete');
  expect(searches).toHaveLength(3);
});

test('should start no search when the app was launched in the background', async () => {
  await unmountApp();
  mockAppState('background');
  await renderApp();

  await loadBoth('true');
  expect(searches).toStrictEqual([]);

  await changeState('active');
  expect(searched()).toStrictEqual([A]);
});

test('should search again after a pause a search failed in before it saw its stop', async () => {
  await loadBoth('true');
  await changeState('background');
  await settle(() => searches[0].reject(new Error('a balance pass failed')));
  await changeState('active');

  await settle(() => searches[1].resolve(complete));
  expect(searched().sort()).toStrictEqual([A, A, B].sort());
});

test('should keep what a search found that ended by itself in the background', async () => {
  await loadBoth('true');
  await changeState('background');
  await settle(() => searches[0].resolve(complete));
  await changeState('active');

  expect(searched()).toStrictEqual([A, B]);
});

test.each([
  ['before', ['stop', 'background']],
  ['during', ['background', 'stop']],
])('should not search again after a stop the user asked for %s a pause', async (_when, steps) => {
  await loadBoth('true');
  await open('postQuantumAddresses');
  for (const step of steps) {
    await (step === 'stop'
      ? press('discoverPostQuantumAddresses-stop-button')
      : changeState('background'));
  }
  await settle(() => searches[0].resolve(stopped));
  await changeState('active');

  expect(searched()).toStrictEqual([A, B]);
  expect(text('postQuantum-search-status')).toBe('Not complete');
});

test('should search a failed wallet again once a pass succeeded for it, and only once', async () => {
  await loadBoth('true');
  await failLast();
  await settle(() => searches[1].resolve(complete));
  await pass(A, false);
  await pass(A, true, 'other');
  await pass(B);
  expect(searched()).toStrictEqual([A, B]);

  await pass(A);
  expect(searched()).toStrictEqual([A, B, A]);
  await failLast();
  await pass(A);
  await pass(A);
  expect(searched()).toStrictEqual([A, B, A]);
});

test('should leave a running search alone, and take it up at a later pass', async () => {
  await loadBoth('true');
  await settle(() => searches[0].resolve(complete));
  await pass(B);
  await failLast();
  expect(searched()).toStrictEqual([A, B]);

  await pass(B);
  expect(searched()).toStrictEqual([A, B, B]);
});

test('should not search a failed wallet again by itself after a reset cleared the sync state', async () => {
  await loadBoth('true');
  await failLast();
  await settle(() => searches[1].resolve(complete));
  nativeModule.resetPlatformAddressSyncState.mockResolvedValue(null);
  await open('syncPlatform');
  await press('resetPlatformAddressSyncState-button');

  // The late result of a pass from before the reset.
  await pass(A);
  expect(searched()).toStrictEqual([A, B]);
});

test.each([true, false])(
  'should end the running and the waiting searches at a reset, that succeeds: %s',
  async succeeds => {
    await loadBoth('true');
    if (succeeds) {
      nativeModule.resetPlatformAddressSyncState.mockResolvedValue(null);
    } else {
      nativeModule.resetPlatformAddressSyncState.mockRejectedValue(
        new Error('busy'),
      );
    }
    await open('syncPlatform');
    await press('resetPlatformAddressSyncState-button');
    expect(stops()).toStrictEqual([searches[0].id]);

    // B waited for A's turn, and A can fail before it sees its stop.
    await failLast();
    await pass(A);
    await pass(B);
    expect(searched()).toStrictEqual([A]);

    await open('postQuantumAddresses');
    expect(text('postQuantum-search-warning')).toContain('may be missing');
    await press('discoverPostQuantumAddresses-button');
    expect(searched()).toStrictEqual([A, A]);
  },
);

test('should not search a wallet again by itself that failed before it was locked', async () => {
  await loadBoth('true');
  await failLast();
  await settle(() => searches[1].resolve(complete));
  nativeModule.lockWallet.mockResolvedValue(null);
  await press('lockWallet-button');
  await pass(A);
  expect(searched()).toStrictEqual([A, B]);

  // After an unlock it is searched, with a retry of its own.
  nativeModule.unlockWallet.mockResolvedValue(true);
  await open('walletDetail');
  await press('unlockWallet-button');
  await failLast();
  await pass(A);
  expect(searched()).toStrictEqual([A, B, A, A]);
});

test('should allow another retry after a search the user asked for', async () => {
  await loadBoth('true');
  await failLast();
  await settle(() => searches[1].resolve(complete));
  await pass(A);
  await failLast();

  await open('postQuantumAddresses');
  await press('discoverPostQuantumAddresses-button');
  await failLast();
  expect(searches).toHaveLength(4);
  await pass(A);
  expect(searches).toHaveLength(5);
  await failLast();
  await pass(A);
  expect(searches).toHaveLength(5);
});

test('should not retry a search that failed after the user stopped it', async () => {
  await loadBoth('true');
  await open('postQuantumAddresses');
  await press('discoverPostQuantumAddresses-stop-button');
  await settle(() => searches[0].reject(new Error('no keys')));
  await settle(() => searches[1].resolve(complete));

  await pass(A);
  expect(searched()).toStrictEqual([A, B]);
});

test('should lock only once the running search returned, and not start it again', async () => {
  await loadBoth('true');
  nativeModule.lockWallet.mockResolvedValue(null);
  await press('lockWallet-button');

  expect(stops()).toStrictEqual([searches[0].id]);
  expect(nativeModule.lockWallet.mock.calls).toStrictEqual([['m', A]]);
  expect(
    nativeModule.stopPostQuantumDiscovery.mock.invocationCallOrder[0],
  ).toBeLessThan(nativeModule.lockWallet.mock.invocationCallOrder[0]);
  expect(text('lockWallet-status')).toBe('running');

  await changeState('background');
  await settle(() => searches[0].reject(new Error('a balance pass failed')));
  expect(text('lockWallet-status')).toBe('ok');
  await changeState('active');
  await pass(A);
  await settle(() => searches[1].resolve(complete));
  expect(searched()).toStrictEqual([A, B]);
});

test('should end a search that waits for its turn at a lock, without a native call', async () => {
  await loadBoth('true');
  nativeModule.lockWallet.mockResolvedValue(null);
  await type('session-walletId-input', B);
  await press('lockWallet-button');

  // A's search is not B's: it goes on, and the lock does not wait for it.
  expect(text('lockWallet-status')).toBe('ok');
  expect(stops()).toStrictEqual([]);
  await open('postQuantumAddresses');
  expect(text('postQuantum-search-status')).toBe('Not complete');
  await settle(() => searches[0].resolve(complete));
  expect(searched()).toStrictEqual([A]);

  nativeModule.unlockWallet.mockResolvedValue(true);
  await open('walletDetail');
  await press('unlockWallet-button');
  expect(searched()).toStrictEqual([A, B]);
  expect(stops()).toStrictEqual([]);
  await settle(() => searches[1].resolve(complete));
  expect(text('postQuantum-search-status')).toBe('Complete');
});

test('should end a search held back in the background at a lock', async () => {
  await loadBoth('true');
  nativeModule.lockWallet.mockResolvedValue(null);
  await settle(() => searches[0].resolve(complete));
  await settle(() => searches[1].resolve(complete));
  await changeState('background');
  await open('postQuantumAddresses');
  await press('discoverPostQuantumAddresses-button');
  expect(text('inflight-status')).toBe('in flight: 1');
  await open('wallet');
  await press('lockWallet-button');
  expect(text('lockWallet-status')).toBe('ok');
  // It does not wait for the app to be active again.
  expect(text('inflight-status')).toBe('in flight: 0');

  await changeState('active');
  expect(searches).toHaveLength(2);
});

test('should search after unlockWallet only when it gave true', async () => {
  await loadBoth('true');
  await settle(() => searches[0].resolve(complete));
  await settle(() => searches[1].resolve(complete));
  await open('walletDetail');
  nativeModule.unlockWallet.mockResolvedValueOnce(false);
  await press('unlockWallet-button');
  expect(searches).toHaveLength(2);

  nativeModule.unlockWallet.mockResolvedValueOnce(true);
  await press('unlockWallet-button');
  expect(searched()).toStrictEqual([A, B, A]);
});

test.each([true, false])(
  'should search after the DashPay unlock only when it gave true: %s',
  async unlocked => {
    await loadBoth('true');
    await settle(() => searches[0].resolve(complete));
    await settle(() => searches[1].resolve(complete));
    nativeModule.walletUnlockStatus.mockResolvedValue({
      pendingAccountBuilds: 1,
      seedMismatch: false,
      draining: false,
    });
    nativeModule.unlockWallet.mockResolvedValue(unlocked);
    await press('tab-dashpay');
    await press('dashpayStatus-read-button');
    await press('dashpayStatus-unlock-button');

    expect(nativeModule.unlockWallet).toHaveBeenCalledTimes(1);
    expect(searched()).toStrictEqual(unlocked ? [A, B, A] : [A, B]);
  },
);

test('should forget the searches of a manager that was closed', async () => {
  await loadBoth('true');
  nativeModule.closeManager.mockResolvedValue(null);

  await press('closeManager-button');
  await settle(() => searches[0].resolve(stopped));

  await open('postQuantumAddresses');
  expect(text('postQuantum-search-status')).toBe('Not run yet');
});

const ended = (
  end: PostQuantumDiscoveryEnd,
  showsEveryCredit: boolean,
): { kind: 'ended'; discovery: PostQuantumDiscovery } => ({
  kind: 'ended',
  discovery: {
    end,
    derived: '0',
    passes: 0,
    showsEveryCredit,
    isComplete: end === 'complete',
  },
});

test.each<PostQuantumDiscoveryEnd>([
  'notEnded',
  'complete',
  'networkWithoutAddressType',
  'unresolved',
  'passLimit',
  'stopped',
  'syncClosed',
])(
  'should warn after the end %s only without the word that every credit shows',
  end => {
    expect(searchWarning(ended(end, true))).toBeNull();
    expect(searchWarning(ended(end, false))).toContain(
      'may be missing credits',
    );
    expect(searchNote(ended(end, false))).toBeNull();
  },
);

test('should show a plain note on a network without the address type', () => {
  const last = ended('networkWithoutAddressType', true);

  expect(searchStatus(last)).toBe('Nothing to find yet');
  expect(searchNote(last)).toBe(
    'This network does not have post-quantum addresses yet.',
  );
  expect(searchNote(ended('complete', true))).toBeNull();
});
