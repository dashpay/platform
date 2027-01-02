import { readFileSync } from 'fs';
import path from 'path';
import * as api from '../src/index';
import { nativeModule, nativeModuleOf, resetNativeModule } from './react-native-mock';

beforeEach(() => {
  resetNativeModule();
});

describe('errors', () => {
  it('should carry a document refusal only when native supplied its detail', () => {
    const detail: api.DocumentActionNotPermitted = {
      documentId: '00'.repeat(32),
      documentTypeName: 'page',
      action: 'replace',
      actorId: '01'.repeat(32),
      reason: 'FieldsNotGranted',
    };
    const info: api.DashSdkErrorInfo = {
      domain: 'sdk',
      code: 5,
      consensusCode: 40156,
      consensusKind: 'state',
      delivery: null,
      retryable: false,
      message: 'refused',
    };
    const read = (userInfo: api.DashSdkErrorInfo) => api.DashSdkError.fromNative({
      code: api.NATIVE_ERROR_CODE, userInfo,
    })?.documentActionNotPermitted;
    expect(read({ ...info, documentActionNotPermitted: detail })).toEqual(detail);
    expect(read(info)).toBeNull();
    expect(read({ ...info, consensusCode: 40722, documentActionNotPermitted: null })).toBeNull();
  });

  it('should read heldAssetLock and the batch fields missing from an error object as null, and platformRefusal as false', () => {
    const error = new api.DashSdkError({
      domain: 'wallet',
      code: 7,
      consensusCode: null,
      consensusKind: null,
      delivery: 'notSent',
      retryable: false,
      message: 'built without the optional fields',
    });

    expect(error.documentActionNotPermitted).toBeNull();
    expect(error.heldAssetLock).toBeNull();
    expect(error.batchIntent).toBeNull();
    expect(error.batchMayStillExecute).toBeNull();
    expect(error.platformRefusal).toBe(false);
    expect(error.refusalReceipt).toBeNull();
    expect(error.refusalStateAroundBlock).toBeNull();
  });

  it('should copy the state around the refusal\'s block as native sent it, on a settled refusal and an unconfirmed one', async () => {
    const side = (height: string, balance: string): api.BatchStateBeforeBlock => ({
      type: 'verifiedIdentity',
      identity: { identityId: 'bb'.repeat(32), balance, revision: null },
      ownerBalance: null,
      metadata: {
        height, coreChainLockedHeight: 7, epoch: 3, timeMs: '1', protocolVersion: 16, chainId: 'c',
      },
    });
    const state: api.RefusalStateAroundBlock = {
      before: side('41', '10000'),
      after: side('42', '5679'),
    };
    const settled: api.DashSdkErrorInfo = {
      domain: 'sdk',
      code: 5,
      consensusCode: 41107,
      consensusKind: 'state',
      delivery: null,
      retryable: false,
      refusalReceipt: { blockHeight: '42', code: 41107, gasUsed: '4321' },
      refusalStateAroundBlock: state,
      message: 'refused',
    };
    const unconfirmed: api.DashSdkErrorInfo = {
      ...settled,
      code: 11,
      consensusCode: null,
      consensusKind: null,
    };
    for (const userInfo of [settled, unconfirmed]) {
      nativeModule.closeManager.mockRejectedValueOnce({
        code: api.NATIVE_ERROR_CODE, message: 'refused', userInfo,
      });

      const error = await api.closeManager('manager-1').catch((reason: unknown) => reason);

      expect(error).toBeInstanceOf(api.DashSdkError);
      expect(error).toMatchObject({
        code: userInfo.code,
        consensusCode: userInfo.consensusCode,
        refusalStateAroundBlock: state,
      });
    }
    const read = api.DashSdkError.fromNative({
      code: api.NATIVE_ERROR_CODE, userInfo: { ...settled, refusalStateAroundBlock: null },
    });
    expect(read?.refusalStateAroundBlock).toBeNull();
    expect(read?.refusalReceipt).toEqual(settled.refusalReceipt);
  });

  it('should copy the refusal receipt as native sent it, on a settled refusal and an unconfirmed one', async () => {
    const receipt: api.RefusalReceipt = { blockHeight: '42', code: 41107, gasUsed: '4321' };
    const settled: api.DashSdkErrorInfo = {
      domain: 'sdk',
      code: 5,
      consensusCode: 41107,
      consensusKind: 'state',
      delivery: null,
      retryable: false,
      refusalReceipt: receipt,
      message: 'refused',
    };
    const unconfirmed: api.DashSdkErrorInfo = {
      ...settled,
      code: 11,
      consensusCode: null,
      consensusKind: null,
    };
    for (const userInfo of [settled, unconfirmed]) {
      nativeModule.closeManager.mockRejectedValueOnce({
        code: api.NATIVE_ERROR_CODE, message: 'refused', userInfo,
      });

      const error = await api.closeManager('manager-1').catch((reason: unknown) => reason);

      expect(error).toBeInstanceOf(api.DashSdkError);
      expect(error).toMatchObject({
        code: userInfo.code,
        consensusCode: userInfo.consensusCode,
        refusalReceipt: receipt,
      });
    }
    const read = api.DashSdkError.fromNative({
      code: api.NATIVE_ERROR_CODE, userInfo: { ...settled, refusalReceipt: null },
    });
    expect(read?.refusalReceipt).toBeNull();
  });

  it('should copy the state around a refused batch\'s block as native sent it', () => {
    const side = (height: string): api.BatchStateBeforeBlock => ({
      type: 'verified',
      items: [],
      batchEntries: [],
      ownerBalance: '9991',
      metadata: {
        height, coreChainLockedHeight: 7, epoch: 3, timeMs: '1', protocolVersion: 16, chainId: 'c',
      },
    });
    const state: api.RefusalStateAroundBlock = { before: side('41'), after: side('42') };
    const refusedBatch: api.DashSdkErrorInfo = {
      domain: 'wallet',
      code: null,
      consensusCode: 40722,
      consensusKind: 'state',
      delivery: null,
      retryable: false,
      refusalReceipt: { blockHeight: '42', code: 40722, gasUsed: '1200' },
      refusalStateAroundBlock: state,
      batchMayStillExecute: false,
      message: 'Batch refused',
    };

    const error = api.DashSdkError.fromNative({ code: api.NATIVE_ERROR_CODE, userInfo: refusedBatch });

    expect(error?.refusalStateAroundBlock).toEqual(state);
    expect(error?.refusalReceipt).toEqual(refusedBatch.refusalReceipt);
    expect(error?.batchMayStillExecute).toBe(false);
  });

  it('should copy the Platform refusal marker of a maybeSent rejection as native sent it', async () => {
    nativeModule.closeManager.mockRejectedValueOnce({
      code: api.NATIVE_ERROR_CODE,
      message: 'refused',
      userInfo: {
        domain: 'wallet',
        code: 99,
        consensusCode: 40706,
        consensusKind: 'state',
        delivery: 'maybeSent',
        heldAssetLock: null,
        retryable: false,
        platformRefusal: true,
        message: 'refused',
      },
    });

    const error = await api.closeManager('manager-1').catch((reason: unknown) => reason);

    expect(error).toBeInstanceOf(api.DashSdkError);
    expect(error).toMatchObject({
      consensusCode: 40706,
      delivery: 'maybeSent',
      retryable: false,
      platformRefusal: true,
    });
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

  it.each([86, 95, 96, 97])('should pass wallet code %i of a refused tip on as not sent', async (code) => {
    const rejection = {
      code: api.NATIVE_ERROR_CODE,
      message: 'tip refused',
      userInfo: {
        domain: 'wallet',
        code,
        consensusCode: null,
        consensusKind: null,
        delivery: 'notSent',
        heldAssetLock: null,
        retryable: false,
        message: 'tip refused',
      },
    };
    nativeModule.sendShieldedTip.mockRejectedValueOnce(rejection);

    const error = await api
      .sendShieldedTip('manager-1', {
        walletId: 'aa'.repeat(32),
        source: { kind: 'account', account: 0 },
        username: 'alice',
        expectedRecipient: { identityId: 'bb'.repeat(32), address: 'cc'.repeat(43) },
        amount: '1',
      })
      .catch((reason: unknown) => reason);

    expect(error).toBeInstanceOf(api.DashSdkError);
    expect(error).toMatchObject({
      domain: 'wallet', code, delivery: 'notSent', retryable: false, message: 'tip refused',
    });
  });

  it('should name the code of a payment refused while an unsettled one holds other notes', () => {
    // `PlatformWalletFFIResultCode::ErrorShieldedBalanceHeld`.
    expect(api.SHIELDED_BALANCE_HELD_ERROR_CODE).toBe(130);
  });

  it('should pass on the refusal of a payment for an earlier shielded transfer, by its named code, as not sent', async () => {
    // `PlatformWalletFFIResultCode::ErrorShieldedTransferUnresolved`.
    expect(api.SHIELDED_TRANSFER_UNRESOLVED_ERROR_CODE).toBe(133);
    nativeModule.shieldedTransfer.mockRejectedValueOnce({
      code: api.NATIVE_ERROR_CODE,
      message: 'an earlier one is not settled',
      userInfo: {
        domain: 'wallet',
        code: 133,
        consensusCode: null,
        consensusKind: null,
        delivery: 'notSent',
        heldAssetLock: null,
        retryable: false,
        message: 'an earlier one is not settled',
      },
    });

    const error = await api
      .shieldedTransfer('manager-1', {
        walletId: 'aa'.repeat(32), account: 0, recipient: 'cc'.repeat(43), amount: '1',
      })
      .catch((reason: unknown) => reason);

    expect(error).toBeInstanceOf(api.DashSdkError);
    expect(error).toMatchObject({
      domain: 'wallet',
      code: api.SHIELDED_TRANSFER_UNRESOLVED_ERROR_CODE,
      delivery: 'notSent',
      retryable: false,
      platformRefusal: false,
    });
  });

  // The retry Rust's wallet classes each refusal with (`PlatformWalletError::class`). `readNotSettled`
  // has both: it is final only for a recipient with more keys than the wallet reads.
  it.each<[keyof typeof api.KEY_EXCHANGE_ERROR_CODES, boolean]>([
    ['noShieldedFunds', false],
    ['shieldedBalanceNotKnown', true],
    ['signingKeyMissing', false],
    ['recipientUnavailable', false],
    ['pending', false],
    ['alreadyEstablished', false],
    ['readNotSettled', true],
    ['readNotSettled', false],
    ['signingTurnedOff', false],
    ['requestsUsedUp', false],
  ])(
    'should pass the key exchange refusal %s on as not sent, with retryable %s',
    async (name, retryable) => {
      const code = api.KEY_EXCHANGE_ERROR_CODES[name];
      nativeModule.syncContactRequests.mockRejectedValueOnce({
        code: api.NATIVE_ERROR_CODE,
        message: 'key exchange refused',
        userInfo: {
          domain: 'wallet',
          code,
          consensusCode: null,
          consensusKind: null,
          delivery: 'notSent',
          heldAssetLock: null,
          retryable,
          message: 'key exchange refused',
        },
      });

      const error = await api.syncContactRequests('m', 'aa'.repeat(32)).catch((reason: unknown) => reason);

      expect(error).toBeInstanceOf(api.DashSdkError);
      expect(error).toMatchObject({ domain: 'wallet', code, delivery: 'notSent', retryable });
    },
  );

  // `ErrorPrivateContactRequestPending` has two meanings, which only the class tells apart: refused
  // for another request to the contact, or this one paid for and not read back yet.
  it.each(['notSent', 'maybeSent'] as const)(
    'should pass a pending private contact request (71) on as %s, never as retryable',
    async (delivery) => {
      nativeModuleOf('DashSdkDashPay').sendKeyExchangeContactRequest.mockRejectedValueOnce({
        code: api.NATIVE_ERROR_CODE,
        message: 'a private contact request is pending',
        userInfo: {
          domain: 'wallet',
          code: 71,
          consensusCode: null,
          consensusKind: null,
          delivery,
          heldAssetLock: null,
          retryable: false,
          message: 'a private contact request is pending',
        },
      });

      const error = await api
        .sendKeyExchangeContactRequest('m', 'aa'.repeat(32), {
          account: 0, senderId: 'bb'.repeat(32), recipientId: 'cc'.repeat(32), intent: 'rotation',
        })
        .catch((reason: unknown) => reason);

      expect(error).toBeInstanceOf(api.DashSdkError);
      expect(error).toMatchObject({ domain: 'wallet', code: 71, delivery, retryable: false });
    },
  );

  it('should list every key exchange refusal in the README under its number and name', () => {
    const readme = readFileSync(path.join(__dirname, '..', 'README.md'), 'utf8');

    Object.entries(api.KEY_EXCHANGE_ERROR_CODES).forEach(([name, code]) => {
      expect(readme).toContain(`| ${code} | \`${name}\` |`);
    });
  });

  it('should number the key exchange refusals as Rust does', () => {
    const rust = readFileSync(
      path.join(__dirname, '..', '..', 'rs-platform-wallet-ffi', 'src', 'error.rs'),
      'utf8',
    );
    const codes = [...rust.matchAll(/^ {4}ErrorKeyExchange(\w+) = (\d+),$/gm)]
      .map(([, name, code]) => [name[0].toLowerCase() + name.slice(1), Number(code)]);

    expect(Object.fromEntries(codes)).toStrictEqual(api.KEY_EXCHANGE_ERROR_CODES);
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

  it('should name every lock a new payment was refused beside, in the form the acknowledgement takes', async () => {
    const locks = ['ab', 'cd'].map((byte, vout) => (
      { txid: byte.repeat(32), vout, outPointHex: `${byte.repeat(32)}:${vout}` }
    ));
    const identities = nativeModuleOf('DashSdkIdentities');
    const userInfo: api.DashSdkErrorInfo = {
      domain: 'wallet',
      code: 132,
      consensusCode: null,
      consensusKind: null,
      delivery: 'lockHeld',
      heldAssetLock: locks[0],
      unfinishedAssetLocks: locks,
      retryable: false,
      message: 'An earlier payment of the same kind is unfinished',
    };
    identities.topUpIdentityFromCore.mockRejectedValueOnce({
      code: api.NATIVE_ERROR_CODE, message: userInfo.message, userInfo,
    });
    const [M, W] = ['manager-1', 'aa'.repeat(32)];

    const error = await api
      .topUpIdentityFromCore(M, W, 'bb'.repeat(32), { amountDuffs: '100000', accountIndex: 0 })
      .catch((reason: unknown) => reason) as api.DashSdkError;

    expect(error).toBeInstanceOf(api.DashSdkError);
    expect(error.code).toBe(api.UNFINISHED_ASSET_LOCKS_ERROR_CODE);
    expect(error.unfinishedAssetLocks).toEqual(locks);
    await api.acknowledgeUnfinishedAssetLock(M, W, error.unfinishedAssetLocks![1]);
    expect(identities.acknowledgeUnfinishedAssetLock).toHaveBeenCalledWith(M, W, locks[1]);

    // Missing (an error built without the field) and `null` both read as `null`.
    for (const missing of [undefined, null]) {
      const other = new api.DashSdkError({ ...userInfo, unfinishedAssetLocks: missing });
      expect(other.unfinishedAssetLocks).toBeNull();
    }
  });

  it('should number the refusal beside unfinished asset locks as Rust does', () => {
    const rust = readFileSync(
      path.join(__dirname, '..', '..', 'rs-platform-wallet-ffi', 'src', 'error.rs'),
      'utf8',
    );
    expect(rust).toContain(`    ErrorUnfinishedAssetLocks = ${api.UNFINISHED_ASSET_LOCKS_ERROR_CODE},\n`);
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

  it('should copy the signed batch of a batch rejection and whether it may still execute', async () => {
    const batchIntent = {
      intentId: 'ab'.repeat(32),
      attempts: [{ id: 'ab'.repeat(32), form: 'split' }],
      state: { type: 'unresolved' },
      mayStillExecute: true,
      neverSent: false,
      wallet: null,
    };
    nativeModuleOf('DashSdkTokens').executeBatch.mockRejectedValueOnce({
      code: api.NATIVE_ERROR_CODE,
      message: 'The batch was signed, then the call failed: timeout',
      userInfo: {
        domain: 'wallet',
        code: null,
        consensusCode: null,
        consensusKind: null,
        delivery: null,
        retryable: false,
        batchIntent,
        batchMayStillExecute: true,
        message: 'The batch was signed, then the call failed: timeout',
      },
    });

    const error = await api
      .executeBatch('manager-1', 'aa'.repeat(32), {
        identityId: 'bb'.repeat(32),
        items: [
          { kind: 'tokenBurn', contractId: 'cc'.repeat(32), tokenPosition: 0, amount: '1' },
          { kind: 'tokenBurn', contractId: 'cc'.repeat(32), tokenPosition: 0, amount: '2' },
        ],
      })
      .catch((reason: unknown) => reason);

    expect(error).toBeInstanceOf(api.DashSdkError);
    expect(error).toMatchObject({ batchIntent, batchMayStillExecute: true });
  });

  it('should keep a null batch intent and verdict as native sent them', async () => {
    nativeModuleOf('DashSdkTokens').resolvePendingBatch.mockRejectedValueOnce({
      code: api.NATIVE_ERROR_CODE,
      message: 'intentId must be 32 bytes of hex',
      userInfo: {
        domain: 'bridge',
        code: null,
        consensusCode: null,
        consensusKind: null,
        delivery: null,
        retryable: false,
        batchIntent: null,
        batchMayStillExecute: null,
        message: 'intentId must be 32 bytes of hex',
      },
    });

    await expect(api.resolvePendingBatch('manager-1', 'aa'.repeat(32), 'bb'.repeat(32), 'ab')).rejects.toMatchObject({
      domain: 'bridge',
      batchIntent: null,
      batchMayStillExecute: null,
    });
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
