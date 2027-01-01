/**
 * The sync screens: each press makes one native call with the form's values
 * and the session's handles; the status cards follow the sync events of the
 * session's manager only; the global indicator shows while SPV connects or
 * syncs; the masternode list opens a detail whose claim signs with the key
 * the SDK prefers and pays the payout address unless one is typed.
 *
 * @format
 */

import {
  FILES,
  inputValue,
  open,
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
} from '../jest/nativeDashSdkMock';
import { NATIVE_ERROR_CODE } from '@dashevo/react-native-sdk';
import { RESULTS } from '../jest/results/sync';
import { ago, reversedHex } from '../src/screens/sync/syncShared';
import {
  peerList,
  rescanReferenceTip,
} from '../src/screens/sync/CoreSyncScreen';

const SYNC = 'DashSdkSync';

/** The option of the claim's signingKey choice that is selected. */
function chosenSigningKey(): string | undefined {
  return ['omitted', 'transfer', 'owner'].find(
    option =>
      pressable(`masternodeWithdraw-signingKey-${option}`).props
        .accessibilityState.selected,
  );
}

function walletResult(
  managerId: string,
  walletId: string,
  errorMessage: string | null,
  passId = '1',
) {
  return {
    type: 'platformAddressSyncWalletResult',
    managerId,
    passId,
    walletId,
    success: errorMessage === null,
    foundCount: 1,
    absentCount: 2,
    checkpointHeight: '10',
    newSyncHeight: '20',
    newSyncTimestamp: '1765999990',
    lastKnownRecentBlock: '19',
    errorMessage,
  };
}

function passCompleted(managerId: string, walletCount: number, passId = '1') {
  return {
    type: 'platformAddressSyncCompleted',
    managerId,
    passId,
    syncUnixSeconds: '1766000000',
    walletCount,
  };
}

function spvProgress(
  managerId: string,
  overallState: string,
  overallPercentage: number,
) {
  return {
    type: 'spvProgress',
    managerId,
    overallState,
    overallPercentage,
    headers: {
      state: 'syncing',
      currentHeight: 1200000,
      targetHeight: 1250000,
      percentage: 0.96,
    },
    filterHeaders: {
      state: 'syncing',
      currentHeight: 1100000,
      targetHeight: 1250000,
      percentage: 0.88,
    },
    filters: null,
    masternodes: null,
  };
}

beforeEach(async () => {
  resetNativeModule();
  await renderApp();
  await type('session-managerId-input', 'm');
  await type('session-walletId-input', 'w');
});

afterEach(unmountApp);

test('should start SPV with the suggested data folder, the peers as a list and restrict following them', async () => {
  await open('syncCore');
  expect(inputValue('startSpv-dataDir-input')).toBe(`${FILES}/SPV/testnet`);

  await press('startSpv-button');
  await type('startSpv-peers-input', ' 192.0.2.1:19999, ,192.0.2.2:19999 ');
  await press('startSpv-network-mainnet');
  await type('startSpv-userAgent-input', 'example/1.0');
  await type('startSpv-startFromHeight-input', '1200000');
  await press('startSpv-button');
  await press('startSpv-restrictToConfiguredPeers-false');
  await press('startSpv-button');

  expect(nativeCalls()).toStrictEqual({
    startSpv: [
      [
        'm',
        {
          dataDir: `${FILES}/SPV/testnet`,
          peers: [],
          restrictToConfiguredPeers: false,
        },
      ],
      [
        'm',
        {
          dataDir: `${FILES}/SPV/mainnet`,
          peers: ['192.0.2.1:19999', '192.0.2.2:19999'],
          restrictToConfiguredPeers: true,
          userAgent: 'example/1.0',
          startFromHeight: 1200000,
        },
      ],
      [
        'm',
        {
          dataDir: `${FILES}/SPV/mainnet`,
          peers: ['192.0.2.1:19999', '192.0.2.2:19999'],
          restrictToConfiguredPeers: false,
          userAgent: 'example/1.0',
          startFromHeight: 1200000,
        },
      ],
    ],
  });
});

test("should suggest the SPV folder of the open manager's network", async () => {
  nativeModule.openManager.mockResolvedValue('manager-main');
  await open('wallet');
  await press('openManager-network-mainnet');
  await press('openManager-button');

  await open('syncCore');
  expect(inputValue('startSpv-dataDir-input')).toBe(`${FILES}/SPV/mainnet`);
});

test('should fill the Core status card from the session manager events and the reads', async () => {
  await open('syncCore');

  await settle(() => emitNativeEvent(spvProgress('other', 'synced', 1), SYNC));
  expect(text('syncCore-overall')).toBe('-');

  await settle(() => emitNativeEvent(spvProgress('m', 'syncing', 0.5), SYNC));
  expect(text('syncCore-overall')).toBe('syncing 50.0%');
  expect(text('syncCore-headers')).toBe('1,200,000/1,250,000 (96.0%, syncing)');
  expect(text('syncCore-filters')).toBe('-');

  await settle(() =>
    emitNativeEvent(
      { type: 'spvTip', managerId: 'm', unixSeconds: null },
      SYNC,
    ),
  );
  expect(text('syncCore-tip')).toBe('none');

  nativeModule.isSpvRunning.mockResolvedValue(true);
  await press('isSpvRunning-button');
  expect(text('syncCore-running')).toBe('Running');

  nativeModule.stopSpv.mockResolvedValue(null);
  await press('stopSpv-button');
  expect(text('syncCore-running')).toBe('Stopped');
});

test('should count the rescan presets back from the filters, filter headers or headers height', async () => {
  await open('syncCore');
  await settle(() => emitNativeEvent(spvProgress('m', 'syncing', 0.5), SYNC));

  await press('rescanSpvFilters-last1000-button');
  expect(inputValue('rescanSpvFilters-fromHeight-input')).toBe('1099000');
  await press('rescanSpvFilters-button');
  await press('rescanSpvFilters-everything-button');
  await press('rescanSpvFilters-button');

  expect(nativeCalls()).toStrictEqual({
    rescanSpvFilters: [
      ['m', 'w', 1099000],
      ['m', 'w', 0],
    ],
  });
  expect(peerList('')).toStrictEqual([]);
});

test('should not fill height 0 for the last blocks while no height is known', async () => {
  await open('syncCore');
  const last = [
    'rescanSpvFilters-last1000-button',
    'rescanSpvFilters-last10000-button',
  ];
  for (const button of last) {
    expect(pressable(button).props.disabled).toBe(true);
  }
  expect(
    pressable('rescanSpvFilters-everything-button').props.disabled,
  ).not.toBe(true);

  await settle(() => emitNativeEvent(spvProgress('m', 'syncing', 0.5), SYNC));
  for (const button of last) {
    expect(pressable(button).props.disabled).toBe(false);
  }

  expect(rescanReferenceTip(null)).toBeNull();
  const none = { currentHeight: 0, targetHeight: 0, percentage: 0, state: 'waitForEvents' } as const;
  expect(
    rescanReferenceTip({
      overallState: 'waitForEvents',
      overallPercentage: 0,
      headers: none,
      filterHeaders: none,
      filters: none,
      masternodes: null,
    }),
  ).toBeNull();
});

test('should show each wallet result of a Platform address pass once it ends, and of the last pass read', async () => {
  await open('syncPlatform');
  expect(text('syncPlatform-state')).toBe('-');

  await settle(() =>
    emitNativeEvent(walletResult('m', 'aa'.repeat(32), 'timeout'), SYNC),
  );
  // A pass's results are shown when it ends.
  expect(text('syncPlatform-state')).toBe('-');
  await settle(() => emitNativeEvent(passCompleted('m', 1), SYNC));
  expect(text('syncPlatform-state')).toBe('Error: timeout');

  nativeModule.lastPlatformAddressSyncEvent.mockResolvedValue(
    RESULTS.lastPlatformAddressSyncEvent,
  );
  await press('lastPlatformAddressSyncEvent-button');
  expect(text('syncPlatform-state')).toBe('Synced');
  expect(text(`syncPlatform-wallet-${'ab'.repeat(32)}`)).toBe(
    'height 250, checkpoint 100, last recent block 248, 3 found, 17 absent',
  );
  expect(shownTestIds().has(`syncPlatform-wallet-${'aa'.repeat(32)}`)).toBe(
    false,
  );

  nativeModule.resetPlatformAddressSyncState.mockResolvedValue(null);
  await press('resetPlatformAddressSyncState-button');
  expect(text('syncPlatform-state')).toBe('Not synced yet');
  expect(text('syncPlatform-lastSync')).toBe('never');
});

test('should list only the wallets of the last Platform address pass, not those of an earlier one', async () => {
  const removed = 'aa'.repeat(32);
  const kept = 'ab'.repeat(32);
  await open('syncPlatform');

  await settle(() =>
    emitNativeEvent(walletResult('m', removed, 'timeout'), SYNC),
  );
  await settle(() => emitNativeEvent(walletResult('m', kept, null), SYNC));
  await settle(() => emitNativeEvent(passCompleted('m', 2), SYNC));
  expect(text('syncPlatform-state')).toBe('Error: timeout');
  expect(shownTestIds().has(`syncPlatform-wallet-${removed}`)).toBe(true);

  await settle(() =>
    emitNativeEvent(walletResult('m', kept, null, '2'), SYNC),
  );
  // The running pass does not change the list of the last one.
  expect(text('syncPlatform-state')).toBe('Error: timeout');
  await settle(() => emitNativeEvent(passCompleted('m', 1, '2'), SYNC));
  expect(text('syncPlatform-state')).toBe('Synced');
  expect(shownTestIds().has(`syncPlatform-wallet-${removed}`)).toBe(false);
  expect(shownTestIds().has(`syncPlatform-wallet-${kept}`)).toBe(true);

  // A reset drops the pass that was running too, with its completion time.
  await settle(() =>
    emitNativeEvent(walletResult('m', removed, 'timeout', '3'), SYNC),
  );
  nativeModule.resetPlatformAddressSyncState.mockResolvedValue(null);
  await press('resetPlatformAddressSyncState-button');
  await settle(() => emitNativeEvent(passCompleted('m', 0, '3'), SYNC));
  expect(text('syncPlatform-state')).toBe('Not synced yet');
  expect(shownTestIds().has(`syncPlatform-wallet-${removed}`)).toBe(false);

  // Another manager starts over.
  await type('session-managerId-input', 'm2');
  expect(text('syncPlatform-state')).toBe('-');
  expect(text('syncPlatform-lastSync')).toBe('-');
});

test('should drop the results of a Platform address pass that ends after Clear', async () => {
  const before = 'aa'.repeat(32);
  const after = 'ab'.repeat(32);
  await open('syncPlatform');

  // Pass 1 is running when Clear is pressed; more of its results arrive late.
  await settle(() =>
    emitNativeEvent(walletResult('m', before, 'timeout', '1'), SYNC),
  );
  nativeModule.resetPlatformAddressSyncState.mockResolvedValue(null);
  await press('resetPlatformAddressSyncState-button');
  await settle(() =>
    emitNativeEvent(walletResult('m', after, 'late', '1'), SYNC),
  );
  await settle(() => emitNativeEvent(passCompleted('m', 2, '1'), SYNC));
  expect(shownTestIds().has(`syncPlatform-wallet-${before}`)).toBe(false);
  expect(shownTestIds().has(`syncPlatform-wallet-${after}`)).toBe(false);

  expect(text('syncPlatform-lastSync')).toBe('never');

  // A pass asked for after Clear is shown as usual, and pass 1 stays dropped.
  nativeModule.syncPlatformAddressNow.mockResolvedValue('2');
  await press('syncPlatformAddressNow-button');
  expect(shownTestIds().has(`syncPlatform-wallet-${after}`)).toBe(false);
  await settle(() =>
    emitNativeEvent(walletResult('m', after, null, '2'), SYNC),
  );
  await settle(() => emitNativeEvent(passCompleted('m', 1, '2'), SYNC));
  expect(shownTestIds().has(`syncPlatform-wallet-${after}`)).toBe(true);
  expect(text('syncPlatform-state')).toBe('Synced');
});

test('should drop a recurring pass that had sent nothing at Clear even after an immediate Sync now', async () => {
  const stale = 'aa'.repeat(32);
  const shown = 'ab'.repeat(32);
  let finishNow: (value: string) => void = () => undefined;
  nativeModule.resetPlatformAddressSyncState.mockResolvedValue(null);
  nativeModule.syncPlatformAddressNow.mockReturnValueOnce(
    new Promise<string>(resolve => {
      finishNow = resolve;
    }),
  );
  await open('syncPlatform');

  // No pass is known to run at Clear. A Sync now runs at once; the late
  // events of recurring pass 3, which sent nothing before Clear, and the new
  // pass's own events arrive before the Sync now resolves its id, 4.
  await press('resetPlatformAddressSyncState-button');
  await press('syncPlatformAddressNow-button');
  await settle(() =>
    emitNativeEvent(walletResult('m', stale, 'stale', '3'), SYNC),
  );
  await settle(() => emitNativeEvent(passCompleted('m', 1, '3'), SYNC));
  await settle(() =>
    emitNativeEvent(walletResult('m', shown, null, '4'), SYNC),
  );
  await settle(() => emitNativeEvent(passCompleted('m', 1, '4'), SYNC));
  expect(shownTestIds().has(`syncPlatform-wallet-${shown}`)).toBe(false);
  expect(text('syncPlatform-lastSync')).toBe('never');

  await settle(() => finishNow('4'));
  expect(shownTestIds().has(`syncPlatform-wallet-${stale}`)).toBe(false);
  expect(shownTestIds().has(`syncPlatform-wallet-${shown}`)).toBe(true);
  expect(text('syncPlatform-state')).toBe('Synced');

  // A late event of pass 3 after that is dropped too.
  await settle(() =>
    emitNativeEvent(walletResult('m', stale, 'stale', '3'), SYNC),
  );
  await settle(() => emitNativeEvent(passCompleted('m', 1, '3'), SYNC));
  expect(shownTestIds().has(`syncPlatform-wallet-${stale}`)).toBe(false);
});

test('should leave Syncing when Clear ends a Sync now, and drop that pass even after an immediate Sync now', async () => {
  const old = 'aa'.repeat(32);
  const next = 'ab'.repeat(32);
  let finishOld: (value: string) => void = () => undefined;
  nativeModule.syncPlatformAddressNow.mockReturnValueOnce(
    new Promise<string>(resolve => {
      finishOld = resolve;
    }),
  );
  nativeModule.resetPlatformAddressSyncState.mockResolvedValue(null);
  await open('syncPlatform');

  await press('syncPlatformAddressNow-button');
  expect(text('syncPlatform-state')).toBe('Syncing…');
  await press('resetPlatformAddressSyncState-button');
  expect(text('syncPlatform-state')).not.toBe('Syncing…');

  // Sync now again before the cleared pass 5 ends: its results and
  // completion still belong to the cleared pass, and its own Sync now,
  // pressed before Clear, sets no boundary.
  nativeModule.syncPlatformAddressNow.mockResolvedValueOnce('6');
  await press('syncPlatformAddressNow-button');
  await settle(() =>
    emitNativeEvent(walletResult('m', old, 'stale', '5'), SYNC),
  );
  await settle(() => emitNativeEvent(passCompleted('m', 5, '5'), SYNC));
  await settle(() => finishOld('5'));
  expect(shownTestIds().has(`syncPlatform-wallet-${old}`)).toBe(false);
  expect(text('syncPlatform-lastSync')).toBe('never');

  await settle(() => emitNativeEvent(walletResult('m', next, null, '6'), SYNC));
  await settle(() => emitNativeEvent(passCompleted('m', 1, '6'), SYNC));
  expect(shownTestIds().has(`syncPlatform-wallet-${next}`)).toBe(true);
});

test('should end the wait after Clear at the highest pass seen when the recurring sync starts', async () => {
  const stale = 'aa'.repeat(32);
  const shown = 'ab'.repeat(32);
  nativeModule.resetPlatformAddressSyncState.mockResolvedValue(null);
  nativeModule.startPlatformAddressSync.mockResolvedValue(null);
  await open('syncPlatform');

  await press('resetPlatformAddressSyncState-button');
  await settle(() =>
    emitNativeEvent(walletResult('m', stale, 'stale', '7'), SYNC),
  );
  await press('startPlatformAddressSync-button');
  await settle(() => emitNativeEvent(passCompleted('m', 1, '7'), SYNC));
  expect(shownTestIds().has(`syncPlatform-wallet-${stale}`)).toBe(false);
  expect(text('syncPlatform-lastSync')).toBe('never');

  await settle(() =>
    emitNativeEvent(walletResult('m', shown, null, '8'), SYNC),
  );
  await settle(() => emitNativeEvent(passCompleted('m', 1, '8'), SYNC));
  expect(shownTestIds().has(`syncPlatform-wallet-${shown}`)).toBe(true);
});

test('should start the Core card over for another manager and drop its late reads', async () => {
  let resolveTip: (value: string) => void = () => undefined;
  nativeModule.spvTipUnixSeconds.mockReturnValueOnce(
    new Promise<string>(resolve => {
      resolveTip = resolve;
    }),
  );
  await open('syncCore');
  await settle(() => emitNativeEvent(spvProgress('m', 'syncing', 0.5), SYNC));
  nativeModule.isSpvRunning.mockResolvedValue(true);
  await press('isSpvRunning-button');
  await press('spvTipUnixSeconds-button');
  expect(text('syncCore-overall')).toBe('syncing 50.0%');

  await type('session-managerId-input', 'm2');
  await settle(() => resolveTip('1766000000'));
  expect(text('syncCore-overall')).toBe('-');
  expect(text('syncCore-running')).toBe('-');
  expect(text('syncCore-tip')).toBe('-');
});

test('should forget the tip shown when SPV stops, as Android sends no tip then', async () => {
  await open('syncCore');
  await settle(() =>
    emitNativeEvent(
      { type: 'spvTip', managerId: 'm', unixSeconds: '1766000000' },
      SYNC,
    ),
  );
  expect(text('syncCore-tip')).not.toBe('-');

  nativeModule.stopSpv.mockResolvedValue(null);
  await press('stopSpv-button');
  expect(text('syncCore-tip')).toBe('-');
});

test('should follow the DashPay and shielded sync events on their status cards', async () => {
  await open('syncDashPay');
  await settle(() =>
    emitNativeEvent({ type: 'dashPaySyncing', managerId: 'm', syncing: true }),
  );
  expect(text('syncDashPay-state')).toBe('Syncing…');

  await open('syncShielded');
  await settle(() =>
    emitNativeEvent({
      type: 'shieldedTreeProgress',
      managerId: 'm',
      committed: '10',
      total: '0',
    }),
  );
  expect(text('syncShielded-state')).toBe('Syncing…');
  expect(text('syncShielded-tree')).toBe('10 leaves');
  await settle(() =>
    emitNativeEvent({
      type: 'shieldedSyncCompleted',
      managerId: 'm',
      syncUnixSeconds: '0',
      walletCount: 1,
    }),
  );
  expect(text('syncShielded-state')).toBe('Idle');
  expect(text('syncShielded-tree')).toBe('-');
});

test('should open the screens that hold the DashPay and shielded sync controls', async () => {
  await open('syncDashPay');
  await press('syncDashPay-open-profiles-button');
  expect(shownTestIds().has('screen-profiles')).toBe(true);
  await press('back-button');

  await open('syncShielded');
  await press('syncShielded-open-shielded-button');
  expect(shownTestIds().has('screen-shielded')).toBe(true);
  expect(nativeCalls()).toStrictEqual({});
});

test('should show the sync indicator while the session manager connects or syncs, and only then', async () => {
  expect(shownTestIds().has('sync-indicator')).toBe(false);

  await settle(() =>
    emitNativeEvent(spvProgress('other', 'syncing', 0.2), SYNC),
  );
  expect(shownTestIds().has('sync-indicator')).toBe(false);

  await settle(() =>
    emitNativeEvent(spvProgress('m', 'waitingForConnections', 0), SYNC),
  );
  expect(text('sync-indicator-title')).toBe('Waiting for connection');

  await settle(() => emitNativeEvent(spvProgress('m', 'syncing', 0.25), SYNC));
  expect(text('sync-indicator-title')).toBe('Syncing');
  expect(text('sync-indicator-percent')).toBe('25.0%');

  await settle(() => emitNativeEvent(spvProgress('m', 'synced', 1), SYNC));
  expect(shownTestIds().has('sync-indicator')).toBe(false);
});

test('should hide the sync indicator when the session switches to another manager', async () => {
  await settle(() => emitNativeEvent(spvProgress('m', 'syncing', 0.25), SYNC));
  expect(shownTestIds().has('sync-indicator')).toBe(true);

  await type('session-managerId-input', 'm2');
  expect(shownTestIds().has('sync-indicator')).toBe(false);

  // Back to the first manager: nothing is shown until it reports again.
  await type('session-managerId-input', 'm');
  expect(shownTestIds().has('sync-indicator')).toBe(false);
});

test('should hide the sync indicator when its manager is closed while syncing', async () => {
  nativeModule.openManager.mockResolvedValue('manager-open');
  await open('wallet');
  await press('openManager-button');
  await settle(() =>
    emitNativeEvent(spvProgress('manager-open', 'syncing', 0.4), SYNC),
  );
  expect(text('sync-indicator-percent')).toBe('40.0%');

  nativeModule.closeManager.mockResolvedValue(null);
  await press('closeManager-button');
  expect(shownTestIds().has('sync-indicator')).toBe(false);
});

test('should list the masternodes and open one, whose claim signs with the key the SDK prefers', async () => {
  nativeModule.masternodes.mockResolvedValue(RESULTS.masternodes);
  await open('masternodes');
  await press('masternodes-button');
  expect(text('masternodes-row-0-title')).toBe('Evonode 1');

  await press('masternodes-row-0');
  expect(shownTestIds().has('screen-masternodeDetail')).toBe(true);
  const proTxHash = '12'.repeat(32);
  expect(inputValue('masternodeDetail-proTxHash-input')).toBe(proTxHash);
  expect(inputValue('masternodeProTxHashes-votingKeyId-input')).toBe(
    '34'.repeat(20),
  );
  expect(text('masternodeDetail-identityId')).toBe(reversedHex(proTxHash));
  expect(chosenSigningKey()).toBe('omitted');

  nativeModule.masternodeWithdraw.mockResolvedValue('900');
  await type('masternodeWithdraw-amount-input', '100');
  await press('masternodeWithdraw-button');

  nativeModule.masternodeWithdrawalKeys.mockResolvedValue(
    RESULTS.masternodeWithdrawalKeys,
  );
  await press('masternodeWithdrawalKeys-button');
  expect(chosenSigningKey()).toBe('transfer');
  expect(text('masternodeDetail-keys-payout')).toBe('yPayout');
  expect(text('masternodeDetail-keys-preferred')).toBe('transfer');
  // The payout address is shown, not typed in: the SDK pays it when none is sent.
  expect(inputValue('masternodeWithdraw-destinationAddress-input')).toBe('');
  await press('masternodeWithdraw-button');
  await type('masternodeWithdraw-destinationAddress-input', 'yChosen');
  await press('masternodeWithdraw-button');
  await press('masternodeWithdraw-signingKey-owner');
  await press('masternodeWithdraw-button');

  expect(nativeCalls()).toMatchObject({
    // An omitted hint reaches native as null.
    masternodeWithdrawalKeys: [['m', 'w', proTxHash, null]],
    masternodeWithdraw: [
      // No key loaded or chosen: none is sent, and native refuses the call.
      ['m', 'w', proTxHash, { amount: '100' }],
      ['m', 'w', proTxHash, { amount: '100', signingKey: 'transfer' }],
      [
        'm',
        'w',
        proTxHash,
        {
          amount: '100',
          signingKey: 'transfer',
          destinationAddress: 'yChosen',
        },
      ],
      ['m', 'w', proTxHash, { amount: '100', signingKey: 'owner' }],
    ],
  });
});

test('should drop the keys, the key and the destination of one masternode when another is entered', async () => {
  const first = '12'.repeat(32);
  const second = '56'.repeat(32);
  await open('masternodeDetail');
  await type('masternodeDetail-proTxHash-input', first);
  await type('masternodeWithdraw-amount-input', '100');
  nativeModule.masternodeWithdrawalKeys.mockResolvedValueOnce({
    ownerKeyIndex: 4,
    transferKeyInWallet: true,
    payoutAddress: 'yFirstPayout',
    canWithdraw: true,
    canChooseDestination: true,
    preferredSigningKey: 'transfer',
  });
  await press('masternodeWithdrawalKeys-button');
  await type('masternodeWithdraw-destinationAddress-input', 'yTypedForFirst');

  await type('masternodeDetail-proTxHash-input', second);
  expect(shownTestIds().has('masternodeDetail-keys')).toBe(false);
  expect(text('masternodeWithdrawalKeys-output')).toBe('');
  expect(chosenSigningKey()).toBe('omitted');
  expect(inputValue('masternodeWithdraw-destinationAddress-input')).toBe('');

  nativeModule.masternodeWithdrawalKeys.mockResolvedValueOnce({
    ownerKeyIndex: 2,
    transferKeyInWallet: false,
    payoutAddress: 'ySecondPayout',
    canWithdraw: true,
    canChooseDestination: false,
    preferredSigningKey: 'owner',
  });
  await press('masternodeWithdrawalKeys-button');
  expect(chosenSigningKey()).toBe('owner');
  expect(text('masternodeDetail-keys-payout')).toBe('ySecondPayout');
  nativeModule.masternodeWithdraw.mockResolvedValue('900');
  await press('masternodeWithdraw-button');

  expect(nativeCalls()).toMatchObject({
    masternodeWithdrawalKeys: [
      ['m', 'w', first, null],
      ['m', 'w', second, null],
    ],
    masternodeWithdraw: [
      ['m', 'w', second, { amount: '100', signingKey: 'owner' }],
    ],
  });
});

test('should drop the not-confirmed warning of one masternode when another is entered', async () => {
  await open('masternodeDetail');
  await type('masternodeDetail-proTxHash-input', '12'.repeat(32));
  await type('masternodeWithdraw-amount-input', '100');
  nativeModule.masternodeWithdraw.mockRejectedValueOnce(
    Object.assign(new Error('timed out'), {
      code: NATIVE_ERROR_CODE,
      userInfo: {
        domain: 'wallet',
        code: 7,
        consensusCode: null,
        consensusKind: null,
        delivery: 'maybeSent',
        retryable: false,
        message: 'timed out',
      },
    }),
  );
  await press('masternodeWithdraw-button');
  expect(shownTestIds().has('masternodeDetail-unconfirmed')).toBe(true);

  await type('masternodeDetail-proTxHash-input', '56'.repeat(32));
  expect(shownTestIds().has('masternodeDetail-unconfirmed')).toBe(false);
});

test('should raise no not-confirmed warning for a withdrawal that ends after another masternode was entered', async () => {
  let rejectWithdraw: (error: unknown) => void = () => undefined;
  nativeModule.masternodeWithdraw.mockReturnValueOnce(
    new Promise((_resolve, reject) => {
      rejectWithdraw = reject;
    }),
  );
  await open('masternodeDetail');
  await type('masternodeDetail-proTxHash-input', '12'.repeat(32));
  await type('masternodeWithdraw-amount-input', '100');
  await press('masternodeWithdraw-button');
  await type('masternodeDetail-proTxHash-input', '56'.repeat(32));

  await settle(() =>
    rejectWithdraw(
      Object.assign(new Error('timed out'), {
        code: NATIVE_ERROR_CODE,
        userInfo: {
          domain: 'wallet',
          code: 7,
          consensusCode: null,
          consensusKind: null,
          delivery: 'maybeSent',
          retryable: false,
          message: 'timed out',
        },
      }),
    ),
  );

  expect(shownTestIds().has('masternodeDetail-unconfirmed')).toBe(false);
});

test('should keep the not-confirmed warning of a later withdrawal when an earlier one succeeds', async () => {
  let resolveFirst: (balance: string) => void = () => undefined;
  nativeModule.masternodeWithdraw.mockReturnValueOnce(
    new Promise(resolve => {
      resolveFirst = resolve;
    }),
  );
  await open('masternodeDetail');
  await type('masternodeDetail-proTxHash-input', '12'.repeat(32));
  await type('masternodeWithdraw-amount-input', '100');
  await press('masternodeWithdraw-button');

  nativeModule.masternodeWithdraw.mockRejectedValueOnce(
    Object.assign(new Error('timed out'), {
      code: NATIVE_ERROR_CODE,
      userInfo: {
        domain: 'wallet',
        code: 7,
        consensusCode: null,
        consensusKind: null,
        delivery: 'maybeSent',
        retryable: false,
        message: 'timed out',
      },
    }),
  );
  await press('masternodeWithdraw-button');
  expect(shownTestIds().has('masternodeDetail-unconfirmed')).toBe(true);

  await settle(() => resolveFirst('900'));

  expect(shownTestIds().has('masternodeDetail-unconfirmed')).toBe(true);
});

test('should drop a keys lookup that ends after the masternode, wallet or manager changed', async () => {
  let resolveKeys: (value: unknown) => void = () => undefined;
  nativeModule.masternodeWithdrawalKeys.mockReturnValueOnce(
    new Promise(resolve => {
      resolveKeys = resolve;
    }),
  );
  await open('masternodeDetail');
  await type('masternodeDetail-proTxHash-input', '12'.repeat(32));
  await press('masternodeWithdrawalKeys-button');
  await type('session-walletId-input', 'w2');
  await settle(() => resolveKeys(RESULTS.masternodeWithdrawalKeys));

  expect(text('masternodeWithdrawalKeys-status')).toBe('idle');
  expect(shownTestIds().has('masternodeDetail-keys')).toBe(false);
  expect(chosenSigningKey()).toBe('omitted');
});

test('should show an empty voters section when the voting key lookup succeeds with no matches', async () => {
  await open('masternodeDetail');
  await type('masternodeProTxHashes-votingKeyId-input', '34'.repeat(20));
  expect(shownTestIds().has('masternodeDetail-voters')).toBe(false);

  nativeModule.masternodeProTxHashes.mockResolvedValueOnce([]);
  await press('masternodeProTxHashes-button');

  expect(text('masternodeProTxHashes-status')).toBe('ok');
  expect(shownTestIds().has('masternodeDetail-voters')).toBe(true);
  expect(shownTestIds().has('masternodeDetail-voter-0')).toBe(false);
});

test('should drop the voters shown when the next lookup rejects or the voting key changes', async () => {
  const voter = 'ab'.repeat(32);
  await open('masternodeDetail');
  await type('masternodeProTxHashes-votingKeyId-input', '34'.repeat(20));
  nativeModule.masternodeProTxHashes.mockResolvedValueOnce([voter]);
  await press('masternodeProTxHashes-button');
  expect(text('masternodeDetail-voter-0')).toBe(reversedHex(voter));

  nativeModule.masternodeProTxHashes.mockRejectedValueOnce(
    new Error('Masternode list at height 1000 is behind the header tip at 1004'),
  );
  await press('masternodeProTxHashes-button');
  expect(text('masternodeProTxHashes-status')).toBe('error');
  expect(shownTestIds().has('masternodeDetail-voters')).toBe(false);

  nativeModule.masternodeProTxHashes.mockResolvedValueOnce([voter]);
  await press('masternodeProTxHashes-button');
  expect(text('masternodeDetail-voter-0')).toBe(reversedHex(voter));
  await type('masternodeProTxHashes-votingKeyId-input', '56'.repeat(20));
  expect(shownTestIds().has('masternodeDetail-voters')).toBe(false);
});

test('should not show the voters of a lookup that ends after a later lookup or after the voting key changed', async () => {
  let resolveEarlierKey: (value: unknown) => void = () => undefined;
  nativeModule.masternodeProTxHashes.mockReturnValueOnce(
    new Promise(resolve => {
      resolveEarlierKey = resolve;
    }),
  );
  await open('masternodeDetail');
  await type('masternodeProTxHashes-votingKeyId-input', '34'.repeat(20));
  await press('masternodeProTxHashes-button');
  await type('masternodeProTxHashes-votingKeyId-input', '56'.repeat(20));
  await settle(() => resolveEarlierKey(['ab'.repeat(32)]));
  expect(shownTestIds().has('masternodeDetail-voters')).toBe(false);

  let resolveRestoredKey: (value: unknown) => void = () => undefined;
  nativeModule.masternodeProTxHashes.mockReturnValueOnce(
    new Promise(resolve => {
      resolveRestoredKey = resolve;
    }),
  );
  await type('masternodeProTxHashes-votingKeyId-input', '34'.repeat(20));
  await press('masternodeProTxHashes-button');
  await type('masternodeProTxHashes-votingKeyId-input', '56'.repeat(20));
  await type('masternodeProTxHashes-votingKeyId-input', '34'.repeat(20));
  await settle(() => resolveRestoredKey(['ef'.repeat(32)]));
  expect(shownTestIds().has('masternodeDetail-voters')).toBe(false);

  let resolveUninterrupted: (value: unknown) => void = () => undefined;
  nativeModule.masternodeProTxHashes.mockReturnValueOnce(
    new Promise(resolve => {
      resolveUninterrupted = resolve;
    }),
  );
  await press('masternodeProTxHashes-button');
  await type('masternodeDetail-proTxHash-input', '12'.repeat(32));
  await settle(() => resolveUninterrupted(['ef'.repeat(32)]));
  expect(text('masternodeDetail-voter-0')).toBe(reversedHex('ef'.repeat(32)));

  let resolveEarlierLookup: (value: unknown) => void = () => undefined;
  nativeModule.masternodeProTxHashes.mockReturnValueOnce(
    new Promise(resolve => {
      resolveEarlierLookup = resolve;
    }),
  );
  await press('masternodeProTxHashes-button');
  nativeModule.masternodeProTxHashes.mockRejectedValueOnce(
    new Error('Header tip time 42 is outside the allowed range'),
  );
  await press('masternodeProTxHashes-button');
  await settle(() => resolveEarlierLookup(['cd'.repeat(32)]));
  expect(shownTestIds().has('masternodeDetail-voters')).toBe(false);
});

test('should list the banned addresses as the reference apps word them', async () => {
  nativeModule.addressBanInfo.mockResolvedValue(RESULTS.addressBanInfo);
  await open('bannedAddresses');
  await press('addressBanInfo-button');

  expect(text('bannedAddresses-row-0')).toBe(
    `Banned · 2 ban(s) · until ${new Date(
      1766000000000,
    ).toISOString()} · timeout`,
  );
});

test('should word a time relative to now', () => {
  const now = 1766000000 * 1000;
  expect(ago(undefined, now)).toBe('-');
  expect(ago('0', now)).toBe('never');
  expect(ago('1765999990', now)).toBe('10 s ago');
  expect(ago('1765999000', now)).toBe('16 min ago');
  expect(ago('1765990000', now)).toBe('2 h ago');
  expect(ago('1765800000', now)).toBe('2 d ago');
});
