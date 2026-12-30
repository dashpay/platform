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
import { nativeModule, resetNativeModule } from '../jest/nativeDashSdkMock';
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
  await renderApp();
});

afterEach(unmountApp);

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

test('should delete a wallet only once no search runs, and search the others again', async () => {
  await loadBoth('true');
  nativeModule.deleteWallet.mockResolvedValue(null);

  // The session holds A, the first id loaded; B waits for its turn.
  await press('deleteWallet-button');
  expect(stops()).toStrictEqual([searches[0].id]);
  expect(nativeModule.deleteWallet).not.toHaveBeenCalled();

  await settle(() => searches[0].resolve(stopped));
  // B's own search starts already stopped, and ends at once in Rust.
  expect(stops()).toStrictEqual([searches[0].id, searches[1].id]);
  expect(nativeModule.deleteWallet).not.toHaveBeenCalled();
  await settle(() => searches[1].resolve(stopped));

  expect(nativeModule.deleteWallet.mock.calls).toStrictEqual([['m', A]]);
  expect(searched()).toStrictEqual([A, B, B]);
  await open('postQuantumAddresses');
  expect(text('postQuantum-search-status')).toBe('Not run yet');
});

test('should search again after a deletion that was refused', async () => {
  await loadBoth('true');
  nativeModule.deleteWallet.mockRejectedValue(new Error('refused'));

  await press('deleteWallet-button');
  await settle(() => searches[0].resolve(stopped));
  await settle(() => searches[1].resolve(stopped));

  expect(text('deleteWallet-status')).toBe('error');
  expect(searched()).toStrictEqual([A, B, A]);
});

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
