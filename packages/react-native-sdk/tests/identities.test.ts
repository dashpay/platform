/**
 * The identities area's public types against the plain shapes of
 * `NativeDashSdkIdentities.ts`, field for field, and the calls that take a
 * public type in an `UnsafeObject` argument.
 */
import type {
  NativeContractBounds,
  NativeDerivedIdentityKey,
  NativeIdentityBalanceEntry,
  NativeIdentityKey,
  NativeIdentityRemovalResult,
  NativeIdentityTopUpResult,
  NativeIdentityWithdrawal,
  NativeKeyLimitsUpdatePreview,
  NativeKeyRemainingBudget,
  NativeNewIdentityKeySet,
  NativeRegistrationKeyPreview,
  NativeStoredIdentity,
  NativeStoredIdentityKey,
  NativeTrackedAssetLock,
} from '../src/NativeDashSdkIdentities';
import type {
  ContractBounds,
  DerivedIdentityKey,
  IdentityBalanceEntry,
  IdentityKey,
  IdentityRemovalResult,
  IdentityTopUpResult,
  IdentityWithdrawal,
  KeyLimitsUpdatePreview,
  KeyRemainingBudget,
  NewIdentityKeySet,
  RegistrationKeyPreview,
  StoredIdentity,
  StoredIdentityKey,
  TrackedAssetLock,
} from '../src/identities';
import { nativeModuleOf, resetNativeModule } from './react-native-mock';
import { shape } from './helpers/shapes';
import * as api from '../src/index';

beforeEach(() => {
  resetNativeModule();
});

describe('native shapes of DashSdkIdentities', () => {
  it('should keep every public result type within its plain native shape, field for field', () => {
    const checks = [
      shape<ContractBounds, NativeContractBounds>(true),
      shape<IdentityKey, NativeIdentityKey>(true),
      shape<NewIdentityKeySet, NativeNewIdentityKeySet>(true),
      shape<DerivedIdentityKey, NativeDerivedIdentityKey>(true),
      shape<TrackedAssetLock, NativeTrackedAssetLock>(true),
      shape<StoredIdentity, NativeStoredIdentity>(true),
      shape<StoredIdentityKey, NativeStoredIdentityKey>(true),
      shape<RegistrationKeyPreview, NativeRegistrationKeyPreview>(true),
      shape<IdentityTopUpResult, NativeIdentityTopUpResult>(true),
      shape<IdentityWithdrawal, NativeIdentityWithdrawal>(true),
      shape<KeyLimitsUpdatePreview, NativeKeyLimitsUpdatePreview>(true),
      shape<KeyRemainingBudget, NativeKeyRemainingBudget>(true),
      shape<IdentityRemovalResult, NativeIdentityRemovalResult>(true),
      shape<IdentityBalanceEntry, NativeIdentityBalanceEntry>(true),
    ];

    expect(checks.every(Boolean)).toBe(true);
  });
});

describe('identities', () => {
  it('should pass a previewed key limits update back to native as the same object', async () => {
    const native = nativeModuleOf('DashSdkIdentities');
    const preview: KeyLimitsUpdatePreview = {
      identityId: 'bb'.repeat(32),
      keyId: 2,
      signingKeyId: 0,
      currentTotalBudget: null,
      currentExpiresAt: null,
      newTotalBudget: '1000',
      newExpiresAt: null,
    };
    native.previewIdentityKeyLimitsUpdate.mockResolvedValueOnce(preview);
    native.updateIdentityKeyLimitsAsReviewed.mockResolvedValueOnce(undefined);

    const reviewed = await api.previewIdentityKeyLimitsUpdate('m', 'aa'.repeat(32), {
      identityId: preview.identityId,
      keyId: 2,
      addBudget: '1000',
    });
    await api.updateIdentityKeyLimitsAsReviewed('m', 'aa'.repeat(32), reviewed);

    expect(native.updateIdentityKeyLimitsAsReviewed.mock.calls[0][2]).toBe(preview);
  });

  it('should pass the keys of a prepared key set to a registration unchanged', async () => {
    const native = nativeModuleOf('DashSdkIdentities');
    const set: NewIdentityKeySet = {
      identityIndex: 1,
      keys: [
        {
          keyId: 0,
          keyType: 0,
          purpose: 0,
          securityLevel: 0,
          publicKey: '02'.concat('ab'.repeat(32)),
          readOnly: false,
          contractBounds: { kind: 'contractGroup', id: 'cc'.repeat(32) },
          totalBudget: null,
          expiresAt: null,
        },
      ],
      takesClassicalDashPayKeys: false,
      fundingMinimumCredits: null,
    };
    native.prepareNewIdentityKeys.mockResolvedValueOnce(set);
    native.registerIdentityWithFunding.mockResolvedValueOnce('bb'.repeat(32));

    const prepared = await api.prepareNewIdentityKeys('m', 'aa'.repeat(32), 1);
    await api.registerIdentityWithFunding('m', 'aa'.repeat(32), {
      amountDuffs: '250000',
      accountIndex: 0,
      identityIndex: prepared.identityIndex,
      keys: prepared.keys,
    });

    expect(native.registerIdentityWithFunding.mock.calls[0][2].keys).toBe(set.keys);
  });

  it('should pass a prepared key set to a resume whole, with the slot that derived it', async () => {
    const native = nativeModuleOf('DashSdkIdentities');
    const set = preparedKeySet(2);
    native.prepareNewIdentityKeys.mockResolvedValueOnce(set);
    native.resumeIdentityWithAssetLock.mockResolvedValueOnce('bb'.repeat(32));

    const prepared = await api.prepareNewIdentityKeys('m', 'aa'.repeat(32), 2);
    await api.resumeIdentityWithAssetLock('m', 'aa'.repeat(32), {
      outPointTxid: 'ee'.repeat(32),
      outPointVout: 0,
      identityIndex: prepared.identityIndex,
      keySet: prepared,
    });

    const args = native.resumeIdentityWithAssetLock.mock.calls[0][2];
    expect(args.keySet).toBe(set);
    expect(args.identityIndex).toBe(2);
  });

  it('should forward a key set of another slot than identityIndex unchanged and reject with the bridge refusal', async () => {
    // The contract both native modules keep: `keySet.identityIndex` must be
    // `identityIndex`. iOS refuses a mismatch itself, because the Swift call
    // takes one slot for the lock and the keys; on Android the Kotlin SDK
    // refuses it against the tracked lock. Either way the refusal is a
    // `bridge` error before the lock is used, and TypeScript picks neither
    // slot: it forwards both as given.
    const native = nativeModuleOf('DashSdkIdentities');
    const message = 'args.keySet.identityIndex does not match args.identityIndex: '
      + 'the Swift call takes one slot for the lock and the keys';
    native.resumeIdentityWithAssetLock.mockRejectedValueOnce({
      code: api.NATIVE_ERROR_CODE,
      message,
      userInfo: {
        domain: 'bridge',
        code: null,
        consensusCode: null,
        consensusKind: null,
        delivery: null,
        retryable: false,
        message,
      },
    });
    const set = preparedKeySet(2);

    const error = await api.resumeIdentityWithAssetLock('m', 'aa'.repeat(32), {
      outPointTxid: 'ee'.repeat(32),
      outPointVout: 0,
      identityIndex: 3,
      keySet: set,
    }).catch((reason: unknown) => reason);

    expect(error).toBeInstanceOf(api.DashSdkError);
    expect(error).toMatchObject({ domain: 'bridge', code: null, retryable: false });
    const args = native.resumeIdentityWithAssetLock.mock.calls[0][2];
    expect(args.identityIndex).toBe(3);
    expect(args.keySet).toBe(set);
    expect(args.keySet.identityIndex).toBe(2);
  });
});

/** A key set as `prepareNewIdentityKeys` returns it for `identityIndex`. */
function preparedKeySet(identityIndex: number): NewIdentityKeySet {
  return {
    identityIndex,
    keys: [
      {
        keyId: 0,
        keyType: 0,
        purpose: 0,
        securityLevel: 0,
        publicKey: '02'.concat('ab'.repeat(32)),
        readOnly: false,
        contractBounds: null,
        totalBudget: null,
        expiresAt: null,
      },
    ],
    takesClassicalDashPayKeys: false,
    fundingMinimumCredits: '1000',
  };
}
