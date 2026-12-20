/**
 * The tokens area's public result types against the plain shapes of
 * `NativeDashSdkTokens.ts`, field for field.
 */
import type {
  NativeContractGroupInfo,
  NativeIdentityTokenSyncRow,
  NativeIdentityTokenSyncSnapshot,
  NativeStoredToken,
  NativeStoredTokenBalance,
  NativeStoredTokenHistoryEvent,
  NativeTokenConfigUpdateOutcome,
  NativeTokenGroupAction,
  NativeTokenGroupActionParams,
  NativeTokenGroupActionSigner,
  NativeTokenHistoryEntry,
  NativeTokenHistoryEvent,
  NativeTokenHistoryKindIndexes,
  NativeTokenHistoryPage,
} from '../src/NativeDashSdkTokens';
import type {
  ContractGroupInfo,
  IdentityTokenSyncRow,
  IdentityTokenSyncSnapshot,
  StoredToken,
  StoredTokenBalance,
  StoredTokenHistoryEvent,
  TokenConfigUpdateOutcome,
  TokenGroupAction,
  TokenGroupActionParams,
  TokenGroupActionSigner,
  TokenHistoryEntry,
  TokenHistoryEvent,
  TokenHistoryKindIndexes,
  TokenHistoryPage,
} from '../src/tokens';
import * as api from '../src/index';
import { readSpec } from './helpers/specs';
import { shape } from './helpers/shapes';
import { nativeModuleOf, resetNativeModule } from './react-native-mock';

describe('native shapes of DashSdkTokens', () => {
  it('should keep every public result type within its plain native shape, field for field', () => {
    const checks = [
      shape<IdentityTokenSyncRow, NativeIdentityTokenSyncRow>(true),
      shape<IdentityTokenSyncSnapshot, NativeIdentityTokenSyncSnapshot>(true),
      shape<StoredToken, NativeStoredToken>(true),
      shape<StoredTokenBalance, NativeStoredTokenBalance>(true),
      shape<StoredTokenHistoryEvent, NativeStoredTokenHistoryEvent>(true),
      shape<TokenConfigUpdateOutcome, NativeTokenConfigUpdateOutcome>(true),
      shape<TokenGroupActionParams, NativeTokenGroupActionParams>(true),
      shape<TokenGroupAction, NativeTokenGroupAction>(true),
      shape<TokenGroupActionSigner, NativeTokenGroupActionSigner>(true),
      shape<TokenHistoryEvent, NativeTokenHistoryEvent>(true),
      shape<TokenHistoryEntry, NativeTokenHistoryEntry>(true),
      shape<TokenHistoryPage, NativeTokenHistoryPage>(true),
      shape<TokenHistoryKindIndexes, NativeTokenHistoryKindIndexes>(true),
      shape<ContractGroupInfo, NativeContractGroupInfo>(true),
    ];

    expect(checks.every(Boolean)).toBe(true);
  });
});

describe('the DashSdkTokens spec', () => {
  const spec = readSpec('NativeDashSdkTokens.ts');

  it('should declare the module DashSdkTokens with its methods and no emitter', () => {
    expect(spec.module).toBe('DashSdkTokens');
    expect(spec.emitters).toStrictEqual([]);
    expect(spec.methods).toEqual(
      expect.arrayContaining(['tokenTransfer', 'tokenUpdateConfig', 'registerIdentityForTokenSync', 'getTokenTotalSupply']),
    );
  });
});

describe('the start time of getTokenPreProgrammedDistributions', () => {
  beforeEach(() => {
    resetNativeModule();
  });

  it("should reject with Android's bridge error naming the 2^63 - 1 limit, unchanged", async () => {
    const message =
      'args.startTimeMs must be at most 9223372036854775807 on Android: the Kotlin SDK takes it as a signed 64-bit Long';
    nativeModuleOf('DashSdkTokens').getTokenPreProgrammedDistributions.mockRejectedValueOnce({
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

    const error = await api
      .getTokenPreProgrammedDistributions('manager-1', { tokenId: 'ee'.repeat(32), startTimeMs: '9223372036854775808' })
      .catch((reason: unknown) => reason);

    expect(error).toBeInstanceOf(api.DashSdkError);
    expect(error).toMatchObject({ domain: 'bridge', code: null, retryable: false, message });
  });
});
