/**
 * The Platform address area (`addresses.ts`): its public types against the
 * plain shapes of `NativeDashSdkAddresses.ts`, and how its calls hand an
 * argument object or array to native. The forwarding of every call is in
 * `cases/addresses.ts`.
 */
import type {
  NativeAddressBranchState,
  NativeAddressCompactedBlockRange,
  NativeAddressBlockBalanceChanges,
  NativeAddressPublicKeyEntry,
  NativeAddressTrunkState,
  NativeAssetLockRow,
  NativePlatformAddressBalance,
  NativePlatformAddressBalanceHistory,
  NativePlatformAddressInfo,
  NativePlatformAddressInfoEntry,
  NativePlatformAddressMinAmounts,
  NativePlatformAddressRow,
  NativePlatformAddressUpdatedBalance,
  NativePlatformWithdrawalPreflight,
  NativePostQuantumAddress,
  NativePostQuantumAddressRecord,
  NativePostQuantumBalance,
} from '../src/NativeDashSdkAddresses';
import * as api from '../src/index';
import type {
  AddressBlockBalanceChanges,
  AddressBranchState,
  AddressCompactedBlockRange,
  AddressPublicKeyEntry,
  AddressTrunkState,
  AssetLockRow,
  PlatformAddressBalance,
  PlatformAddressBalanceHistory,
  PlatformAddressInfo,
  PlatformAddressInfoEntry,
  PlatformAddressMinAmounts,
  PlatformAddressRow,
  PlatformAddressUpdatedBalance,
  PlatformWithdrawalPreflight,
  PostQuantumAddress,
  PostQuantumAddressRecord,
  PostQuantumBalance,
} from '../src/index';
import { M, W } from './helpers/forwarding';
import { shape } from './helpers/shapes';
import { nativeModuleOf, resetNativeModule } from './react-native-mock';

const native = () => nativeModuleOf('DashSdkAddresses');

beforeEach(() => {
  resetNativeModule();
});

describe('native shapes of DashSdkAddresses', () => {
  it('should keep every public result type within its plain native shape, field for field', () => {
    const checks = [
      shape<PlatformAddressRow, NativePlatformAddressRow>(true),
      shape<PlatformAddressBalance, NativePlatformAddressBalance>(true),
      shape<PlatformAddressMinAmounts, NativePlatformAddressMinAmounts>(true),
      shape<PlatformAddressBalanceHistory, NativePlatformAddressBalanceHistory>(true),
      shape<PlatformAddressUpdatedBalance, NativePlatformAddressUpdatedBalance>(true),
      shape<PlatformWithdrawalPreflight, NativePlatformWithdrawalPreflight>(true),
      shape<AssetLockRow, NativeAssetLockRow>(true),
      shape<PostQuantumAddress, NativePostQuantumAddress>(true),
      shape<PostQuantumAddressRecord, NativePostQuantumAddressRecord>(true),
      shape<PostQuantumBalance, NativePostQuantumBalance>(true),
      shape<PlatformAddressInfo, NativePlatformAddressInfo>(true),
      shape<PlatformAddressInfoEntry, NativePlatformAddressInfoEntry>(true),
      shape<AddressPublicKeyEntry, NativeAddressPublicKeyEntry>(true),
      shape<AddressTrunkState, NativeAddressTrunkState>(true),
      shape<AddressBranchState, NativeAddressBranchState>(true),
      shape<AddressBlockBalanceChanges, NativeAddressBlockBalanceChanges>(true),
      shape<AddressCompactedBlockRange, NativeAddressCompactedBlockRange>(true),
    ];

    expect(checks.every(Boolean)).toBe(true);
  });
});

describe('addresses arguments', () => {
  it('should pass the outputs array through without copying it', async () => {
    const outputs = [{ addressType: 0, hash: '11'.repeat(20), credits: '1' }];
    native().transferPlatformCredits.mockResolvedValueOnce([]);

    await api.transferPlatformCredits(M, W, 0, outputs);

    expect(native().transferPlatformCredits.mock.calls[0][3]).toBe(outputs);
  });

  it('should pass the funding args object through without copying it or its recipients', async () => {
    const args = {
      amountDuffs: '1',
      fundingAccountIndex: 0,
      platformAccountIndex: 0,
      recipients: [{ addressType: 0, hash: '11'.repeat(20), credits: 'remainder' }],
    };
    native().fundPlatformAddressesFromAssetLock.mockResolvedValueOnce([]);

    await api.fundPlatformAddressesFromAssetLock(M, W, args);

    const passed = native().fundPlatformAddressesFromAssetLock.mock.calls[0][2];
    expect(passed).toBe(args);
    expect(passed.recipients).toBe(args.recipients);
  });

  it('should send an empty options object when the post-quantum options are omitted', async () => {
    native().derivePostQuantumAddresses.mockResolvedValueOnce([]);

    await api.derivePostQuantumAddresses(M, W);

    expect(native().derivePostQuantumAddresses.mock.calls[0]).toStrictEqual([M, W, {}]);
  });

  it('should turn a native rejection of an iOS-only call into a bridge DashSdkError', async () => {
    const message = 'withdrawPlatformCreditsAmount is not available on Android: the Kotlin SDK has no '
      + 'withdrawCredits(amountCredits)';
    native().withdrawPlatformCreditsAmount.mockRejectedValueOnce(
      Object.assign(new Error(message), {
        code: api.NATIVE_ERROR_CODE,
        userInfo: {
          domain: 'bridge',
          code: null,
          consensusCode: null,
          consensusKind: null,
          delivery: null,
          retryable: false,
          message,
        },
      }),
    );

    const failure = api.withdrawPlatformCreditsAmount(M, W, {
      accountIndex: 0,
      coreAddress: 'y',
      amount: '1',
      coreFeePerByte: 1,
    });

    await expect(failure).rejects.toBeInstanceOf(api.DashSdkError);
    await expect(failure).rejects.toMatchObject({ domain: 'bridge', retryable: false, message });
  });
});
