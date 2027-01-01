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
  NativeProvisionedIdentity,
  NativeRegistrationKeyPreview,
  NativeStoredIdentity,
  NativeStoredIdentityKey,
  NativeTrackedAssetLock,
  NativeUnfinishedAssetLock,
  NativeUnfinishedAssetLocksRefresh,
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
  ProvisionedIdentity,
  RegistrationKeyPreview,
  StoredIdentity,
  StoredIdentityKey,
  TrackedAssetLock,
  UnfinishedAssetLock,
  UnfinishedAssetLocksRefresh,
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
      shape<ProvisionedIdentity, NativeProvisionedIdentity>(true),
      shape<DerivedIdentityKey, NativeDerivedIdentityKey>(true),
      shape<TrackedAssetLock, NativeTrackedAssetLock>(true),
      shape<UnfinishedAssetLock, NativeUnfinishedAssetLock>(true),
      shape<UnfinishedAssetLocksRefresh, NativeUnfinishedAssetLocksRefresh>(true),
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

  it.each([
    ['classical DashPay', 'prepareClassicalDashPayKeys', classicalDashPayRows],
    ['key exchange', 'prepareKeyExchangeKeys', keyExchangeRows],
  ] as const)('should pass the prepared %s keys to an identity update unchanged', async (_kind, prepare, rowsOf) => {
    const native = nativeModuleOf('DashSdkIdentities');
    const rows = rowsOf();
    native[prepare].mockResolvedValueOnce(rows);
    native.updateIdentity.mockResolvedValueOnce(undefined);

    const prepared = await api[prepare]('m', 'aa'.repeat(32), 'bb'.repeat(32));
    await api.updateIdentity('m', 'aa'.repeat(32), 'bb'.repeat(32), {
      addPublicKeys: prepared,
      disablePublicKeyIds: [],
    });

    const args = native.updateIdentity.mock.calls[0][3];
    expect(args.addPublicKeys).toBe(rows);
    expect(args.addPublicKeys).toStrictEqual(rowsOf());
  });

  it("should reject a preparation of classical DashPay keys with the wallet's refusal unchanged", async () => {
    const native = nativeModuleOf('DashSdkIdentities');
    const message = 'the network would refuse the keys in an identity update';
    native.prepareClassicalDashPayKeys.mockRejectedValueOnce({
      code: api.NATIVE_ERROR_CODE,
      message,
      userInfo: {
        domain: 'wallet',
        code: 119,
        consensusCode: null,
        consensusKind: null,
        delivery: 'notSent',
        heldAssetLock: null,
        retryable: false,
        message,
      },
    });

    const error = await api
      .prepareClassicalDashPayKeys('m', 'aa'.repeat(32), 'bb'.repeat(32))
      .catch((reason: unknown) => reason);

    expect(error).toBeInstanceOf(api.DashSdkError);
    expect(error).toMatchObject({ domain: 'wallet', code: 119, delivery: 'notSent', retryable: false });
  });

  it("should register a provisioned identity's keys at the slot the wallet picked, unchanged", async () => {
    const native = nativeModuleOf('DashSdkIdentities');
    const provisioned: ProvisionedIdentity = {
      identityIndex: 7,
      keys: preparedKeySet(7).keys,
      takesClassicalDashPayKeys: false,
      includesClassicalDashPayKeys: false,
      fundingMinimumCredits: '210000',
    };
    native.provisionNewIdentity.mockResolvedValueOnce(provisioned);
    native.registerIdentityFromAddresses.mockResolvedValueOnce('bb'.repeat(32));

    const identity = await api.provisionNewIdentity('m', 'aa'.repeat(32), { withClassicalDashPayKeys: true });
    await api.registerIdentityFromAddresses('m', 'aa'.repeat(32), {
      accountIndex: 0,
      amountCredits: identity.fundingMinimumCredits,
      identityIndex: identity.identityIndex,
      keys: identity.keys,
    });

    // The option reaches native as given; the wallet, not this package,
    // decides whether the pair is added.
    expect(native.provisionNewIdentity.mock.calls[0][2]).toStrictEqual({ withClassicalDashPayKeys: true });
    const args = native.registerIdentityFromAddresses.mock.calls[0][2];
    expect(args.identityIndex).toBe(7);
    expect(args.keys).toBe(provisioned.keys);
  });

  it("should reject a provisioning with the wallet's error unchanged", async () => {
    const native = nativeModuleOf('DashSdkIdentities');
    native.provisionNewIdentity.mockRejectedValueOnce({
      code: api.NATIVE_ERROR_CODE,
      message: 'the network protocol version is not supported',
      userInfo: {
        domain: 'wallet',
        code: 81,
        consensusCode: null,
        consensusKind: null,
        delivery: 'notSent',
        heldAssetLock: null,
        retryable: false,
        message: 'the network protocol version is not supported',
      },
    });

    const error = await api
      .provisionNewIdentity('m', 'aa'.repeat(32), { withClassicalDashPayKeys: false })
      .catch((reason: unknown) => reason);

    expect(error).toBeInstanceOf(api.DashSdkError);
    expect(error).toMatchObject({ domain: 'wallet', code: 81, delivery: 'notSent', retryable: false });
  });

  it('should give back the slot a provisioning picked, by its index, and pass on what the wallet answers', async () => {
    const native = nativeModuleOf('DashSdkIdentities');
    native.provisionNewIdentity.mockResolvedValueOnce({
      identityIndex: 5,
      keys: preparedKeySet(5).keys,
      takesClassicalDashPayKeys: false,
      includesClassicalDashPayKeys: false,
      fundingMinimumCredits: '210000',
    });
    native.releaseProvisionedIdentitySlot.mockResolvedValueOnce(true).mockResolvedValueOnce(false);

    const identity = await api.provisionNewIdentity('m', 'aa'.repeat(32), { withClassicalDashPayKeys: false });
    const released = await api.releaseProvisionedIdentitySlot('m', 'aa'.repeat(32), identity.identityIndex);
    // A second release finds no hold: the wallet says so, this package passes it on.
    const again = await api.releaseProvisionedIdentitySlot('m', 'aa'.repeat(32), identity.identityIndex);

    expect(native.releaseProvisionedIdentitySlot.mock.calls).toStrictEqual([
      ['m', 'aa'.repeat(32), 5],
      ['m', 'aa'.repeat(32), 5],
    ]);
    expect([released, again]).toStrictEqual([true, false]);
  });

  it('should pass a prepared key set to a resume whole, as its one slot', async () => {
    const native = nativeModuleOf('DashSdkIdentities');
    const set = preparedKeySet(2);
    native.prepareNewIdentityKeys.mockResolvedValueOnce(set);
    native.resumeIdentityWithAssetLock.mockResolvedValueOnce('bb'.repeat(32));

    const prepared = await api.prepareNewIdentityKeys('m', 'aa'.repeat(32), 2);
    await api.resumeIdentityWithAssetLock('m', 'aa'.repeat(32), {
      outPointTxid: 'ee'.repeat(32),
      outPointVout: 0,
      keySet: prepared,
    });

    // The key set's slot is the only one sent: no separate slot argument
    // exists, so no mismatch can be expressed.
    const args = native.resumeIdentityWithAssetLock.mock.calls[0][2];
    expect(args).toStrictEqual({ outPointTxid: 'ee'.repeat(32), outPointVout: 0, keySet: set });
    expect(args.keySet).toBe(set);
    expect(args.keySet.identityIndex).toBe(2);
  });

  it("should reject a resume with the wallet's refusal of keys not derived at the lock's slot unchanged", async () => {
    const native = nativeModuleOf('DashSdkIdentities');
    const heldAssetLock = { txid: 'ee'.repeat(32), vout: 0, outPointHex: `${'ee'.repeat(32)}:0` };
    const message = `{"outPoint":"${'ee'.repeat(32)}:0","identityIndex":2,"keyIds":[0]}`;
    native.resumeIdentityWithAssetLock.mockRejectedValueOnce({
      code: api.NATIVE_ERROR_CODE,
      message,
      userInfo: {
        domain: 'wallet',
        code: 115,
        consensusCode: null,
        consensusKind: null,
        delivery: 'lockHeld',
        heldAssetLock,
        retryable: false,
        message,
      },
    });

    const error = await api
      .resumeIdentityWithAssetLock('m', 'aa'.repeat(32), {
        outPointTxid: 'ee'.repeat(32),
        outPointVout: 0,
        keySet: preparedKeySet(2),
      })
      .catch((reason: unknown) => reason);

    // Rust's refusal and class, unchanged: this package checks nothing itself.
    expect(error).toBeInstanceOf(api.DashSdkError);
    expect(error).toMatchObject({
      domain: 'wallet',
      code: 115,
      delivery: 'lockHeld',
      heldAssetLock,
      retryable: false,
    });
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

/** The classical DashPay pair, as `prepareClassicalDashPayKeys` returns it for an identity with keys 0 to 5. */
function classicalDashPayRows(): IdentityKey[] {
  return [1, 2].map((purpose) => ({
    keyId: 5 + purpose,
    keyType: 0,
    purpose,
    securityLevel: 3,
    publicKey: '02'.concat(`c${purpose}`.repeat(32)),
    readOnly: false,
    contractBounds: {
      kind: 'singleContractDocumentType',
      id: 'cc'.repeat(32),
      documentTypeName: 'contactRequest',
    },
    totalBudget: null,
    expiresAt: null,
  }));
}

/** The keys for key exchanges, as `prepareKeyExchangeKeys` returns them for an identity with keys 0 to 5. */
function keyExchangeRows(): IdentityKey[] {
  return [
    { keyId: 6, keyType: 13, purpose: 2, publicKey: '04'.repeat(1233) },
    { keyId: 7, keyType: 10, purpose: 0, publicKey: '03'.repeat(49) },
  ].map((role) => ({
    ...role,
    securityLevel: 3,
    readOnly: false,
    contractBounds: {
      kind: 'singleContractDocumentType',
      id: 'dd'.repeat(32),
      documentTypeName: 'keyExchange',
    },
    totalBudget: null,
    expiresAt: null,
  }));
}
