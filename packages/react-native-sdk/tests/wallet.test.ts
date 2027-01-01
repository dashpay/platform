import type {
  NativeAccountBalance,
  NativeCoreAddressPrivateKey,
  NativeCoreSendOutcome,
  NativeIdentityKeyAtSlot,
  NativePendingOperation,
  NativePendingOperationKind,
  NativePendingOperationStatus,
  NativeProviderKey,
  NativeStoredAccount,
  NativeStoredCoreAddress,
  NativeStoredTransaction,
  NativeStoredTxo,
  NativeStoredWallet,
  NativeTestnetFaucetOutcome,
  NativeWalletBalance,
  NativeWalletIdentityKey,
  NativeWalletKeychainMetadata,
  NativeWalletUnlockStatus,
} from '../src/NativeDashSdkWallet';
import type {
  AccountBalance,
  CoreAddressPrivateKey,
  CoreSendOutcome,
  IdentityKeyAtSlot,
  ProviderKey,
  StoredAccount,
  StoredCoreAddress,
  StoredTransaction,
  StoredTxo,
  StoredWallet,
  TestnetFaucetOutcome,
  WalletBalance,
  WalletIdentityKey,
  WalletKeychainMetadata,
  WalletUnlockStatus,
} from '../src/wallet';
import type { PendingOperation, PendingOperationKind, PendingOperationStatus } from '../src/types';
import * as api from '../src/index';
import { isDashSdkError, NATIVE_ERROR_CODE } from '../src/index';
import { shape } from './helpers/shapes';
import { nativeModuleOf, resetNativeModule } from './react-native-mock';

describe('native shapes of DashSdkWallet', () => {
  it('should keep every public result type of wallet.ts within its plain native shape, field for field', () => {
    const checks = [
      shape<WalletKeychainMetadata, NativeWalletKeychainMetadata>(true),
      shape<StoredWallet, NativeStoredWallet>(true),
      shape<StoredAccount, NativeStoredAccount>(true),
      shape<StoredCoreAddress, NativeStoredCoreAddress>(true),
      shape<StoredTxo, NativeStoredTxo>(true),
      shape<StoredTransaction, NativeStoredTransaction>(true),
      shape<WalletIdentityKey, NativeWalletIdentityKey>(true),
      shape<AccountBalance, NativeAccountBalance>(true),
      shape<WalletBalance, NativeWalletBalance>(true),
      shape<WalletUnlockStatus, NativeWalletUnlockStatus>(true),
      shape<CoreAddressPrivateKey, NativeCoreAddressPrivateKey>(true),
      shape<ProviderKey, NativeProviderKey>(true),
      shape<CoreSendOutcome, NativeCoreSendOutcome>(true),
      shape<TestnetFaucetOutcome, NativeTestnetFaucetOutcome>(true),
      shape<IdentityKeyAtSlot, NativeIdentityKeyAtSlot>(true),
      shape<PendingOperation, NativePendingOperation>(true),
      shape<PendingOperationKind, NativePendingOperationKind>(true),
      shape<PendingOperationStatus, NativePendingOperationStatus>(true),
    ];

    expect(checks.every(Boolean)).toBe(true);
  });
});

describe('wallet calls', () => {
  beforeEach(() => {
    resetNativeModule();
  });

  it('should reject a call with the bridge error native sent', async () => {
    const userInfo = {
      domain: 'bridge',
      code: null,
      consensusCode: null,
      consensusKind: null,
      delivery: null,
      retryable: false,
      message: 'address is missing',
    };
    nativeModuleOf('DashSdkWallet').requestTestnetFaucet.mockRejectedValueOnce(
      Object.assign(new Error(userInfo.message), { code: NATIVE_ERROR_CODE, userInfo }),
    );

    const error = await api.requestTestnetFaucet('yXdUpyNT4QN2ZGHAzK9tGfV8QnGtt2WS9r').catch((e: unknown) => e);

    expect(isDashSdkError(error)).toBe(true);
    expect(error).toMatchObject({ domain: 'bridge', message: userInfo.message });
  });

  it('should hand the recipients and options of a Core payment to native as the same object', async () => {
    const args = { recipients: [{ address: 'yXdUpyNT4QN2ZGHAzK9tGfV8QnGtt2WS9r', amount: '1000' }] };
    nativeModuleOf('DashSdkWallet').sendCoreTransaction.mockResolvedValueOnce({ kind: 'accepted', txid: '11' });

    await api.sendCoreTransaction('manager-1', 'aa'.repeat(32), args);

    expect(nativeModuleOf('DashSdkWallet').sendCoreTransaction.mock.calls[0][2]).toBe(args);
  });
});
