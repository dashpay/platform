import type {
  NativeContactLists,
  NativeDashPayProfile,
  NativeDashPaySyncSummary,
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
  DashPaySyncSummary,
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

/** Every key of every variant of `T`. `keyof` alone gives a union only its common keys. */
type KeysOfEveryVariant<T> = T extends unknown ? keyof T : never;

/**
 * `true` when the public type `P` and the plain native shape `N` name the same
 * fields. `Fits` alone lets a field stay in `P` after it left `N`, since an
 * extra property is still assignable; this fails type-checking for a field
 * either side has and the other lacks.
 */
type SameKeys<P, N> = [KeysOfEveryVariant<P>] extends [keyof N]
  ? ([keyof N] extends [KeysOfEveryVariant<P>] ? true : never)
  : never;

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
      Fits<DashPaySyncSummary, NativeDashPaySyncSummary>,
    ] = [true, true, true, true, true, true, true, true, true, true, true];

    expect(checks.every(Boolean)).toBe(true);
  });

  it('should name the same fields in every public type and its plain native shape', () => {
    const checks: [
      SameKeys<DashSdkEvent, NativeEvent>,
      SameKeys<ShieldedBalanceUpdate, NativeShieldedBalanceUpdate>,
      SameKeys<ShieldedIdentityBalance, NativeShieldedIdentityBalance>,
      SameKeys<ShieldedTipReview, NativeShieldedTipReview>,
      SameKeys<DashPayProfile, NativeDashPayProfile>,
      SameKeys<DpnsSearchResult, NativeDpnsSearchResult>,
      SameKeys<ContactLists, NativeContactLists>,
      SameKeys<PrivateContactInfo, NativePrivateContactInfo>,
      SameKeys<PrivateContactSyncReport, NativePrivateContactSyncReport>,
      SameKeys<ShieldedActivityEntry, NativeShieldedActivityEntry>,
      SameKeys<DashPaySyncSummary, NativeDashPaySyncSummary>,
      SameKeys<OpenManagerOptions, NativeOpenManagerOptions>,
      SameKeys<SendShieldedTipArgs, NativeSendShieldedTipArgs>,
    ] = [true, true, true, true, true, true, true, true, true, true, true, true, true];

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
