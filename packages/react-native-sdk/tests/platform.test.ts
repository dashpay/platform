import type {
  NativeCoreWalletStateSnapshot,
  NativeDataStatistics,
  NativeIdentitySyncConfigSnapshot,
  NativeIdentityWalletStateSnapshot,
  NativeInMemoryIdentityState,
  NativeInMemoryWalletSummary,
  NativeKeychainItem,
  NativeNodeTransitionStatus,
  NativeOwnerTransactionsInBlock,
  NativePlatformAddressProviderStateSnapshot,
  NativePlatformAddressSyncConfigSnapshot,
  NativePlatformBlocks,
  NativeProtocolVersionInfo,
  NativeSdkStatus,
  NativeStorageCount,
  NativeTrackedAssetLockSnapshot,
  NativeTransitionStatusByHash,
  NativeWalletIdentityRow,
} from '../src/NativeDashSdkPlatform';
import type {
  CoreWalletStateSnapshot,
  DataStatistics,
  IdentitySyncConfigSnapshot,
  IdentityWalletStateSnapshot,
  InMemoryIdentityState,
  InMemoryWalletSummary,
  KeychainItem,
  NodeTransitionStatus,
  OwnerTransactionsInBlock,
  PlatformAddressProviderStateSnapshot,
  PlatformAddressSyncConfigSnapshot,
  PlatformBlocks,
  ProtocolVersionInfo,
  SdkStatus,
  StorageCount,
  TrackedAssetLockSnapshot,
  TransitionStatusByHash,
  WalletIdentityRow,
} from '../src/platform';
import { shape } from './helpers/shapes';

// The public types of `platform.ts` against the plain shapes of
// `NativeDashSdkPlatform.ts`.
describe('native shapes of DashSdkPlatform', () => {
  it('should keep every public result type within its plain native shape, field for field', () => {
    const checks = [
      shape<ProtocolVersionInfo, NativeProtocolVersionInfo>(true),
      shape<PlatformBlocks, NativePlatformBlocks>(true),
      shape<OwnerTransactionsInBlock, NativeOwnerTransactionsInBlock>(true),
      shape<NodeTransitionStatus, NativeNodeTransitionStatus>(true),
      shape<TransitionStatusByHash, NativeTransitionStatusByHash>(true),
      shape<SdkStatus, NativeSdkStatus>(true),
      shape<KeychainItem, NativeKeychainItem>(true),
      shape<DataStatistics, NativeDataStatistics>(true),
      shape<StorageCount, NativeStorageCount>(true),
      shape<InMemoryWalletSummary, NativeInMemoryWalletSummary>(true),
      shape<InMemoryIdentityState, NativeInMemoryIdentityState>(true),
      shape<PlatformAddressSyncConfigSnapshot, NativePlatformAddressSyncConfigSnapshot>(true),
      shape<IdentitySyncConfigSnapshot, NativeIdentitySyncConfigSnapshot>(true),
      shape<CoreWalletStateSnapshot, NativeCoreWalletStateSnapshot>(true),
      shape<IdentityWalletStateSnapshot, NativeIdentityWalletStateSnapshot>(true),
      shape<PlatformAddressProviderStateSnapshot, NativePlatformAddressProviderStateSnapshot>(true),
      shape<TrackedAssetLockSnapshot, NativeTrackedAssetLockSnapshot>(true),
      shape<WalletIdentityRow, NativeWalletIdentityRow>(true),
    ];

    expect(checks.every(Boolean)).toBe(true);
  });
});
