/**
 * The DashPay area (`dashpay.ts`, module `DashSdkDashPay`): its public
 * result types against the plain shapes of `NativeDashSdkDashPay.ts`, and the
 * argument objects passed through unchanged.
 */
import * as api from '../src/index';
import type {
  NativeDashPayPayment,
  NativeDashPayPaymentAddressSupport,
  NativeDashPayPaymentSent,
  NativeDashPayProfileResult,
  NativeInvitationDuffsLimits,
  NativeInvitationPreview,
  NativePrivateContactReadiness,
  NativeStoredContactRequest,
  NativeStoredDashPayPayment,
  NativeStoredIgnoredSender,
  NativeStoredInvitation,
} from '../src/NativeDashSdkDashPay';
import type { NativeDashPayProfile } from '../src/NativeDashSdk';
import type {
  DashPayPayment,
  DashPayPaymentAddressSupport,
  DashPayPaymentSent,
  DashPayProfile,
  InvitationDuffsLimits,
  InvitationPreview,
  PrivateContactReadiness,
  StoredContactRequest,
  StoredDashPayPayment,
  StoredIgnoredSender,
  StoredInvitation,
} from '../src/index';
import { profileArgs } from './cases/dashpay';
import { shape } from './helpers/shapes';
import { C, I, M, W } from './helpers/forwarding';
import { nativeModuleOf, resetNativeModule } from './react-native-mock';

beforeEach(() => {
  resetNativeModule();
});

describe('native shapes of DashSdkDashPay', () => {
  it('should keep every public result type within its plain native shape, field for field', () => {
    const checks = [
      shape<DashPayProfile, NativeDashPayProfileResult>(true),
      shape<DashPayPaymentAddressSupport, NativeDashPayPaymentAddressSupport>(true),
      shape<StoredContactRequest, NativeStoredContactRequest>(true),
      shape<StoredIgnoredSender, NativeStoredIgnoredSender>(true),
      shape<PrivateContactReadiness, NativePrivateContactReadiness>(true),
      shape<DashPayPaymentSent, NativeDashPayPaymentSent>(true),
      shape<DashPayPayment, NativeDashPayPayment>(true),
      shape<StoredDashPayPayment, NativeStoredDashPayPayment>(true),
      shape<InvitationDuffsLimits, NativeInvitationDuffsLimits>(true),
      shape<InvitationPreview, NativeInvitationPreview>(true),
      shape<StoredInvitation, NativeStoredInvitation>(true),
    ];

    expect(checks.every(Boolean)).toBe(true);
  });

  it('should return profiles in the same plain shape as the first module', () => {
    expect(shape<NativeDashPayProfileResult, NativeDashPayProfile>(true)).toBe(true);
    expect(shape<NativeDashPayProfile, NativeDashPayProfileResult>(true)).toBe(true);
  });
});

describe('DashSdkDashPay arguments', () => {
  it('should pass a profile update object through without copying it', async () => {
    const native = nativeModuleOf('DashSdkDashPay');
    native.updateProfile.mockResolvedValueOnce(null);

    await api.updateProfile(M, W, profileArgs);

    expect(native.updateProfile.mock.calls[0][2]).toBe(profileArgs);
  });

  it('should pass the hidden flag of setContactInfo as the caller gave it', async () => {
    const native = nativeModuleOf('DashSdkDashPay');
    native.setContactInfo.mockResolvedValueOnce('skippedWatchOnly');
    const args = { identityId: I, contactId: C, hidden: false };

    await expect(api.setContactInfo(M, W, args)).resolves.toBe('skippedWatchOnly');

    expect(native.setContactInfo.mock.calls[0][2]).toBe(args);
    expect(native.setContactInfo.mock.calls[0][2].hidden).toBe(false);
  });

  it('should turn a native rejection of a DashPay call into a DashSdkError', async () => {
    const native = nativeModuleOf('DashSdkDashPay');
    native.claimInvitation.mockRejectedValueOnce(Object.assign(new Error('already claimed'), {
      code: api.NATIVE_ERROR_CODE,
      userInfo: {
        domain: 'wallet',
        code: 88,
        consensusCode: null,
        consensusKind: null,
        delivery: 'notSent',
        retryable: false,
        message: 'already claimed',
      },
    }));

    const failure = api.claimInvitation(M, W, {
      uri: 'dashpay://invite',
      identityIndex: 1,
      includeDashPayKeys: true,
      nowUnix: '1',
    });

    await expect(failure).rejects.toBeInstanceOf(api.DashSdkError);
    await expect(failure).rejects.toMatchObject({ domain: 'wallet', code: 88, delivery: 'notSent' });
  });
});
