import * as api from '../src/index';
import type {
  NativeAddressBanInfo,
  NativeMasternode,
  NativeMasternodeWithdrawalKeys,
  NativePlatformAddressSyncEvent,
  NativeSpvSyncProgress,
  NativeSyncEvent,
} from '../src/NativeDashSdkSync';
import type {
  AddressBanInfo,
  Masternode,
  MasternodeWithdrawalKeys,
  PlatformAddressSyncEvent,
  SpvSyncProgress,
  SyncEvent,
} from '../src/index';
import { shape } from './helpers/shapes';
import { emitNativeEvent, nativeModuleOf, resetNativeModule, subscriptionCount } from './react-native-mock';
import { progress } from './cases/sync';

const M = 'manager-1';

beforeEach(() => {
  resetNativeModule();
});

describe('native shapes of DashSdkSync', () => {
  it('should keep every public result and event type within its plain native shape, field for field', () => {
    const checks = [
      shape<SyncEvent, NativeSyncEvent>(true),
      shape<SpvSyncProgress, NativeSpvSyncProgress>(true),
      shape<AddressBanInfo, NativeAddressBanInfo>(true),
      shape<PlatformAddressSyncEvent, NativePlatformAddressSyncEvent>(true),
      shape<Masternode, NativeMasternode>(true),
      shape<MasternodeWithdrawalKeys, NativeMasternodeWithdrawalKeys>(true),
    ];

    expect(checks.every(Boolean)).toBe(true);
  });
});

describe('events of DashSdkSync', () => {
  it('should deliver its events to addListener unchanged, typed as DashSdkEvent', () => {
    const spvEvent = { type: 'spvProgress', managerId: M, ...progress };
    const tipEvent = { type: 'spvTip', managerId: M, unixSeconds: null };
    const completed = {
      type: 'platformAddressSyncCompleted',
      managerId: M,
      passId: '4',
      syncUnixSeconds: '1766000000',
      walletCount: 2,
    };
    const received: api.DashSdkEvent[] = [];
    const heights: number[] = [];
    const subscription = api.addListener((event) => {
      received.push(event);
      if (event.type === 'spvProgress' && event.headers !== null) {
        // Compiles only when `SyncEvent` reached `DashSdkEvent`.
        heights.push(event.headers.currentHeight);
      }
    });

    expect(subscriptionCount('DashSdkSync')).toBe(1);
    emitNativeEvent(spvEvent, 'DashSdkSync');
    emitNativeEvent(tipEvent, 'DashSdkSync');
    emitNativeEvent(completed, 'DashSdkSync');
    subscription.remove();
    emitNativeEvent(spvEvent, 'DashSdkSync');

    expect(received).toHaveLength(3);
    expect(received[0]).toBe(spvEvent);
    expect(received[1]).toBe(tipEvent);
    expect(received[2]).toBe(completed);
    expect(heights).toStrictEqual([1_200_000]);
    expect(subscriptionCount('DashSdkSync')).toBe(0);
  });

  it('should pass the startSpv config through without copying it', async () => {
    const config = { dataDir: '/data/spv', peers: [], restrictToConfiguredPeers: false };
    nativeModuleOf('DashSdkSync').startSpv.mockResolvedValueOnce(undefined);

    await api.startSpv(M, config);

    expect(nativeModuleOf('DashSdkSync').startSpv.mock.calls[0][1]).toBe(config);
  });
});
