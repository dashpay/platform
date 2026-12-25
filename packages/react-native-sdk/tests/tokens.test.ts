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

describe('a group position the SDK refuses', () => {
  beforeEach(() => {
    resetNativeModule();
  });

  it("should reject with the SDK's own refusal, unchanged", async () => {
    const message = 'groupContractPosition must be in 0..=65535, got 70000';
    nativeModuleOf('DashSdkTokens').getGroupInfo.mockRejectedValueOnce({
      code: api.NATIVE_ERROR_CODE,
      message,
      userInfo: {
        domain: 'sdk',
        code: 1,
        consensusCode: null,
        consensusKind: null,
        delivery: null,
        retryable: false,
        message,
      },
    });

    const error = await api.getGroupInfo('manager-1', 'ee'.repeat(32), 70000).catch((reason: unknown) => reason);

    expect(error).toBeInstanceOf(api.DashSdkError);
    expect(error).toMatchObject({ domain: 'sdk', code: 1, retryable: false, message });
  });
});
