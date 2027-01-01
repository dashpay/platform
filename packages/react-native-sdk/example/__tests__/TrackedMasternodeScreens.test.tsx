/**
 * The tracked masternode screens: finding a masternode and following it,
 * the masternode's own screen, its withdrawal with a typed key, and the
 * screen of the raw calls. What is checked is what the screens decide by
 * themselves: which calls a flow makes and with what, where the search text
 * and the key are kept and when they are dropped, which failure holds the
 * withdrawal form and what releases it, and what a change of manager does.
 *
 * @format
 */

import { NATIVE_ERROR_CODE } from '@dashevo/react-native-sdk';
import {
  allByTestId,
  appRoot,
  inputValue,
  isShown,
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
  nativeCalls,
  nativeModule,
  resetNativeModule,
} from '../jest/nativeDashSdkMock';
import { RESULTS } from '../jest/results/sync';
import { textContent } from '../jest/textContent';
import { MASK } from '../src/masking';
import { base58OfHex } from '../src/screens/identities/format';
import { TrackedMasternodeDetailScreen } from '../src/screens/sync/TrackedMasternodeDetailScreen';
import {
  RELEASE_DIALOG_TEXT,
  RELEASE_DIALOG_TITLE,
  newWithdrawalAttempt,
  RELEASE_LABEL,
  UNCONFIRMED_NOTE,
  withdrawalHoldKey,
  withdrawalHolds,
} from '../src/screens/sync/trackedMasternodeLogic';

/** 32 bytes, 01 to 20: the wire order a record carries. */
const WIRE = Array.from({ length: 32 }, (_, index) =>
  (index + 1).toString(16).padStart(2, '0'),
).join('');
const DISPLAY = (WIRE.match(/../g) ?? []).reverse().join('');
const SHORT = '201f1e…030201';
const IDENTITY_ID = base58OfHex(DISPLAY);

/** Stands in for a private key: these screens only pass it on. */
const KEY = 'typed-key-text-not-a-real-key';
const BALANCE = '2500000000';

const [walletNode] = RESULTS.masternodes as Record<string, unknown>[];

function tracked(overrides: Record<string, unknown> = {}) {
  return {
    ...walletNode,
    proTxHash: WIRE,
    source: 'tracked',
    label: 'mine',
    ...overrides,
  };
}

function match(overrides: Record<string, unknown> = {}) {
  return {
    proTxHash: WIRE,
    serviceAddress: '192.0.2.7:19999',
    platformHTTPPort: 1443,
    operatorPublicKey: '9a'.repeat(48),
    votingKeyId: '34'.repeat(20),
    platformNodeId: 'bc'.repeat(20),
    isValid: true,
    isEvonode: true,
    matchedBy: 'serviceAddress',
    matchedKeys: [],
    inWalletId: null,
    alreadyTracked: false,
    ...overrides,
  };
}

function located(matches: unknown[], overrides: Record<string, unknown> = {}) {
  return {
    matches,
    platformLookup: 'notNeeded',
    platformError: null,
    ...overrides,
  };
}

/** A rejection of the native module, as it reaches the package. */
function rejection(fields: {
  code?: number | null;
  delivery?: string | null;
  message: string;
  platformRefusal?: boolean;
  consensusCode?: number | null;
}) {
  return Object.assign(new Error(fields.message), {
    code: NATIVE_ERROR_CODE,
    userInfo: {
      domain: 'wallet',
      code: fields.code ?? 2,
      consensusCode: fields.consensusCode ?? null,
      consensusKind: null,
      delivery: fields.delivery ?? null,
      heldAssetLock: null,
      retryable: false,
      platformRefusal: fields.platformRefusal ?? false,
      message: fields.message,
      batchIntent: null,
      batchMayStillExecute: null,
    },
  });
}

/** A native call that settles when the test says so. */
function deferred(call: string) {
  let resolve: (value: unknown) => void = () => undefined;
  let reject: (error: unknown) => void = () => undefined;
  nativeModule[call].mockImplementationOnce(
    () =>
      new Promise((res, rej) => {
        resolve = res;
        reject = rej;
      }),
  );
  return {
    resolve: (value: unknown) => settle(() => resolve(value)),
    reject: (error: unknown) => settle(() => reject(error)),
  };
}

const shown = (testID: string) => shownTestIds().has(testID);

/**
 * Whether the shown button `testID` takes a press: it is rendered, shown and
 * not off. The harness's `press` calls a button's handler whatever its
 * state, so a test that says a button is off reads it here.
 */
function enabled(testID: string): boolean {
  const buttons = allByTestId(testID).filter(
    node => isShown(node) && node.props.accessibilityState !== undefined,
  );
  return (
    buttons.length > 0 &&
    buttons.every(node => node.props.accessibilityState.disabled !== true)
  );
}

/** Whether the shown option `testID` of a choice is the one chosen. */
function chosen(testID: string): boolean {
  return allByTestId(testID).some(
    node => isShown(node) && node.props.accessibilityState?.selected === true,
  );
}

/**
 * Every text the app renders and every value a native field holds, to look
 * for a secret in. Host elements only: a masked field's own component is
 * given the value, and hands the native field bullets.
 */
function everythingShown(): string {
  const values = appRoot()
    .findAll(
      node =>
        typeof node.type === 'string' && typeof node.props.value === 'string',
    )
    .map(node => node.props.value as string);
  return [textContent(appRoot()), ...values].join('\n');
}

/** The roles the SDK says can sign a withdrawal: the owner key and the payout address key. */
function mockCapabilities() {
  nativeModule.masternodeCapabilities.mockImplementation(
    async (roles: string[]) => ({
      canWithdraw: roles.includes('owner') || roles.includes('ownerPayout'),
      canVote: roles.includes('voting'),
      canUpdateService: roles.includes('operator'),
      identifiesPlatformNode: roles.includes('platformNode'),
    }),
  );
}

/** Opens the tracked evonode's screen with a balance read. */
async function openDetail(
  record = tracked(),
  balance: string | null = BALANCE,
) {
  nativeModule.trackedMasternodes.mockResolvedValue([record]);
  nativeModule.refreshTrackedMasternode.mockResolvedValue(record);
  nativeModule.getIdentityBalance.mockResolvedValue(balance);
  mockCapabilities();
  await open('trackedMasternodeDetail', { proTxHash: WIRE });
}

/** Opens the withdrawal form and types a key. */
async function openFormWithKey(key = KEY) {
  await press('trackedMasternode.withdrawButton');
  await type('trackedMasternode.withdraw.keyField', key);
}

beforeEach(async () => {
  resetNativeModule();
  // The SDK's answer at 144 duffs per byte.
  nativeModule.withdrawalPayout.mockImplementation(
    async (_manager: string, amount: string) => ({
      coreFee: '27360000',
      payout: String(Math.max(Number(amount) - 27_360_000, 0)),
      minimum: '28360000',
    }),
  );
  withdrawalHolds.reset();
  await renderApp();
});

afterEach(unmountApp);

describe('with no manager', () => {
  test('should call nothing on any of the three screens, and say why', async () => {
    await open('trackedMasternodes');
    expect(text('trackedMasternodes.noManager')).toContain('Open a manager');
    expect(shown('trackedMasternodes.empty')).toBe(true);
    expect(enabled('trackedMasternodes.searchButton')).toBe(false);

    await open('trackedMasternodeDetail', { proTxHash: WIRE });
    expect(shown('trackedMasternode.noManager')).toBe(true);

    await open('trackedMasternodeCalls');
    expect(nativeCalls()).toStrictEqual({});
  });
});

describe('the tracked list', () => {
  beforeEach(async () => {
    await type('session-managerId-input', 'm');
  });

  test('should open from the Identities screen, and read the list and whether it is kept each time it is shown', async () => {
    nativeModule.trackedMasternodes.mockResolvedValue([]);
    nativeModule.trackedMasternodesAreDurable.mockResolvedValue(true);
    await open('identities');
    await press('identities.trackedMasternodes');

    expect(shown('screen-trackedMasternodes')).toBe(true);
    expect(text('header-title')).toBe('Tracked Masternodes');
    expect(text('trackedMasternodes.empty')).toBe(
      'No tracked masternodes. Find one above to follow it.',
    );
    expect(nativeCalls()).toStrictEqual({
      trackedMasternodes: [['m']],
      trackedMasternodesAreDurable: [['m']],
    });

    // Hidden under another tab and shown again: read again.
    await press('tab-sync');
    await press('tab-identities');
    expect(nativeCalls().trackedMasternodes).toHaveLength(2);
  });

  test('should warn that the set ends with the app when the manager does not keep it', async () => {
    nativeModule.trackedMasternodesAreDurable.mockResolvedValue(false);
    await open('trackedMasternodes');

    expect(textContent(appRoot())).toContain(
      'Tracked masternodes are forgotten when the app closes.',
    );
  });

  test('should keep the search text masked, send it once with the Platform lookup off, and drop it once a result is back', async () => {
    const search = deferred('locateMasternode');
    await open('trackedMasternodes');
    expect(
      pressable('trackedMasternodes.searchPlatformToggle').props
        .accessibilityState.checked,
    ).toBe(false);

    await type('trackedMasternodes.searchField', KEY);
    expect(inputValue('trackedMasternodes.searchField')).toBe(
      MASK.repeat(KEY.length),
    );
    await press('trackedMasternodes.searchButton');

    expect(nativeCalls().locateMasternode).toStrictEqual([['m', KEY, false]]);
    // While it runs: no second search, and the field takes no edit.
    expect(enabled('trackedMasternodes.searchButton')).toBe(false);
    await type('trackedMasternodes.searchField', 'other');
    expect(inputValue('trackedMasternodes.searchField')).toBe(
      MASK.repeat(KEY.length),
    );
    expect(everythingShown()).not.toContain(KEY);

    await search.resolve(
      located([match({ matchedBy: 'key', matchedKeys: ['owner', 'voting'] })]),
    );

    expect(inputValue('trackedMasternodes.searchField')).toBe('');
    expect(text(`trackedMasternodes.matchKeyRoles.${SHORT}`)).toBe(
      'Key role: Owner, Voting',
    );
    expect(enabled(`trackedMasternodes.track.${SHORT}`)).toBe(true);
    expect(everythingShown()).not.toContain(KEY);
  });

  test('should keep the text after a refused search, to be corrected, and show the SDK reason', async () => {
    nativeModule.locateMasternode.mockRejectedValue(
      rejection({
        code: 46,
        message:
          'the masternode list is not available yet: Masternode list sync has not caught up',
      }),
    );
    await open('trackedMasternodes');
    await type('trackedMasternodes.searchField', 'abc');
    await press('trackedMasternodes.searchButton');

    expect(text('trackedMasternodes.searchError')).toBe(
      'the masternode list is not available yet: Masternode list sync has not caught up',
    );
    expect(inputValue('trackedMasternodes.searchField')).toBe(MASK.repeat(3));
    expect(shown('trackedMasternodes.noMatches')).toBe(false);
  });

  test('should ask Platform only when the lookup is switched on, and say when it failed or was needed', async () => {
    await open('trackedMasternodes');

    nativeModule.locateMasternode.mockResolvedValueOnce(
      located([], { platformLookup: 'notRequested' }),
    );
    await type('trackedMasternodes.searchField', KEY);
    await press('trackedMasternodes.searchButton');
    expect(text('trackedMasternodes.noMatches')).toBe(
      'No masternode on the current list matches.',
    );
    expect(textContent(appRoot())).toContain(
      'Owner and payout keys are found only with the Platform lookup on.',
    );

    nativeModule.locateMasternode.mockResolvedValueOnce(
      located([match()], {
        platformLookup: 'unavailable',
        platformError: 'no available addresses',
      }),
    );
    await press('trackedMasternodes.searchPlatformToggle');
    await type('trackedMasternodes.searchField', KEY);
    await press('trackedMasternodes.searchButton');

    expect(nativeCalls().locateMasternode).toStrictEqual([
      ['m', KEY, false],
      ['m', KEY, true],
    ]);
    expect(text('trackedMasternodes.platformLookupError')).toBe(
      'The Platform lookup failed, so owner and payout keys were not checked. no available addresses',
    );
    expect(shown('trackedMasternodes.noMatches')).toBe(false);
  });

  test('should track a match with the label typed, then read it as tracked from the list', async () => {
    nativeModule.locateMasternode.mockResolvedValue(located([match()]));
    nativeModule.trackedMasternodes.mockResolvedValue([]);
    await open('trackedMasternodes');
    await type('trackedMasternodes.searchField', '192.0.2.7');
    await press('trackedMasternodes.searchButton');

    await type('trackedMasternodes.labelField', 'mine');
    nativeModule.trackMasternode.mockResolvedValue(tracked());
    nativeModule.trackedMasternodes.mockResolvedValue([tracked()]);
    await press(`trackedMasternodes.track.${SHORT}`);

    expect(nativeCalls().trackMasternode).toStrictEqual([['m', WIRE, 'mine']]);
    expect(text(`trackedMasternodes.matchNote.${SHORT}`)).toBe(
      'Already tracked',
    );
    expect(shown(`trackedMasternodes.track.${SHORT}`)).toBe(false);
    // No match is left to label.
    expect(shown('trackedMasternodes.labelField')).toBe(false);
    expect(text(`trackedMasternodes.row.${SHORT}`)).toContain('mine');
    expect(text(`trackedMasternodes.row.${SHORT}`)).toContain('Evonode');
    expect(text(`trackedMasternodes.row.${SHORT}`)).toContain(SHORT);
    expect(shown('trackedMasternodes.empty')).toBe(false);
  });

  test("should show a refused track and offer no track for a wallet's own masternode", async () => {
    nativeModule.locateMasternode.mockResolvedValue(
      located([
        match(),
        match({ proTxHash: 'aa'.repeat(32), inWalletId: 'ab'.repeat(32) }),
      ]),
    );
    await open('trackedMasternodes');
    await type('trackedMasternodes.searchField', '192.0.2.7');
    await press('trackedMasternodes.searchButton');

    expect(text('trackedMasternodes.matchNote.aaaaaa…aaaaaa')).toBe(
      'Already in a wallet',
    );
    expect(shown('trackedMasternodes.track.aaaaaa…aaaaaa')).toBe(false);

    nativeModule.trackMasternode.mockRejectedValue(
      rejection({ message: 'already tracked' }),
    );
    await press(`trackedMasternodes.track.${SHORT}`);
    expect(text('trackedMasternodes.trackError')).toBe('already tracked');
  });

  test('should drop the search text when the screen is no longer the one shown', async () => {
    await open('trackedMasternodes');
    await type('trackedMasternodes.searchField', KEY);

    await press('tab-sync');
    await press('tab-identities');
    expect(inputValue('trackedMasternodes.searchField')).toBe('');

    await type('trackedMasternodes.searchField', KEY);
    await open('trackedMasternodeCalls');
    await press('back-button');
    expect(inputValue('trackedMasternodes.searchField')).toBe('');
    expect(everythingShown()).not.toContain(KEY);
  });

  test('should start over for another manager and drop the answer of a search made for the first', async () => {
    nativeModule.trackedMasternodes.mockImplementation(async (id: string) =>
      id === 'm' ? [tracked()] : [],
    );
    await open('trackedMasternodes');
    expect(shown(`trackedMasternodes.row.${SHORT}`)).toBe(true);
    const search = deferred('locateMasternode');
    await type('trackedMasternodes.searchField', KEY);
    await press('trackedMasternodes.searchButton');

    await type('session-managerId-input', 'm2');

    // The other manager's list, an empty field and no search running.
    expect(shown(`trackedMasternodes.row.${SHORT}`)).toBe(false);
    expect(shown('trackedMasternodes.empty')).toBe(true);
    expect(inputValue('trackedMasternodes.searchField')).toBe('');

    await search.resolve(located([match()]));
    expect(shown(`trackedMasternodes.track.${SHORT}`)).toBe(false);
    expect(shown('trackedMasternodes.noMatches')).toBe(false);
    expect(everythingShown()).not.toContain(KEY);
  });

  test('should not put an earlier list read that returns late over a later one', async () => {
    const first = deferred('trackedMasternodes');
    nativeModule.trackedMasternodes.mockResolvedValue([tracked()]);
    await open('trackedMasternodes');
    // The first read has not answered: nothing is listed yet.
    expect(shown(`trackedMasternodes.row.${SHORT}`)).toBe(false);

    // Shown again: a second read, which answers at once.
    await press('tab-sync');
    await press('tab-identities');
    expect(nativeCalls().trackedMasternodes).toHaveLength(2);
    expect(shown(`trackedMasternodes.row.${SHORT}`)).toBe(true);

    // The first read answers now, with the older (empty) list.
    await first.resolve([]);
    expect(shown(`trackedMasternodes.row.${SHORT}`)).toBe(true);
    expect(shown('trackedMasternodes.empty')).toBe(false);
  });

  test('should not show the error of an earlier list read over a later list', async () => {
    const first = deferred('trackedMasternodes');
    nativeModule.trackedMasternodes.mockResolvedValue([tracked()]);
    await open('trackedMasternodes');
    await press('tab-sync');
    await press('tab-identities');

    await first.reject(rejection({ message: 'storage is busy' }));

    expect(shown('trackedMasternodes.listError')).toBe(false);
    expect(shown(`trackedMasternodes.row.${SHORT}`)).toBe(true);
  });

  test('should open a row with the proTxHash only', async () => {
    nativeModule.trackedMasternodes.mockResolvedValue([tracked()]);
    await open('trackedMasternodes');
    await press(`trackedMasternodes.row.${SHORT}`);

    expect(shown('screen-trackedMasternodeDetail')).toBe(true);
    expect(
      appRoot().findByType(TrackedMasternodeDetailScreen).props.params,
    ).toStrictEqual({ proTxHash: WIRE });
  });
});

describe("a tracked masternode's screen", () => {
  beforeEach(async () => {
    await type('session-managerId-input', 'm');
  });

  test('should read the record, refresh it once and read the balance of its identity when it opens', async () => {
    await openDetail(tracked({ registrationHeight: 900000 }));

    expect(nativeCalls()).toStrictEqual({
      trackedMasternodes: [['m']],
      refreshTrackedMasternode: [['m', WIRE]],
      getIdentityBalance: [['m', IDENTITY_ID]],
    });
    expect(text('trackedMasternode.status')).toBe('Active');
    expect(text('trackedMasternode.proTxHash')).toBe(DISPLAY);
    expect(text('trackedMasternode.registration')).toBe('Height 900000');
    expect(text('trackedMasternode.balance')).toBe(`${BALANCE} credits`);
    expect(inputValue('trackedMasternode.labelField')).toBe('mine');
    // The record carries a zero collateral id for a self-funded masternode:
    // no collateral is shown.
    expect(textContent(appRoot())).not.toContain('Collateral');

    await press('trackedMasternode.refresh');
    expect(nativeCalls().refreshTrackedMasternode).toHaveLength(2);
  });

  test('should say so when the network does not track the masternode, and refresh nothing', async () => {
    nativeModule.trackedMasternodes.mockResolvedValue([]);
    await open('trackedMasternodeDetail', { proTxHash: WIRE });

    expect(text('trackedMasternode.notTracked')).toBe(
      'This masternode is not tracked on the active network.',
    );
    expect(nativeCalls()).toStrictEqual({ trackedMasternodes: [['m']] });
  });

  test('should keep what a failed refresh learned and show its error', async () => {
    nativeModule.trackedMasternodes
      .mockResolvedValueOnce([tracked({ ownerAddress: null })])
      .mockResolvedValue([tracked({ ownerAddress: 'yOwner' })]);
    nativeModule.refreshTrackedMasternode.mockRejectedValue(
      rejection({ message: 'no registration transaction found' }),
    );
    nativeModule.getIdentityBalance.mockResolvedValue(BALANCE);
    await open('trackedMasternodeDetail', { proTxHash: WIRE });

    expect(text('trackedMasternode.refreshError')).toBe(
      'no registration transaction found',
    );
    expect(text('trackedMasternode.ownerAddress')).toBe('yOwner');
  });

  test('should show no balance and read none for a regular masternode', async () => {
    await openDetail(tracked({ isEvonode: false }));

    expect(shown('trackedMasternode.refreshBalance')).toBe(false);
    expect(shown('trackedMasternode.withdrawButton')).toBe(false);
    expect(nativeCalls().getIdentityBalance).toBeUndefined();
  });

  test('should say an evonode has no Platform identity yet, and offer no withdrawal', async () => {
    await openDetail(tracked(), null);

    expect(text('trackedMasternode.balanceError')).toBe(
      'This masternode has no Platform identity yet.',
    );
    expect(shown('trackedMasternode.withdrawButton')).toBe(false);

    nativeModule.getIdentityBalance.mockRejectedValue(new Error('offline'));
    await press('trackedMasternode.refreshBalance');
    expect(text('trackedMasternode.balanceError')).toContain(
      "Couldn't read the balance. Try Refresh Balance.",
    );
    expect(text('trackedMasternode.balanceError')).toContain('offline');
  });

  test('should rename with the label typed and read the record again', async () => {
    await openDetail();
    expect(enabled('trackedMasternode.rename')).toBe(false);

    await type('trackedMasternode.labelField', 'renamed');
    nativeModule.trackedMasternodes.mockResolvedValue([
      tracked({ label: 'renamed' }),
    ]);
    await press('trackedMasternode.rename');

    expect(nativeCalls().setTrackedMasternodeLabel).toStrictEqual([
      ['m', WIRE, 'renamed'],
    ]);
    expect(inputValue('trackedMasternode.labelField')).toBe('renamed');
    expect(enabled('trackedMasternode.rename')).toBe(false);
  });

  test('should stop tracking only after the confirmation, then go back to the list', async () => {
    nativeModule.trackedMasternodes.mockResolvedValue([tracked()]);
    await open('trackedMasternodes');
    await press(`trackedMasternodes.row.${SHORT}`);

    await press('trackedMasternode.stopTracking');
    expect(textContent(appRoot())).toContain('Stop tracking this masternode?');
    await press('trackedMasternode.stopTracking.cancel');
    expect(nativeCalls().untrackMasternode).toBeUndefined();

    nativeModule.untrackMasternode.mockResolvedValue(true);
    nativeModule.trackedMasternodes.mockResolvedValue([]);
    await press('trackedMasternode.stopTracking');
    await press('trackedMasternode.stopTracking.confirm');

    expect(nativeCalls().untrackMasternode).toStrictEqual([['m', WIRE]]);
    expect(shown('screen-trackedMasternodeDetail')).toBe(false);
    expect(shown('screen-trackedMasternodes')).toBe(true);
    // The list is read again when it is shown again.
    expect(shown('trackedMasternodes.empty')).toBe(true);
  });

  test('should show why a masternode could not be untracked, and stay', async () => {
    await openDetail();
    nativeModule.untrackMasternode.mockRejectedValue(
      rejection({ message: 'storage is busy' }),
    );
    await press('trackedMasternode.stopTracking');
    await press('trackedMasternode.stopTracking.confirm');

    expect(text('trackedMasternode.stopTrackingError')).toBe('storage is busy');
    expect(shown('screen-trackedMasternodeDetail')).toBe(true);
  });

  test('should start over for another manager and show its own record', async () => {
    nativeModule.trackedMasternodes.mockImplementation(async (id: string) =>
      id === 'm' ? [tracked()] : [],
    );
    nativeModule.refreshTrackedMasternode.mockResolvedValue(tracked());
    nativeModule.getIdentityBalance.mockResolvedValue(BALANCE);
    mockCapabilities();
    await open('trackedMasternodeDetail', { proTxHash: WIRE });
    await openFormWithKey();

    await type('session-managerId-input', 'm2');

    expect(shown('trackedMasternode.notTracked')).toBe(true);
    expect(shown('trackedMasternode.withdraw.keyField')).toBe(false);
    expect(everythingShown()).not.toContain(KEY);

    // Back on the first manager: the form is closed and holds no key.
    await type('session-managerId-input', 'm');
    expect(shown('trackedMasternode.withdraw.keyField')).toBe(false);
    await press('trackedMasternode.withdrawButton');
    expect(inputValue('trackedMasternode.withdraw.keyField')).toBe('');
  });
});

describe('a withdrawal with a typed key', () => {
  beforeEach(async () => {
    await type('session-managerId-input', 'm');
  });

  test('should offer the roles the SDK says can withdraw, start from the balance less the headroom, and stay off until a key is typed', async () => {
    await openDetail();
    await press('trackedMasternode.withdrawButton');

    expect(nativeCalls().masternodeCapabilities).toStrictEqual([
      [['owner']],
      [['voting']],
      [['operator']],
      [['platformNode']],
      [['ownerPayout']],
      [['operatorPayout']],
    ]);
    expect(shown('trackedMasternode.withdraw.rolePicker.owner')).toBe(true);
    expect(shown('trackedMasternode.withdraw.rolePicker.ownerPayout')).toBe(
      true,
    );
    for (const role of [
      'voting',
      'operator',
      'platformNode',
      'operatorPayout',
    ]) {
      expect(shown(`trackedMasternode.withdraw.rolePicker.${role}`)).toBe(
        false,
      );
    }
    expect(inputValue('trackedMasternode.withdraw.amountField')).toBe(
      '2000000000',
    );
    expect(enabled('trackedMasternode.withdraw.submit')).toBe(false);

    await type('trackedMasternode.withdraw.keyField', KEY);
    expect(inputValue('trackedMasternode.withdraw.keyField')).toBe(
      MASK.repeat(KEY.length),
    );
    expect(enabled('trackedMasternode.withdraw.submit')).toBe(true);

    // The Core fee and what arrives follow the amount.
    expect(text('trackedMasternode.withdraw.coreFee')).toBe('0.0002736 DASH');
    expect(text('trackedMasternode.withdraw.payout')).toBe('0.0197264 DASH');
    await type('trackedMasternode.withdraw.amountField', '28360000');
    expect(text('trackedMasternode.withdraw.payout')).toBe('0.00001 DASH');
    await type('trackedMasternode.withdraw.amountField', '27000000');
    expect(shown('trackedMasternode.withdraw.payout')).toBe(false);
    expect(text('trackedMasternode.withdraw.payoutProblem')).toBe(
      'The smallest withdrawal is 0.0002836 DASH. It includes the Core fee of 0.0002736 DASH.',
    );

    // Above the balance, zero and text that is no amount keep it off.
    for (const amount of ['2500000001', '0', '1.5', '']) {
      await type('trackedMasternode.withdraw.amountField', amount);
      expect(enabled('trackedMasternode.withdraw.submit')).toBe(false);
    }
  });

  test('should check the key text, then withdraw with the owner key and no destination, and show the balance returned', async () => {
    await openDetail();
    await openFormWithKey();
    // The owner key pays the registered payout address: no destination field.
    expect(shown('trackedMasternode.withdraw.destinationField')).toBe(false);
    expect(text('trackedMasternode.withdraw.payoutAddress')).toBe('yPayout');

    nativeModule.verifyMasternodeKey.mockResolvedValue('matches');
    nativeModule.trackedMasternodeWithdraw.mockResolvedValue('500000000');
    await press('trackedMasternode.withdraw.submit');

    expect(nativeCalls().verifyMasternodeKey).toStrictEqual([
      ['m', WIRE, 'owner', KEY],
    ]);
    expect(nativeCalls().trackedMasternodeWithdraw).toStrictEqual([
      [
        'm',
        {
          proTxHash: WIRE,
          amountCredits: '2000000000',
          role: 'owner',
          key: KEY,
        },
      ],
    ]);
    expect(text('trackedMasternode.withdraw.result')).toBe(
      'Withdrawal submitted. Withdrawn: 0.02 DASH. Core fee: 0.0002736 DASH. ' +
        'Arrives at the address: 0.0197264 DASH. New balance: 0.005 DASH',
    );
    expect(text('trackedMasternode.balance')).toBe('500000000 credits');
    // The form is closed, nothing is held and the key is gone.
    expect(shown('trackedMasternode.withdraw.keyField')).toBe(false);
    expect(shown('trackedMasternode.withdraw.lastError')).toBe(false);
    expect(
      withdrawalHolds.get(withdrawalHoldKey('m', {}, WIRE)),
    ).toBeUndefined();
    expect(everythingShown()).not.toContain(KEY);
    // The balance was set from the answer, not read again.
    expect(nativeCalls().getIdentityBalance).toHaveLength(1);

    await press('trackedMasternode.withdrawButton');
    expect(inputValue('trackedMasternode.withdraw.keyField')).toBe('');
  });

  test('should send a destination only with the payout address key, trimmed, and none when it is empty', async () => {
    await openDetail();
    await openFormWithKey();
    nativeModule.trackedMasternodeWithdraw.mockResolvedValue(BALANCE);

    expect(chosen('trackedMasternode.withdraw.rolePicker.owner')).toBe(true);
    await press('trackedMasternode.withdraw.rolePicker.ownerPayout');
    expect(chosen('trackedMasternode.withdraw.rolePicker.owner')).toBe(false);
    expect(chosen('trackedMasternode.withdraw.rolePicker.ownerPayout')).toBe(
      true,
    );
    await type('trackedMasternode.withdraw.destinationField', '  yChosen ');
    await press('trackedMasternode.withdraw.submit');

    await openFormWithKey();
    await press('trackedMasternode.withdraw.rolePicker.ownerPayout');
    await press('trackedMasternode.withdraw.submit');

    // A destination typed for the payout key is not sent with the owner key.
    await openFormWithKey();
    await press('trackedMasternode.withdraw.rolePicker.ownerPayout');
    await type('trackedMasternode.withdraw.destinationField', 'yChosen');
    await press('trackedMasternode.withdraw.rolePicker.owner');
    await press('trackedMasternode.withdraw.submit');

    const sent = nativeCalls().trackedMasternodeWithdraw.map(
      ([, args]) => args,
    );
    expect(sent).toStrictEqual([
      {
        proTxHash: WIRE,
        amountCredits: '2000000000',
        role: 'ownerPayout',
        key: KEY,
        destinationAddress: 'yChosen',
      },
      {
        proTxHash: WIRE,
        amountCredits: '2000000000',
        role: 'ownerPayout',
        key: KEY,
      },
      { proTxHash: WIRE, amountCredits: '2000000000', role: 'owner', key: KEY },
    ]);
  });

  test('should send nothing and hold nothing when the key check throws, and say nothing was sent', async () => {
    await openDetail();
    await openFormWithKey('not a key');
    nativeModule.verifyMasternodeKey.mockRejectedValue(
      rejection({ message: 'the text is not a private key' }),
    );
    await press('trackedMasternode.withdraw.submit');

    expect(text('trackedMasternode.withdraw.error')).toBe(
      'Nothing was sent. the text is not a private key',
    );
    expect(nativeCalls().trackedMasternodeWithdraw).toBeUndefined();
    expect(
      withdrawalHolds.get(withdrawalHoldKey('m', {}, WIRE)),
    ).toBeUndefined();
    expect(shown('trackedMasternode.withdraw.release')).toBe(false);
    // The key is cleared after the attempt; the right key can be sent at once.
    expect(inputValue('trackedMasternode.withdraw.keyField')).toBe('');
    nativeModule.verifyMasternodeKey.mockResolvedValue('matches');
    nativeModule.trackedMasternodeWithdraw.mockResolvedValue('1');
    await type('trackedMasternode.withdraw.keyField', KEY);
    await press('trackedMasternode.withdraw.submit');
    expect(nativeCalls().trackedMasternodeWithdraw).toHaveLength(1);
  });

  test.each(['doesNotMatch', 'unverifiable'])(
    "should not use the key check's verdict (%s): the withdraw call decides",
    async verdict => {
      await openDetail();
      await openFormWithKey();
      nativeModule.verifyMasternodeKey.mockResolvedValue(verdict);
      nativeModule.trackedMasternodeWithdraw.mockRejectedValue(
        rejection({
          delivery: 'notSent',
          message: "the key does not match the masternode's owner key",
        }),
      );
      await press('trackedMasternode.withdraw.submit');

      expect(nativeCalls().trackedMasternodeWithdraw).toHaveLength(1);
      // Refused as not sent: an ordinary error, nothing held.
      expect(text('trackedMasternode.withdraw.error')).toBe(
        "the key does not match the masternode's owner key",
      );
      expect(text('trackedMasternode.withdraw.error')).not.toContain(
        'may have gone through',
      );
      expect(shown('trackedMasternode.withdraw.release')).toBe(false);
      expect(inputValue('trackedMasternode.withdraw.keyField')).toBe('');
      await type('trackedMasternode.withdraw.keyField', KEY);
      expect(enabled('trackedMasternode.withdraw.submit')).toBe(true);
    },
  );

  test.each([
    [
      'the unconfirmed error',
      rejection({ code: 42, delivery: 'maybeSent', message: 'timed out' }),
    ],
    [
      'a failure classed as possibly sent',
      rejection({ code: 99, delivery: 'maybeSent', message: 'timed out' }),
    ],
    [
      'a failure with no class',
      rejection({ code: 99, delivery: null, message: 'timed out' }),
    ],
    ['an error that is not the SDK one', new Error('timed out')],
  ])('should hold the form after %s', async (_name, failure) => {
    await openDetail();
    await openFormWithKey();
    nativeModule.verifyMasternodeKey.mockResolvedValue('matches');
    nativeModule.trackedMasternodeWithdraw.mockRejectedValue(failure);
    await press('trackedMasternode.withdraw.submit');

    expect(text('trackedMasternode.withdraw.error')).toBe(
      `${UNCONFIRMED_NOTE}\n\ntimed out`,
    );
    expect(shown('trackedMasternode.withdraw.release')).toBe(true);
    // Held: no second withdrawal, whatever is typed.
    expect(inputValue('trackedMasternode.withdraw.keyField')).toBe('');
    await type('trackedMasternode.withdraw.keyField', KEY);
    expect(enabled('trackedMasternode.withdraw.submit')).toBe(false);
    expect(nativeCalls().trackedMasternodeWithdraw).toHaveLength(1);
  });

  test("should say Platform refused it in place of 'may have gone through', and hold the same way", async () => {
    await openDetail();
    await openFormWithKey();
    nativeModule.trackedMasternodeWithdraw.mockRejectedValue(
      rejection({
        code: 42,
        delivery: 'maybeSent',
        platformRefusal: true,
        consensusCode: 40500,
        message: 'rejected',
      }),
    );
    await press('trackedMasternode.withdraw.submit');

    expect(text('trackedMasternode.withdraw.error')).toContain(
      'Platform refused this (consensus error code 40500). Check before trying again.',
    );
    expect(text('trackedMasternode.withdraw.error')).not.toContain(
      'may have gone through',
    );
    expect(shown('trackedMasternode.withdraw.release')).toBe(true);
  });

  test('should never release a held withdrawal from a balance read: the read only informs', async () => {
    await openDetail();
    await openFormWithKey();
    nativeModule.trackedMasternodeWithdraw.mockRejectedValue(
      rejection({ code: 42, delivery: 'maybeSent', message: 'timed out' }),
    );
    await press('trackedMasternode.withdraw.submit');
    expect(text('trackedMasternode.withdraw.heldBalances')).toBe(
      'Balance when submitted: 0.025 DASH.',
    );

    await press('trackedMasternode.withdraw.cancel');
    // Under the balance too, once the form is closed.
    expect(text('trackedMasternode.withdraw.lastError')).toBe(
      `${UNCONFIRMED_NOTE}\n\ntimed out`,
    );

    // The balance went down by the amount, stayed, or went up: still held.
    for (const [balance, dash] of [
      ['500000000', '0.005 DASH'],
      [BALANCE, '0.025 DASH'],
      ['9900000000', '0.099 DASH'],
    ]) {
      nativeModule.getIdentityBalance.mockResolvedValue(balance);
      await press('trackedMasternode.refreshBalance');
      expect(text('trackedMasternode.balance')).toBe(`${balance} credits`);
      expect(text('trackedMasternode.withdraw.heldBalances')).toBe(
        `Balance when submitted: 0.025 DASH. Balance now: ${dash}.`,
      );
      expect(shown('trackedMasternode.withdraw.release')).toBe(true);
      expect(shown('trackedMasternode.withdraw.lastError')).toBe(true);
    }

    await press('trackedMasternode.withdrawButton');
    await type('trackedMasternode.withdraw.keyField', KEY);
    expect(enabled('trackedMasternode.withdraw.submit')).toBe(false);
    expect(nativeCalls().trackedMasternodeWithdraw).toHaveLength(1);
  });

  test('should release a held withdrawal only through the confirmation, and send nothing by it', async () => {
    await openDetail();
    await openFormWithKey();
    nativeModule.trackedMasternodeWithdraw.mockRejectedValueOnce(
      rejection({ code: 42, delivery: 'maybeSent', message: 'timed out' }),
    );
    await press('trackedMasternode.withdraw.submit');
    expect(text('trackedMasternode.withdraw.release')).toBe(RELEASE_LABEL);

    await press('trackedMasternode.withdraw.release');
    expect(textContent(appRoot())).toContain(RELEASE_DIALOG_TITLE);
    expect(textContent(appRoot())).toContain(RELEASE_DIALOG_TEXT);
    await press('trackedMasternode.withdraw.release.cancel');
    await type('trackedMasternode.withdraw.keyField', KEY);
    expect(enabled('trackedMasternode.withdraw.submit')).toBe(false);

    const callsBefore = JSON.stringify(nativeCalls());
    await press('trackedMasternode.withdraw.release');
    await press('trackedMasternode.withdraw.release.confirm');

    expect(JSON.stringify(nativeCalls())).toBe(callsBefore);
    expect(shown('trackedMasternode.withdraw.error')).toBe(false);
    expect(shown('trackedMasternode.withdraw.release')).toBe(false);
    expect(shown('trackedMasternode.withdraw.heldBalances')).toBe(false);
    expect(enabled('trackedMasternode.withdraw.submit')).toBe(true);

    nativeModule.trackedMasternodeWithdraw.mockResolvedValue('1');
    await press('trackedMasternode.withdraw.submit');
    expect(nativeCalls().trackedMasternodeWithdraw).toHaveLength(2);
  });

  test('should keep the hold when the screen is closed and opened again, and when the form is', async () => {
    await openDetail();
    await openFormWithKey();
    nativeModule.trackedMasternodeWithdraw.mockRejectedValue(
      rejection({ code: 42, delivery: 'maybeSent', message: 'timed out' }),
    );
    await press('trackedMasternode.withdraw.submit');

    await press('back-button');
    expect(allByTestId('screen-trackedMasternodeDetail')).toHaveLength(0);
    await openDetail();

    expect(text('trackedMasternode.withdraw.lastError')).toBe(
      `${UNCONFIRMED_NOTE}\n\ntimed out`,
    );
    await openFormWithKey();
    expect(text('trackedMasternode.withdraw.error')).toBe(
      `${UNCONFIRMED_NOTE}\n\ntimed out`,
    );
    expect(enabled('trackedMasternode.withdraw.submit')).toBe(false);
  });

  test('should send one withdrawal when the submit handler runs twice before anything renders', async () => {
    await openDetail();
    await openFormWithKey();
    nativeModule.verifyMasternodeKey.mockResolvedValue('matches');
    nativeModule.trackedMasternodeWithdraw.mockResolvedValue('500000000');
    // The handler of one render, called twice in one tick: both calls see
    // the same rendered state, so only the hold store can tell them apart.
    const submit = pressable('trackedMasternode.withdraw.submit').props
      .onPress as () => void;

    await settle(() => {
      submit();
      submit();
    });

    expect(nativeCalls().verifyMasternodeKey).toHaveLength(1);
    expect(nativeCalls().trackedMasternodeWithdraw).toHaveLength(1);
    expect(text('trackedMasternode.withdraw.result')).toBe(
      'Withdrawal submitted. Withdrawn: 0.02 DASH. Core fee: 0.0002736 DASH. ' +
        'Arrives at the address: 0.0197264 DASH. New balance: 0.005 DASH',
    );
    expect(
      withdrawalHolds.get(withdrawalHoldKey('m', {}, WIRE)),
    ).toBeUndefined();
  });

  test('should send one withdrawal when two submits in one tick both end with an outcome that is not known', async () => {
    await openDetail();
    await openFormWithKey();
    nativeModule.verifyMasternodeKey.mockResolvedValue('matches');
    nativeModule.trackedMasternodeWithdraw.mockRejectedValue(
      rejection({ code: 42, delivery: 'maybeSent', message: 'timed out' }),
    );
    const submit = pressable('trackedMasternode.withdraw.submit').props
      .onPress as () => void;

    await settle(() => {
      submit();
      submit();
    });

    expect(nativeCalls().trackedMasternodeWithdraw).toHaveLength(1);
    expect(shown('trackedMasternode.withdraw.release')).toBe(true);
    expect(withdrawalHolds.get(withdrawalHoldKey('m', {}, WIRE))?.state).toBe(
      'held',
    );
  });

  test('should send nothing from the form while a withdrawal made elsewhere holds the masternode, whatever the form rendered', async () => {
    await openDetail();
    await openFormWithKey();
    const submit = pressable('trackedMasternode.withdraw.submit').props
      .onPress as () => void;
    const key = withdrawalHoldKey('m', {}, WIRE);
    const elsewhere = newWithdrawalAttempt(null);

    // In one tick: another screen's attempt starts, then this form's
    // handler runs with the state it rendered before that.
    await settle(() => {
      withdrawalHolds.acquire(key, elsewhere);
      submit();
    });

    expect(nativeCalls().verifyMasternodeKey).toBeUndefined();
    expect(nativeCalls().trackedMasternodeWithdraw).toBeUndefined();
    expect(withdrawalHolds.get(key)).toBe(elsewhere);
    // The refused attempt drops the typed key like any other attempt.
    expect(inputValue('trackedMasternode.withdraw.keyField')).toBe('');
  });

  test('should not show a balance whose read began before the withdrawal was held as the balance now, and read again', async () => {
    await openDetail();
    const key = withdrawalHoldKey('m', {}, WIRE);
    // A read is in flight when a withdrawal made on the calls screen ends
    // with an outcome that is not known.
    const early = deferred('getIdentityBalance');
    await press('trackedMasternode.refreshBalance');
    const attempt = newWithdrawalAttempt(BALANCE);
    await settle(() => {
      withdrawalHolds.acquire(key, attempt);
      withdrawalHolds.markHeld(key, attempt, 'outcome not known');
    });
    expect(text('trackedMasternode.withdraw.heldBalances')).toBe(
      'Balance when submitted: 0.025 DASH.',
    );

    // The early read answers with a lower balance: it began before the
    // hold, so it says nothing about the time since.
    const fresh = deferred('getIdentityBalance');
    await early.resolve('500000000');

    expect(text('trackedMasternode.withdraw.heldBalances')).toBe(
      'Balance when submitted: 0.025 DASH.',
    );
    expect(text('trackedMasternode.withdraw.heldBalances')).not.toContain(
      'Balance now',
    );
    // A fresh read was started for it.
    expect(nativeCalls().getIdentityBalance).toHaveLength(3);

    await fresh.resolve('700000000');
    expect(text('trackedMasternode.withdraw.heldBalances')).toBe(
      'Balance when submitted: 0.025 DASH. Balance now: 0.007 DASH.',
    );
    expect(text('trackedMasternode.balance')).toBe('700000000 credits');
    // Held either way: no read releases it.
    expect(withdrawalHolds.get(key)?.state).toBe('held');
    expect(shown('trackedMasternode.withdraw.release')).toBe(true);
  });

  test('should wait for a withdrawal that still runs before reading again after a balance read it overtook', async () => {
    await openDetail();
    const key = withdrawalHoldKey('m', {}, WIRE);
    const early = deferred('getIdentityBalance');
    await press('trackedMasternode.refreshBalance');
    const attempt = newWithdrawalAttempt(BALANCE);
    await settle(() => withdrawalHolds.acquire(key, attempt));

    // The read answers while the withdrawal runs: not shown, and no read
    // is made while it runs.
    await early.resolve('500000000');
    expect(text('trackedMasternode.balance')).toBe(`${BALANCE} credits`);
    expect(nativeCalls().getIdentityBalance).toHaveLength(2);

    nativeModule.getIdentityBalance.mockResolvedValue('700000000');
    await settle(() =>
      withdrawalHolds.markHeld(key, attempt, 'outcome not known'),
    );

    expect(nativeCalls().getIdentityBalance).toHaveLength(3);
    expect(text('trackedMasternode.withdraw.heldBalances')).toBe(
      'Balance when submitted: 0.025 DASH. Balance now: 0.007 DASH.',
    );
  });

  test('should release nothing when the withdrawal the question was asked about is no longer the one held', async () => {
    await openDetail();
    const key = withdrawalHoldKey('m', {}, WIRE);
    const a = newWithdrawalAttempt(BALANCE);
    await settle(() => {
      withdrawalHolds.acquire(key, a);
      withdrawalHolds.markHeld(key, a, 'outcome of A');
    });
    await press('trackedMasternode.withdraw.release');
    const confirm = pressable('trackedMasternode.withdraw.release.confirm')
      .props.onPress as () => void;

    // A is gone and B is held before the answer arrives.
    const b = newWithdrawalAttempt(BALANCE);
    let heldB: unknown;
    await settle(() => {
      withdrawalHolds.reset();
      withdrawalHolds.acquire(key, b);
      heldB = withdrawalHolds.markHeld(key, b, 'outcome of B');
      // The answer to the question about A.
      confirm();
    });

    expect(withdrawalHolds.get(key)).toBe(heldB);
    expect(text('trackedMasternode.withdraw.lastError')).toBe('outcome of B');
    // The question is asked again for B, not answered for it.
    expect(shown('trackedMasternode.withdraw.release.confirm')).toBe(false);
    expect(shown('trackedMasternode.withdraw.release')).toBe(true);
  });

  test('should take no second withdrawal, no balance read and no close while one runs', async () => {
    await openDetail();
    await openFormWithKey();
    nativeModule.verifyMasternodeKey.mockResolvedValue('matches');
    const withdrawal = deferred('trackedMasternodeWithdraw');
    await press('trackedMasternode.withdraw.submit');

    expect(enabled('trackedMasternode.withdraw.submit')).toBe(false);
    expect(enabled('trackedMasternode.withdraw.cancel')).toBe(false);
    expect(enabled('trackedMasternode.refreshBalance')).toBe(false);
    expect(enabled('trackedMasternode.stopTracking')).toBe(false);

    await withdrawal.resolve('1');
    expect(text('trackedMasternode.withdraw.result')).toContain(
      'Withdrawal submitted.',
    );
    expect(nativeCalls().trackedMasternodeWithdraw).toHaveLength(1);
  });

  test('should drop the result of a withdrawal made for another manager, and keep its hold for that one', async () => {
    nativeModule.trackedMasternodes.mockResolvedValue([tracked()]);
    nativeModule.refreshTrackedMasternode.mockResolvedValue(tracked());
    nativeModule.getIdentityBalance.mockResolvedValue(BALANCE);
    mockCapabilities();
    await open('trackedMasternodeDetail', { proTxHash: WIRE });
    await openFormWithKey();
    nativeModule.verifyMasternodeKey.mockResolvedValue('matches');
    const withdrawal = deferred('trackedMasternodeWithdraw');
    await press('trackedMasternode.withdraw.submit');

    await type('session-managerId-input', 'm2');
    await withdrawal.reject(
      rejection({ code: 42, delivery: 'maybeSent', message: 'timed out' }),
    );

    // The other manager shows neither the outcome nor a hold.
    expect(shown('trackedMasternode.withdraw.lastError')).toBe(false);
    expect(shown('trackedMasternode.withdraw.release')).toBe(false);
    expect(shown('trackedMasternode.withdraw.result')).toBe(false);
    expect(everythingShown()).not.toContain(KEY);

    await type('session-managerId-input', 'm');
    expect(text('trackedMasternode.withdraw.lastError')).toBe(
      `${UNCONFIRMED_NOTE}\n\ntimed out`,
    );
    expect(shown('trackedMasternode.withdraw.release')).toBe(true);
  });

  test('should send nothing when the manager changes during the key check', async () => {
    await openDetail();
    await openFormWithKey();
    const check = deferred('verifyMasternodeKey');
    await press('trackedMasternode.withdraw.submit');

    await type('session-managerId-input', 'm2');
    await check.resolve('matches');

    expect(nativeCalls().trackedMasternodeWithdraw).toBeUndefined();
    expect(
      withdrawalHolds.get(withdrawalHoldKey('m', {}, WIRE)),
    ).toBeUndefined();
  });

  test('should drop the typed key when the screen is no longer the one shown', async () => {
    await openDetail();
    await openFormWithKey();

    await press('tab-sync');
    expect(everythingShown()).not.toContain(KEY);
    await press('tab-identities');

    expect(inputValue('trackedMasternode.withdraw.keyField')).toBe('');
  });

  test('should give the key to the two calls that take it and to nothing else', async () => {
    await openDetail();
    await openFormWithKey();
    nativeModule.verifyMasternodeKey.mockResolvedValue('matches');
    nativeModule.trackedMasternodeWithdraw.mockRejectedValue(
      rejection({ code: 42, delivery: 'maybeSent', message: 'timed out' }),
    );
    await press('trackedMasternode.withdraw.submit');

    const withKey = Object.entries(nativeCalls())
      .filter(([, calls]) => JSON.stringify(calls).includes(KEY))
      .map(([name]) => name)
      .sort();
    expect(withKey).toStrictEqual([
      'trackedMasternodeWithdraw',
      'verifyMasternodeKey',
    ]);
    // Not in what is held, not on screen, not in the bar's list of calls.
    expect(
      JSON.stringify(withdrawalHolds.get(withdrawalHoldKey('m', {}, WIRE))),
    ).not.toContain(KEY);
    expect(everythingShown()).not.toContain(KEY);
  });
});

describe('the raw calls', () => {
  beforeEach(async () => {
    await type('session-managerId-input', 'm');
    await open('trackedMasternodeCalls', { proTxHash: WIRE });
  });

  test('should mask the query, send it as typed and drop it once a result is back', async () => {
    nativeModule.locateMasternode.mockResolvedValue(located([match()]));
    await type('locateMasternode-query-input', KEY);
    expect(inputValue('locateMasternode-query-input')).toBe(
      MASK.repeat(KEY.length),
    );
    await press('locateMasternode-searchPlatform-true');
    await press('locateMasternode-button');

    expect(nativeCalls().locateMasternode).toStrictEqual([['m', KEY, true]]);
    expect(inputValue('locateMasternode-query-input')).toBe('');
    expect(everythingShown()).not.toContain(KEY);
  });

  test('should pass each call its arguments as typed', async () => {
    await type('trackMasternode-label-input', 'mine');
    await press('trackMasternode-button');
    await type('trackMasternode-label-input', '');
    await press('trackMasternode-button');
    await press('setTrackedMasternodeLabel-button');
    await press('setTrackedMasternodeLabel-label-text');
    await type('setTrackedMasternodeLabel-label-input', 'renamed');
    await press('setTrackedMasternodeLabel-button');
    await press('refreshTrackedMasternode-button');
    await press('untrackMasternode-button');
    await press('masternodeCapabilities-button');
    await type('masternodeCapabilities-roles-input', 'voting, nonsense');
    await press('masternodeCapabilities-button');
    await press('trackedMasternodeCalls-role-voting');
    await type('trackedMasternodeCalls-key-input', KEY);
    await press('verifyMasternodeKey-button');

    expect(nativeCalls()).toStrictEqual({
      // An empty label is left out, which reaches native as null.
      trackMasternode: [
        ['m', WIRE, 'mine'],
        ['m', WIRE, null],
      ],
      setTrackedMasternodeLabel: [
        ['m', WIRE, null],
        ['m', WIRE, 'renamed'],
      ],
      refreshTrackedMasternode: [['m', WIRE]],
      untrackMasternode: [['m', WIRE]],
      // What is not a role reaches the module, which refuses it.
      masternodeCapabilities: [
        [['owner', 'ownerPayout']],
        [['voting', 'nonsense']],
      ],
      verifyMasternodeKey: [['m', WIRE, 'voting', KEY]],
    });
  });

  test('should withdraw with what is typed, clear the key after the attempt, and hold after an outcome that is not known', async () => {
    nativeModule.trackedMasternodeWithdraw.mockRejectedValueOnce(
      rejection({ code: 42, delivery: 'maybeSent', message: 'timed out' }),
    );
    await type('trackedMasternodeCalls-key-input', KEY);
    await type('trackedMasternodeWithdraw-amountCredits-input', '100');
    await press('trackedMasternodeWithdraw-button');

    expect(nativeCalls().trackedMasternodeWithdraw).toStrictEqual([
      ['m', { proTxHash: WIRE, amountCredits: '100', role: 'owner', key: KEY }],
    ]);
    // One call: the key text is not checked first here.
    expect(nativeCalls().verifyMasternodeKey).toBeUndefined();
    expect(inputValue('trackedMasternodeCalls-key-input')).toBe('');
    expect(output('trackedMasternodeWithdraw')).toMatchObject({
      ok: false,
      error: { code: 42, delivery: 'maybeSent' },
    });
    expect(text('trackedMasternodeCalls.hold')).toBe(
      `${UNCONFIRMED_NOTE}\n\ntimed out`,
    );
    expect(everythingShown()).not.toContain(KEY);

    // Held: the next press is refused here, with no call, and its key is
    // cleared like any attempt's.
    await type('trackedMasternodeCalls-key-input', KEY);
    await press('trackedMasternodeWithdraw-button');
    expect(nativeCalls().trackedMasternodeWithdraw).toHaveLength(1);
    expect(inputValue('trackedMasternodeCalls-key-input')).toBe('');
    expect(output('trackedMasternodeWithdraw')).toMatchObject({
      ok: false,
      error: {
        kind: 'other',
        message:
          'a withdrawal of this masternode may have gone through: check it, then release it',
      },
    });

    // Another masternode is not held.
    await type('trackedMasternodeCalls-proTxHash-input', 'aa'.repeat(32));
    expect(shown('trackedMasternodeCalls.hold.release')).toBe(false);
    await type('trackedMasternodeCalls-proTxHash-input', WIRE);

    await press('trackedMasternodeCalls.hold.release');
    await press('trackedMasternodeCalls.hold.release.confirm');
    nativeModule.trackedMasternodeWithdraw.mockResolvedValue('900');
    await type('trackedMasternodeCalls-key-input', KEY);
    await type('trackedMasternodeWithdraw-destinationAddress-input', 'yChosen');
    await press('trackedMasternodeCalls-role-ownerPayout');
    await press('trackedMasternodeWithdraw-button');

    expect(nativeCalls().trackedMasternodeWithdraw[1]).toStrictEqual([
      'm',
      {
        proTxHash: WIRE,
        amountCredits: '100',
        role: 'ownerPayout',
        key: KEY,
        destinationAddress: 'yChosen',
      },
    ]);
    expect(output('trackedMasternodeWithdraw')).toMatchObject({
      ok: true,
      value: '900',
    });
  });

  test('should withdraw with the evidence under the same hold as the plain form, the key cleared after each attempt', async () => {
    nativeModule.trackedMasternodeWithdrawWithWaitResult.mockRejectedValueOnce(
      rejection({
        code: 20,
        delivery: 'maybeSent',
        message: 'the native call panicked',
      }),
    );
    await type('trackedMasternodeCalls-key-input', KEY);
    await type('trackedMasternodeWithdraw-amountCredits-input', '100');
    await press('trackedMasternodeWithdrawWithWaitResult-button');

    expect(nativeCalls().trackedMasternodeWithdrawWithWaitResult).toStrictEqual(
      [
        [
          'm',
          { proTxHash: WIRE, amountCredits: '100', role: 'owner', key: KEY },
        ],
      ],
    );
    expect(inputValue('trackedMasternodeCalls-key-input')).toBe('');
    expect(shown('trackedMasternodeCalls.hold.release')).toBe(true);

    // Held: the plain form is refused too, with no call.
    await type('trackedMasternodeCalls-key-input', KEY);
    await press('trackedMasternodeWithdraw-button');
    expect(nativeCalls().trackedMasternodeWithdraw).toBeUndefined();
    expect(inputValue('trackedMasternodeCalls-key-input')).toBe('');

    await press('trackedMasternodeCalls.hold.release');
    await press('trackedMasternodeCalls.hold.release.confirm');
    const written = RESULTS.trackedMasternodeWithdrawWithWaitResult;
    nativeModule.trackedMasternodeWithdrawWithWaitResult.mockResolvedValue(
      written,
    );
    await type('trackedMasternodeCalls-key-input', KEY);
    await press('trackedMasternodeWithdrawWithWaitResult-button');

    expect(output('trackedMasternodeWithdrawWithWaitResult')).toStrictEqual({
      call: 2,
      ok: true,
      value: written,
    });
    expect(shown('trackedMasternodeCalls.hold.release')).toBe(false);
    expect(inputValue('trackedMasternodeCalls-key-input')).toBe('');
    expect(everythingShown()).not.toContain(KEY);
  });

  test("should not hold after a refusal the wallet classed as not sent, and share a hold with the masternode's screen", async () => {
    nativeModule.trackedMasternodeWithdraw.mockRejectedValueOnce(
      rejection({ delivery: 'notSent', message: 'the key does not match' }),
    );
    await type('trackedMasternodeCalls-key-input', KEY);
    await press('trackedMasternodeWithdraw-button');
    expect(shown('trackedMasternodeCalls.hold.release')).toBe(false);

    nativeModule.trackedMasternodeWithdraw.mockRejectedValueOnce(
      rejection({ delivery: null, message: 'not a private key' }),
    );
    await type('trackedMasternodeCalls-key-input', 'oops');
    await press('trackedMasternodeWithdraw-button');
    // Refused without a class: this screen cannot tell that nothing was sent.
    expect(shown('trackedMasternodeCalls.hold.release')).toBe(true);

    await openDetail();
    expect(text('trackedMasternode.withdraw.lastError')).toContain(
      'not a private key',
    );
    await openFormWithKey();
    expect(enabled('trackedMasternode.withdraw.submit')).toBe(false);
  });

  test('should start over when the manager changes: nothing typed is kept, the query and the key included', async () => {
    await type('locateMasternode-query-input', KEY);
    await type('trackedMasternodeCalls-key-input', KEY);
    await type('trackedMasternodeWithdraw-amountCredits-input', '100');
    await type('trackedMasternodeWithdraw-destinationAddress-input', 'yChosen');
    await type('trackMasternode-label-input', 'mine');
    await type('trackedMasternodeCalls-proTxHash-input', 'aa'.repeat(32));
    await press('trackedMasternodeCalls-role-ownerPayout');

    await type('session-managerId-input', 'm2');

    expect(inputValue('locateMasternode-query-input')).toBe('');
    expect(inputValue('trackedMasternodeCalls-key-input')).toBe('');
    expect(inputValue('trackedMasternodeWithdraw-amountCredits-input')).toBe(
      '',
    );
    expect(
      inputValue('trackedMasternodeWithdraw-destinationAddress-input'),
    ).toBe('');
    expect(inputValue('trackMasternode-label-input')).toBe('');
    // Back to what the screen was opened with.
    expect(inputValue('trackedMasternodeCalls-proTxHash-input')).toBe(WIRE);
    expect(everythingShown()).not.toContain(KEY);

    // A withdrawal pressed now carries the new manager and no key of the old.
    nativeModule.trackedMasternodeWithdraw.mockResolvedValue('1');
    await press('trackedMasternodeWithdraw-button');
    expect(nativeCalls().trackedMasternodeWithdraw).toStrictEqual([
      ['m2', { proTxHash: WIRE, amountCredits: '', role: 'owner', key: '' }],
    ]);
    expect(JSON.stringify(nativeCalls())).not.toContain(KEY);
  });

  test('should not show the result of a call made for the manager the session named before', async () => {
    const list = deferred('trackedMasternodes');
    const search = deferred('locateMasternode');
    await type('locateMasternode-query-input', KEY);
    await press('trackedMasternodes-button');
    await press('locateMasternode-button');
    expect(text('trackedMasternodes-status')).toBe('running');

    await type('session-managerId-input', 'm2');
    await list.resolve([tracked()]);
    await search.reject(rejection({ message: 'refused for the old manager' }));

    for (const call of ['trackedMasternodes', 'locateMasternode']) {
      expect(text(`${call}-status`)).toBe('idle');
      expect(text(`${call}-output`)).toBe('');
    }
    expect(inputValue('locateMasternode-query-input')).toBe('');
  });

  test('should let a withdrawal made before a manager change settle its own hold, and show the new manager none', async () => {
    await type('trackedMasternodeCalls-key-input', KEY);
    await type('trackedMasternodeWithdraw-amountCredits-input', '100');
    const withdrawal = deferred('trackedMasternodeWithdraw');
    await press('trackedMasternodeWithdraw-button');
    const key = withdrawalHoldKey('m', {}, WIRE);
    expect(withdrawalHolds.get(key)?.state).toBe('running');

    await type('session-managerId-input', 'm2');
    await withdrawal.reject(
      rejection({ code: 42, delivery: 'maybeSent', message: 'timed out' }),
    );

    // Held for the manager it was made with.
    expect(withdrawalHolds.get(key)).toMatchObject({
      state: 'held',
      text: `${UNCONFIRMED_NOTE}\n\ntimed out`,
    });
    // The new manager shows no hold, no outcome and no key.
    expect(shown('trackedMasternodeCalls.hold.release')).toBe(false);
    expect(text('trackedMasternodeWithdraw-output')).toBe('');
    expect(inputValue('trackedMasternodeCalls-key-input')).toBe('');
    expect(
      withdrawalHolds.get(withdrawalHoldKey('m2', {}, WIRE)),
    ).toBeUndefined();

    // Back on the first manager the hold is there, to be released.
    await type('session-managerId-input', 'm');
    expect(text('trackedMasternodeCalls.hold')).toBe(
      `${UNCONFIRMED_NOTE}\n\ntimed out`,
    );
  });

  test('should let a withdrawal that succeeds after a manager change clear its own hold only', async () => {
    await type('trackedMasternodeCalls-key-input', KEY);
    const withdrawal = deferred('trackedMasternodeWithdraw');
    await press('trackedMasternodeWithdraw-button');

    await type('session-managerId-input', 'm2');
    // The new manager's masternode is held by another withdrawal.
    const other = withdrawalHoldKey('m2', {}, WIRE);
    const attempt = newWithdrawalAttempt(null);
    let heldOther: unknown;
    await settle(() => {
      withdrawalHolds.acquire(other, attempt);
      heldOther = withdrawalHolds.markHeld(other, attempt, 'outcome not known');
    });
    await withdrawal.resolve('900');

    expect(
      withdrawalHolds.get(withdrawalHoldKey('m', {}, WIRE)),
    ).toBeUndefined();
    expect(withdrawalHolds.get(other)).toBe(heldOther);
  });

  test('should clear the key also when the press is refused because a withdrawal is held', async () => {
    const key = withdrawalHoldKey('m', {}, WIRE);
    const attempt = newWithdrawalAttempt(null);
    await settle(() => {
      withdrawalHolds.acquire(key, attempt);
      withdrawalHolds.markHeld(key, attempt, 'outcome not known');
    });
    await type('trackedMasternodeCalls-key-input', KEY);

    await press('trackedMasternodeWithdraw-button');

    expect(nativeCalls().trackedMasternodeWithdraw).toBeUndefined();
    expect(inputValue('trackedMasternodeCalls-key-input')).toBe('');
    expect(output('trackedMasternodeWithdraw')).toMatchObject({
      ok: false,
      error: { kind: 'other' },
    });
    expect(everythingShown()).not.toContain(KEY);
  });

  test('should clear the key also when the press is refused because a withdrawal still runs', async () => {
    await type('trackedMasternodeCalls-key-input', KEY);
    const first = deferred('trackedMasternodeWithdraw');
    await press('trackedMasternodeWithdraw-button');
    await type('trackedMasternodeCalls-key-input', KEY);

    await press('trackedMasternodeWithdraw-button');

    expect(nativeCalls().trackedMasternodeWithdraw).toHaveLength(1);
    expect(inputValue('trackedMasternodeCalls-key-input')).toBe('');
    await first.resolve('900');
  });

  test('should make one withdrawal call when the button is pressed twice before anything renders', async () => {
    await type('trackedMasternodeCalls-key-input', KEY);
    nativeModule.trackedMasternodeWithdraw.mockRejectedValue(
      rejection({ code: 42, delivery: 'maybeSent', message: 'timed out' }),
    );
    const pressOnce = pressable('trackedMasternodeWithdraw-button').props
      .onPress as () => void;

    await settle(() => {
      pressOnce();
      pressOnce();
    });

    expect(nativeCalls().trackedMasternodeWithdraw).toHaveLength(1);
    expect(withdrawalHolds.get(withdrawalHoldKey('m', {}, WIRE))?.state).toBe(
      'held',
    );
  });

  test('should drop the query and the key when the screen is no longer the one shown', async () => {
    await type('locateMasternode-query-input', KEY);
    await type('trackedMasternodeCalls-key-input', KEY);

    await press('tab-sync');
    await press('tab-identities');

    expect(inputValue('locateMasternode-query-input')).toBe('');
    expect(inputValue('trackedMasternodeCalls-key-input')).toBe('');
  });
});
