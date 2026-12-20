/**
 * The sync screens: each press makes one native call with the form's values
 * and the session's handles; the status cards follow the sync events of the
 * session's manager only; the global indicator shows while SPV connects or
 * syncs; the masternode list opens a detail that prefills the claim.
 *
 * @format
 */

import {
  FILES,
  inputValue,
  open,
  press,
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
import { RESULTS } from '../jest/results/sync';
import { ago, reversedHex } from '../src/screens/sync/syncShared';
import { peerList, rescanReferenceTip } from '../src/screens/sync/CoreSyncScreen';

const SYNC = 'DashSdkSync';

function spvProgress(managerId: string, overallState: string, overallPercentage: number) {
  return {
    type: 'spvProgress',
    managerId,
    overallState,
    overallPercentage,
    headers: { state: 'syncing', currentHeight: 1200000, targetHeight: 1250000, percentage: 0.96 },
    filterHeaders: { state: 'syncing', currentHeight: 1100000, targetHeight: 1250000, percentage: 0.88 },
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
      ['m', { dataDir: `${FILES}/SPV/testnet`, peers: [], restrictToConfiguredPeers: false }],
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

test('should suggest the SPV folder of the open manager\'s network', async () => {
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

  await settle(() => emitNativeEvent({ type: 'spvTip', managerId: 'm', unixSeconds: null }, SYNC));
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
  expect(rescanReferenceTip(null)).toBe(0);
  expect(peerList('')).toStrictEqual([]);
});

test('should show each wallet result of a Platform address pass, from events and from the last pass read', async () => {
  await open('syncPlatform');
  expect(text('syncPlatform-state')).toBe('-');

  await settle(() =>
    emitNativeEvent(
      {
        type: 'platformAddressSyncWalletResult',
        managerId: 'm',
        walletId: 'aa'.repeat(32),
        success: false,
        foundCount: 1,
        absentCount: 2,
        checkpointHeight: '10',
        newSyncHeight: '20',
        newSyncTimestamp: '1765999990',
        lastKnownRecentBlock: '19',
        errorMessage: 'timeout',
      },
      SYNC,
    ),
  );
  expect(text('syncPlatform-state')).toBe('Error: timeout');

  nativeModule.lastPlatformAddressSyncEvent.mockResolvedValue(RESULTS.lastPlatformAddressSyncEvent);
  await press('lastPlatformAddressSyncEvent-button');
  expect(text('syncPlatform-state')).toBe('Synced');
  expect(text(`syncPlatform-wallet-${'ab'.repeat(32)}`)).toBe(
    'height 250, checkpoint 100, last recent block 248, 3 found, 17 absent',
  );
  expect(shownTestIds().has(`syncPlatform-wallet-${'aa'.repeat(32)}`)).toBe(false);

  nativeModule.resetPlatformAddressSyncState.mockResolvedValue(null);
  await press('resetPlatformAddressSyncState-button');
  expect(text('syncPlatform-state')).toBe('Not synced yet');
  expect(text('syncPlatform-lastSync')).toBe('never');
});

test('should follow the DashPay and shielded sync events on their status cards', async () => {
  await open('syncDashPay');
  await settle(() => emitNativeEvent({ type: 'dashPaySyncing', managerId: 'm', syncing: true }));
  expect(text('syncDashPay-state')).toBe('Syncing…');

  await open('syncShielded');
  await settle(() =>
    emitNativeEvent({ type: 'shieldedTreeProgress', managerId: 'm', committed: '10', total: '0' }),
  );
  expect(text('syncShielded-state')).toBe('Syncing…');
  expect(text('syncShielded-tree')).toBe('10 leaves');
  await settle(() =>
    emitNativeEvent({ type: 'shieldedSyncCompleted', managerId: 'm', syncUnixSeconds: '0', walletCount: 1 }),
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

  await settle(() => emitNativeEvent(spvProgress('other', 'syncing', 0.2), SYNC));
  expect(shownTestIds().has('sync-indicator')).toBe(false);

  await settle(() => emitNativeEvent(spvProgress('m', 'waitingForConnections', 0), SYNC));
  expect(text('sync-indicator-title')).toBe('Waiting for connection');

  await settle(() => emitNativeEvent(spvProgress('m', 'syncing', 0.25), SYNC));
  expect(text('sync-indicator-title')).toBe('Syncing');
  expect(text('sync-indicator-percent')).toBe('25.0%');

  await settle(() => emitNativeEvent(spvProgress('m', 'synced', 1), SYNC));
  expect(shownTestIds().has('sync-indicator')).toBe(false);
});

test('should list the masternodes and open one, whose claim is prefilled from its withdrawal keys', async () => {
  nativeModule.masternodes.mockResolvedValue(RESULTS.masternodes);
  await open('masternodes');
  await press('masternodes-button');
  expect(text('masternodes-row-0-title')).toBe('Evonode 1');

  await press('masternodes-row-0');
  expect(shownTestIds().has('screen-masternodeDetail')).toBe(true);
  const proTxHash = '12'.repeat(32);
  expect(inputValue('masternodeDetail-proTxHash-input')).toBe(proTxHash);
  expect(inputValue('masternodeProTxHashes-votingKeyId-input')).toBe('34'.repeat(20));
  expect(text('masternodeDetail-identityId')).toBe(reversedHex(proTxHash));

  nativeModule.masternodeWithdrawalKeys.mockResolvedValue(RESULTS.masternodeWithdrawalKeys);
  await press('masternodeWithdrawalKeys-button');
  expect(inputValue('masternodeWithdraw-destinationAddress-input')).toBe('yPayout');

  nativeModule.masternodeWithdraw.mockResolvedValue('900');
  await type('masternodeWithdraw-amount-input', '100');
  await press('masternodeWithdraw-button');
  await press('masternodeWithdraw-signingKey-owner');
  await type('masternodeDetail-ownerKeyIndexHint-input', '4');
  await press('masternodeWithdraw-button');

  expect(nativeCalls()).toMatchObject({
    // An omitted hint reaches native as null.
    masternodeWithdrawalKeys: [['m', 'w', proTxHash, null]],
    masternodeWithdraw: [
      ['m', 'w', proTxHash, { amount: '100', signingKey: 'transfer', destinationAddress: 'yPayout' }],
      ['m', 'w', proTxHash, { amount: '100', signingKey: 'owner', ownerKeyIndexHint: 4 }],
    ],
  });
});

test('should list the banned addresses as the reference apps word them', async () => {
  nativeModule.addressBanInfo.mockResolvedValue(RESULTS.addressBanInfo);
  await open('bannedAddresses');
  await press('addressBanInfo-button');

  expect(text('bannedAddresses-row-0')).toBe(
    `Banned · 2 ban(s) · until ${new Date(1766000000000).toISOString()} · timeout`,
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
