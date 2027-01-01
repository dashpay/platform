import * as api from '../src/index';
import type {
  NativeShieldedAssetLock,
  NativeShieldedEvent,
  NativeShieldedIdentityDebitRecoveryRecord,
  NativeShieldedTokenPoolBalance,
  NativeShieldedTokenSpendPreview,
  NativeShieldedTransferHold,
  NativeUnresolvedShieldedTransfer,
  NativeWalletDrainOutcome,
  NativeWalletDrainOutpoint,
  NativeWalletDrainPreview,
} from '../src/NativeDashSdkShielded';
import type {
  ShieldedAssetLock,
  ShieldedEvent,
  ShieldedIdentityDebitRecoveryRecord,
  ShieldedTokenPoolBalance,
  ShieldedTokenSpendPreview,
  ShieldedTransferHold,
  UnresolvedShieldedTransfer,
  WalletDrainOutcome,
  WalletDrainOutpoint,
  WalletDrainPreview,
} from '../src/index';
import { shape } from './helpers/shapes';
import { emitNativeEvent, resetNativeModule } from './react-native-mock';

const MODULE = 'DashSdkShielded';
const W = 'aa'.repeat(32);

describe('native shapes of DashSdkShielded', () => {
  it('should keep every public result and event type within its plain native shape, field for field', () => {
    const checks = [
      shape<ShieldedEvent, NativeShieldedEvent>(true),
      shape<ShieldedIdentityDebitRecoveryRecord, NativeShieldedIdentityDebitRecoveryRecord>(true),
      shape<ShieldedTransferHold, NativeShieldedTransferHold>(true),
      shape<UnresolvedShieldedTransfer, NativeUnresolvedShieldedTransfer>(true),
      shape<ShieldedAssetLock, NativeShieldedAssetLock>(true),
      shape<WalletDrainPreview, NativeWalletDrainPreview>(true),
      shape<WalletDrainOutcome, NativeWalletDrainOutcome>(true),
      shape<WalletDrainOutpoint, NativeWalletDrainOutpoint>(true),
      shape<ShieldedTokenPoolBalance, NativeShieldedTokenPoolBalance>(true),
      shape<ShieldedTokenSpendPreview, NativeShieldedTokenSpendPreview>(true),
    ];
    expect(checks.every(Boolean)).toBe(true);
  });
});

describe('events of DashSdkShielded', () => {
  beforeEach(() => {
    resetNativeModule();
  });

  it('should deliver the module events to addListener unchanged, beside the other modules', () => {
    const built = {
      type: 'shieldedAssetLockBuilt',
      managerId: 'manager-1',
      walletId: W,
      operationId: 'fund-1',
      txid: 'ee'.repeat(32),
      vout: 0,
      outPoint: `${'ee'.repeat(32)}:0`,
    };
    const progress = {
      type: 'shieldedSeedProgress',
      managerId: 'manager-1',
      walletId: W,
      operationId: null,
      batchIndex: '0',
      batchesTotalEstimate: '16',
      poolNotesNow: '12',
      target: '250',
    };
    const received: api.DashSdkEvent[] = [];
    const subscription = api.addListener((event) => received.push(event));

    emitNativeEvent(built, MODULE);
    emitNativeEvent(progress, MODULE);
    subscription.remove();
    emitNativeEvent(progress, MODULE);

    expect(received).toHaveLength(2);
    expect(received[0]).toBe(built);
    expect(received[1]).toBe(progress);
  });

  it('should narrow a shielded event by its type', () => {
    const listener = (event: api.DashSdkEvent): string | null => {
      if (event.type !== 'shieldedSeedProgress') {
        return null;
      }
      return `${event.poolNotesNow}/${event.target}`;
    };
    expect(
      listener({
        type: 'shieldedSeedProgress',
        managerId: 'manager-1',
        walletId: W,
        operationId: null,
        batchIndex: '1',
        batchesTotalEstimate: '16',
        poolNotesNow: '28',
        target: '250',
      }),
    ).toBe('28/250');
  });
});
