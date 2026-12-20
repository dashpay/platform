import * as api from '../src/index';
import { nativeModule, nativeModuleOf, resetNativeModule } from './react-native-mock';

beforeEach(() => {
  resetNativeModule();
});

describe('errors', () => {
  it('should read a heldAssetLock missing from an error object as null', () => {
    const error = new api.DashSdkError({
      domain: 'wallet',
      code: 7,
      consensusCode: null,
      consensusKind: null,
      delivery: 'notSent',
      retryable: false,
      message: 'built without heldAssetLock',
    });

    expect(error.heldAssetLock).toBeNull();
  });

  it('should keep a null code and delivery as native sent them', async () => {
    nativeModule.closeManager.mockRejectedValueOnce({
      code: api.NATIVE_ERROR_CODE,
      message: 'unknown manager id',
      userInfo: {
        domain: 'bridge',
        code: null,
        consensusCode: null,
        consensusKind: null,
        delivery: null,
        heldAssetLock: null,
        retryable: false,
        message: 'unknown manager id',
      },
    });

    await expect(api.closeManager('missing')).rejects.toMatchObject({
      domain: 'bridge',
      code: null,
      consensusCode: null,
      consensusKind: null,
      delivery: null,
      heldAssetLock: null,
      retryable: false,
      message: 'unknown manager id',
    });
  });

  it('should copy the held asset lock of a lockHeld rejection as native sent it', async () => {
    const heldAssetLock = { txid: 'ab'.repeat(32), vout: 0, outPointHex: `${'ab'.repeat(32)}:0` };
    nativeModuleOf('DashSdkAddresses').fundPlatformAddressesFromAssetLock.mockRejectedValueOnce({
      code: api.NATIVE_ERROR_CODE,
      message: 'asset lock proof wait timed out',
      userInfo: {
        domain: 'wallet',
        code: 20,
        consensusCode: null,
        consensusKind: null,
        delivery: 'lockHeld',
        heldAssetLock,
        retryable: false,
        message: 'asset lock proof wait timed out',
      },
    });

    const error = await api
      .fundPlatformAddressesFromAssetLock('manager-1', 'aa'.repeat(32), {
        amountDuffs: '100000',
        fundingAccountIndex: 0,
        platformAccountIndex: 0,
        recipients: [{ addressType: 0, hash: '11'.repeat(20), credits: api.FUNDING_REMAINDER }],
      })
      .catch((reason: unknown) => reason);

    expect(error).toBeInstanceOf(api.DashSdkError);
    expect(error).toMatchObject({ delivery: 'lockHeld', heldAssetLock });
  });

  it('should turn a rejection of an area module into a DashSdkError too', async () => {
    nativeModuleOf('DashSdkWallet').validateMnemonic.mockRejectedValueOnce({
      code: api.NATIVE_ERROR_CODE,
      message: 'not available on Android: the Kotlin SDK has no Mnemonic.validate',
      userInfo: {
        domain: 'bridge',
        code: null,
        consensusCode: null,
        consensusKind: null,
        delivery: null,
        retryable: false,
        message: 'not available on Android: the Kotlin SDK has no Mnemonic.validate',
      },
    });

    const error = await api.validateMnemonic('words').catch((reason: unknown) => reason);

    expect(error).toBeInstanceOf(api.DashSdkError);
    expect(error).toMatchObject({ domain: 'bridge', code: null, retryable: false });
  });

  it('should rethrow a rejection without the module error code unchanged', async () => {
    const other = Object.assign(new Error('something else'), { code: 'E_OTHER', userInfo: { domain: 'wallet' } });
    nativeModule.loadWallets.mockRejectedValueOnce(other);

    await expect(api.loadWallets('manager-1')).rejects.toBe(other);
  });

  it('should rethrow an error thrown synchronously by native unchanged', async () => {
    const thrown = new TypeError('Expected argument 0 to be a String');
    nativeModule.loadWallets.mockImplementationOnce(() => { throw thrown; });

    await expect(api.loadWallets('manager-1')).rejects.toBe(thrown);
  });

  it('should read nothing from values that are not module rejections', () => {
    expect(api.DashSdkError.fromNative(undefined)).toBeNull();
    expect(api.DashSdkError.fromNative('DASH_SDK_ERROR')).toBeNull();
    expect(api.DashSdkError.fromNative({ code: api.NATIVE_ERROR_CODE })).toBeNull();
    expect(api.isDashSdkError(new Error('plain'))).toBe(false);
  });
});
