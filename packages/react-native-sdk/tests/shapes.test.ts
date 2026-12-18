import type {
  NativeContactLists,
  NativeDashPayProfile,
  NativeDpnsSearchResult,
  NativeEvent,
  NativeOpenManagerOptions,
  NativePrivateContactInfo,
  NativePrivateContactSyncReport,
  NativeSendShieldedTipArgs,
  NativeShieldedActivityEntry,
  NativeShieldedBalanceUpdate,
  NativeShieldedIdentityBalance,
  NativeShieldedTipReview,
} from '../src/NativeDashSdk';
import type {
  ContactLists,
  DashPayProfile,
  DashSdkEvent,
  DpnsSearchResult,
  OpenManagerOptions,
  PrivateContactInfo,
  PrivateContactSyncReport,
  SendShieldedTipArgs,
  ShieldedActivityEntry,
  ShieldedBalanceUpdate,
  ShieldedIdentityBalance,
  ShieldedTipReview,
} from '../src/types';

/**
 * `true` when every variant of the public type `P` fits the plain native shape
 * `N`: each field exists there with a compatible type. `index.ts` exposes a
 * native result as `P` by a type assertion alone, so this is what keeps the two
 * files in step. A mismatch fails type-checking (`npm run typecheck`, and
 * ts-jest when this file runs).
 */
type Fits<P, N> = [P] extends [N] ? true : never;

describe('native shapes', () => {
  it('should keep every public result and event type within its plain native shape', () => {
    const checks: [
      Fits<DashSdkEvent, NativeEvent>,
      Fits<ShieldedBalanceUpdate, NativeShieldedBalanceUpdate>,
      Fits<ShieldedIdentityBalance, NativeShieldedIdentityBalance>,
      Fits<ShieldedTipReview, NativeShieldedTipReview>,
      Fits<DashPayProfile, NativeDashPayProfile>,
      Fits<DpnsSearchResult, NativeDpnsSearchResult>,
      Fits<ContactLists, NativeContactLists>,
      Fits<PrivateContactInfo, NativePrivateContactInfo>,
      Fits<PrivateContactSyncReport, NativePrivateContactSyncReport>,
      Fits<ShieldedActivityEntry, NativeShieldedActivityEntry>,
    ] = [true, true, true, true, true, true, true, true, true, true];

    expect(checks.every(Boolean)).toBe(true);
  });

  it('should pass public argument types to the native spec without conversion', () => {
    const checks: [
      Fits<OpenManagerOptions, NativeOpenManagerOptions>,
      Fits<SendShieldedTipArgs, NativeSendShieldedTipArgs>,
    ] = [true, true];

    expect(checks.every(Boolean)).toBe(true);
  });
});
