import * as api from '../src/index';
import type {
  NativeAddressBanInfo,
  NativeMasternode,
  NativeMasternodeCapabilities,
  NativeMasternodeLocateMatch,
  NativeMasternodeLocateResult,
  NativeMasternodeWithdrawalKeys,
  NativePlatformAddressSyncEvent,
  NativeSpvSyncProgress,
  NativeSyncEvent,
} from '../src/NativeDashSdkSync';
import type {
  AddressBanInfo,
  Masternode,
  MasternodeCapabilities,
  MasternodeLocateMatch,
  MasternodeLocateResult,
  MasternodeWithdrawalKeys,
  PlatformAddressSyncEvent,
  SpvSyncProgress,
  SyncEvent,
} from '../src/index';
import { shape } from './helpers/shapes';
import { emitNativeEvent, nativeModuleOf, resetNativeModule, subscriptionCount } from './react-native-mock';
import {
  KEY_TEXT,
  locateResult,
  progress,
  trackedMasternode,
  trackedWithdrawArgs,
} from './cases/sync';

const M = 'manager-1';

beforeEach(() => {
  resetNativeModule();
});

describe('native shapes of DashSdkSync', () => {
  it('should keep every public result and event type within its plain native shape, field for field', () => {
    const checks = [
      shape<SyncEvent, NativeSyncEvent>(true),
      shape<SpvSyncProgress, NativeSpvSyncProgress>(true),
      shape<AddressBanInfo, NativeAddressBanInfo>(true),
      shape<PlatformAddressSyncEvent, NativePlatformAddressSyncEvent>(true),
      shape<Masternode, NativeMasternode>(true),
      shape<MasternodeWithdrawalKeys, NativeMasternodeWithdrawalKeys>(true),
      shape<MasternodeLocateMatch, NativeMasternodeLocateMatch>(true),
      shape<MasternodeLocateResult, NativeMasternodeLocateResult>(true),
      shape<MasternodeCapabilities, NativeMasternodeCapabilities>(true),
    ];

    expect(checks.every(Boolean)).toBe(true);
  });
});

describe('events of DashSdkSync', () => {
  it('should deliver its events to addListener unchanged, typed as DashSdkEvent', () => {
    const spvEvent = { type: 'spvProgress', managerId: M, ...progress };
    const tipEvent = { type: 'spvTip', managerId: M, unixSeconds: null };
    const completed = {
      type: 'platformAddressSyncCompleted',
      managerId: M,
      passId: '4',
      syncUnixSeconds: '1766000000',
      walletCount: 2,
    };
    const received: api.DashSdkEvent[] = [];
    const heights: number[] = [];
    const subscription = api.addListener((event) => {
      received.push(event);
      if (event.type === 'spvProgress' && event.headers !== null) {
        // Compiles only when `SyncEvent` reached `DashSdkEvent`.
        heights.push(event.headers.currentHeight);
      }
    });

    expect(subscriptionCount('DashSdkSync')).toBe(1);
    emitNativeEvent(spvEvent, 'DashSdkSync');
    emitNativeEvent(tipEvent, 'DashSdkSync');
    emitNativeEvent(completed, 'DashSdkSync');
    subscription.remove();
    emitNativeEvent(spvEvent, 'DashSdkSync');

    expect(received).toHaveLength(3);
    expect(received[0]).toBe(spvEvent);
    expect(received[1]).toBe(tipEvent);
    expect(received[2]).toBe(completed);
    expect(heights).toStrictEqual([1_200_000]);
    expect(subscriptionCount('DashSdkSync')).toBe(0);
  });

  it('should pass the startSpv config through without copying it', async () => {
    const config = { dataDir: '/data/spv', peers: [], restrictToConfiguredPeers: false };
    nativeModuleOf('DashSdkSync').startSpv.mockResolvedValueOnce(undefined);

    await api.startSpv(M, config);

    expect(nativeModuleOf('DashSdkSync').startSpv.mock.calls[0][1]).toBe(config);
  });
});

describe('tracked masternodes', () => {
  const sync = () => nativeModuleOf('DashSdkSync');
  const PRO_TX = trackedWithdrawArgs.proTxHash;

  /** A native rejection of `DashSdkSync` with the fields the native modules send. */
  function rejection(fields: { code: number; delivery: string | null; retryable?: boolean; message: string }) {
    return Object.assign(new Error(fields.message), {
      code: api.NATIVE_ERROR_CODE,
      userInfo: {
        domain: 'wallet',
        code: fields.code,
        consensusCode: null,
        consensusKind: null,
        delivery: fields.delivery,
        heldAssetLock: null,
        retryable: fields.retryable ?? false,
        platformRefusal: false,
        message: fields.message,
        batchIntent: null,
        batchMayStillExecute: null,
      },
    });
  }

  async function rejected(promise: Promise<unknown>): Promise<api.DashSdkError> {
    const error = await promise.then(
      () => { throw new Error('expected a rejection'); },
      (reason: unknown) => reason,
    );
    expect(error).toBeInstanceOf(api.DashSdkError);
    return error as api.DashSdkError;
  }

  it('should return a locate result as native sent it, its null fields kept as null', async () => {
    sync().locateMasternode.mockResolvedValueOnce(locateResult);

    const found = await api.locateMasternode(M, '192.0.2.7:19999', false);

    expect(found).toBe(locateResult);
    const [byKey, byHash] = found.matches;
    expect(byKey.matchedKeys).toStrictEqual(['owner', 'voting']);
    expect(byKey.inWalletId).toBeNull();
    expect(byHash.serviceAddress).toBeNull();
    expect(byHash.platformHTTPPort).toBeNull();
    expect(byHash.platformNodeId).toBeNull();
    expect(byHash.matchedKeys).toStrictEqual([]);
    expect(found.platformLookup).toBe('unavailable');
    expect(found.platformError).toBe('no available addresses');
  });

  it('should return a tracked record with the fields a refresh has not learned as null', async () => {
    sync().trackedMasternodes.mockResolvedValueOnce([{ ...trackedMasternode, label: null }]);

    const [record] = await api.trackedMasternodes(M);

    expect(record.source).toBe('tracked');
    expect(record.label).toBeNull();
    expect(record.collateralTxid).toBeNull();
    expect(record.ownerKeyHash).toBeNull();
    expect(record.ownerAddress).toBeNull();
    expect(record.payoutAddress).toBeNull();
  });

  it('should send null for a label that is omitted, undefined or null, and a given one as it is', async () => {
    sync().trackMasternode.mockResolvedValue(trackedMasternode);

    await api.trackMasternode(M, PRO_TX);
    await api.trackMasternode(M, PRO_TX, undefined);
    await api.trackMasternode(M, PRO_TX, null);
    await api.trackMasternode(M, PRO_TX, '');
    await api.trackMasternode(M, PRO_TX, ' mine ');

    expect(sync().trackMasternode.mock.calls.map((args) => args[2])).toStrictEqual([null, null, null, '', ' mine ']);
  });

  it('should pass the withdrawal arguments through without copying them, the key included', async () => {
    sync().trackedMasternodeWithdraw.mockResolvedValueOnce('1000');

    await api.trackedMasternodeWithdraw(M, trackedWithdrawArgs);

    const [manager, sent] = sync().trackedMasternodeWithdraw.mock.calls[0];
    expect(manager).toBe(M);
    expect(sent).toBe(trackedWithdrawArgs);
    expect(sync().trackedMasternodeWithdraw).toHaveBeenCalledTimes(1);
  });

  it('should make no other native call for a withdrawal, a key check or a search', async () => {
    sync().trackedMasternodeWithdraw.mockResolvedValueOnce('1000');
    sync().verifyMasternodeKey.mockResolvedValueOnce('matches');
    sync().locateMasternode.mockResolvedValueOnce(locateResult);

    await api.trackedMasternodeWithdraw(M, trackedWithdrawArgs);
    await api.verifyMasternodeKey(M, PRO_TX, 'ownerPayout', KEY_TEXT);
    await api.locateMasternode(M, KEY_TEXT, true);

    // The withdrawal does not check the key first, and nothing reads the
    // capabilities: the host decides which calls to make.
    expect(sync().verifyMasternodeKey).toHaveBeenCalledTimes(1);
    expect(sync().masternodeCapabilities).not.toHaveBeenCalled();
    expect(sync().refreshTrackedMasternode).not.toHaveBeenCalled();
  });

  it('should reject a withdrawal that may have executed with the unconfirmed code and its delivery class', async () => {
    sync().trackedMasternodeWithdraw.mockRejectedValueOnce(
      rejection({ code: 42, delivery: 'maybeSent', message: 'withdrawal unconfirmed' }),
    );

    const error = await rejected(api.trackedMasternodeWithdraw(M, trackedWithdrawArgs));

    expect(error.domain).toBe('wallet');
    expect(error.code).toBe(42);
    expect(error.delivery).toBe('maybeSent');
    expect(error.retryable).toBe(false);
    expect(error.platformRefusal).toBe(false);
  });

  // A key that does not match is the wallet's `InvalidParameter`, which Rust
  // classes not sent and not retryable: the same call cannot succeed.
  it('should reject a withdrawal with a key that does not match as not sent and not retryable', async () => {
    sync().trackedMasternodeWithdraw.mockRejectedValueOnce(
      rejection({ code: 2, delivery: 'notSent', retryable: false, message: 'the key does not match' }),
    );

    const error = await rejected(api.trackedMasternodeWithdraw(M, trackedWithdrawArgs));

    expect(error.code).toBe(2);
    expect(error.delivery).toBe('notSent');
    expect(error.retryable).toBe(false);
  });

  it('should keep a rejection without a delivery class without one: nothing is defaulted to not sent', async () => {
    sync().trackedMasternodeWithdraw.mockRejectedValueOnce(
      rejection({ code: 2, delivery: null, message: 'not a private key' }),
    );
    sync().verifyMasternodeKey.mockRejectedValueOnce(
      rejection({ code: 2, delivery: null, message: 'not a private key' }),
    );
    sync().locateMasternode.mockRejectedValueOnce(
      rejection({
        code: 46,
        delivery: null,
        message: 'the masternode list is not available yet: The client is not running',
      }),
    );

    const withdrawal = await rejected(api.trackedMasternodeWithdraw(M, trackedWithdrawArgs));
    const check = await rejected(api.verifyMasternodeKey(M, PRO_TX, 'owner', KEY_TEXT));
    const search = await rejected(api.locateMasternode(M, 'x', false));

    expect(withdrawal.delivery).toBeNull();
    expect(check.delivery).toBeNull();
    expect(check.code).toBe(2);
    expect(search.code).toBe(46);
    expect(search.delivery).toBeNull();
    expect(search.message).toBe('the masternode list is not available yet: The client is not running');
    // The message is native's, which never repeats the key or the search text.
    expect(withdrawal.message).toBe('not a private key');
  });

  it('should rethrow a rejection that is not the module\'s as it came', async () => {
    const thrown = new TypeError('roles is not an array');
    sync().masternodeCapabilities.mockRejectedValueOnce(thrown);

    await expect(api.masternodeCapabilities(['owner'])).rejects.toBe(thrown);
  });
});
