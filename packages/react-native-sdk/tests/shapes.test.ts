import type {
  NativeContactLists,
  NativeDashPayProfile,
  NativeDashPaySyncSummary,
  NativeDpnsSearchResult,
  NativeEvent,
  NativePrivateContactInfo,
  NativePrivateContactSyncReport,
  NativeReceivedShieldedPayments,
  NativeShieldedActivityEntry,
  NativeShieldedBalanceUpdate,
  NativeShieldedIdentityBalance,
  NativeShieldedTipReview,
} from '../src/NativeDashSdk';
import type {
  ContactLists,
  DashPayProfile,
  DashPaySyncSummary,
  DashSdkCoreEvent,
  DpnsSearchResult,
  PrivateContactInfo,
  PrivateContactSyncReport,
  ReceivedShieldedPayments,
  ShieldedActivityEntry,
  ShieldedBalanceUpdate,
  ShieldedIdentityBalance,
  ShieldedTipReview,
} from '../src/types';
import { shape } from './helpers/shapes';

// The public types of `core.ts` against the plain shapes of
// `NativeDashSdk.ts`. An area checks its own types the same way, in its own
// test file, with `shape` from `./helpers/shapes`.
describe('native shapes of DashSdk', () => {
  it('should keep every public result and event type within its plain native shape, field for field', () => {
    const checks = [
      shape<DashSdkCoreEvent, NativeEvent>(true),
      shape<ShieldedBalanceUpdate, NativeShieldedBalanceUpdate>(true),
      shape<ShieldedIdentityBalance, NativeShieldedIdentityBalance>(true),
      shape<ReceivedShieldedPayments, NativeReceivedShieldedPayments>(true),
      shape<ShieldedTipReview, NativeShieldedTipReview>(true),
      shape<DashPayProfile, NativeDashPayProfile>(true),
      shape<DpnsSearchResult, NativeDpnsSearchResult>(true),
      shape<ContactLists, NativeContactLists>(true),
      shape<PrivateContactInfo, NativePrivateContactInfo>(true),
      shape<PrivateContactSyncReport, NativePrivateContactSyncReport>(true),
      shape<ShieldedActivityEntry, NativeShieldedActivityEntry>(true),
      shape<DashPaySyncSummary, NativeDashPaySyncSummary>(true),
    ];

    expect(checks.every(Boolean)).toBe(true);
  });
});
