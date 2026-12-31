/**
 * The shielded area's screens beyond one press per call: the app logic they
 * keep (outpoints, held drain ids, the denominations), the progress the fund
 * and seed screens show from events, the rows of their lists with the detail
 * a row opens, and the fill-ins a row's action makes.
 *
 * @format
 */

import { NATIVE_ERROR_CODE } from '@dashevo/react-native-sdk';
import {
  inputValue,
  open,
  output,
  press,
  renderApp,
  settle,
  shownTestIds,
  text,
  type,
  unmountApp,
} from '../jest/harness';
import {
  emitNativeEvent,
  nativeCalls,
  nativeModule,
  resetNativeModule,
} from '../jest/nativeDashSdkMock';
import {
  drainStore,
  isVisibleAsResumable,
  newOperationId,
  operationIdFromHex,
  parseOutPoint,
} from '../src/screens/shielded/shieldedLogic';

const WALLET = 'aa'.repeat(32);
const RECIPIENT = 'ef'.repeat(43);
const DISPLAY_TXID = `${'00'.repeat(31)}ff`;
const UUID_PATTERN =
  /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;

function deferred<T>(): {
  promise: Promise<T>;
  resolve: (value: T) => void;
  reject: (error: unknown) => void;
} {
  let resolve!: (value: T) => void;
  let reject!: (error: unknown) => void;
  const promise = new Promise<T>((yes, no) => {
    resolve = yes;
    reject = no;
  });
  return { promise, resolve, reject };
}

beforeEach(async () => {
  resetNativeModule();
  drainStore.reset();
  await renderApp();
  await type('session-managerId-input', 'm');
  await type('session-walletId-input', WALLET);
  await type('session-identityId-input', 'i');
});

afterEach(unmountApp);

describe('app logic', () => {
  test('should turn a stored outpoint into the display-order txid and output index the resume takes', () => {
    expect(parseOutPoint(`${DISPLAY_TXID}:3`)).toStrictEqual({
      txid: DISPLAY_TXID,
      vout: 3,
    });
    expect(parseOutPoint(`${DISPLAY_TXID.toUpperCase()}:0`)?.txid).toBe(DISPLAY_TXID);
    expect(parseOutPoint('abc:0')).toBeNull();
    expect(parseOutPoint(DISPLAY_TXID)).toBeNull();
  });

  test('should list statuses 1 to 3 and 5 as resumable, as the reference apps do', () => {
    expect([0, 1, 2, 3, 4, 5, 6].filter(isVisibleAsResumable)).toStrictEqual([
      1, 2, 3, 5,
    ]);
  });

  test('should mint version 4 UUIDs and read a stored 16-byte operation id as one', () => {
    const minted = new Set(Array.from({ length: 50 }, newOperationId));
    expect(minted.size).toBe(50);
    minted.forEach(id => expect(id).toMatch(UUID_PATTERN));
    expect(operationIdFromHex('6F1C2B0E8D3A4B5C9E7F0A1B2C3D4E5F')).toBe(
      '6f1c2b0e-8d3a-4b5c-9e7f-0a1b2c3d4e5f',
    );
    expect(operationIdFromHex('00')).toBeNull();
    expect(operationIdFromHex(null)).toBeNull();
  });
});

describe('fund from Core', () => {
  test('should show the built lock of its own call as progress, then the submission', async () => {
    const call = deferred<null>();
    nativeModule.shieldedFundFromAssetLock.mockReturnValue(call.promise);
    await open('shieldedFund');
    await type('shieldedFundFromAssetLock-amountDuffs-input', '100000');
    await type('shieldedFundFromAssetLock-recipient-input', RECIPIENT);
    await type('shieldedFundFromAssetLock-operationId-input', 'fund-1');

    await press('shieldedFundFromAssetLock-button');
    expect(nativeCalls().shieldedFundFromAssetLock).toStrictEqual([
      [
        'm',
        {
          walletId: WALLET,
          fundingAccount: 0,
          amountDuffs: '100000',
          recipient: RECIPIENT,
          operationId: 'fund-1',
        },
      ],
    ]);
    expect(text('shieldedFundFromAssetLock-progress')).toBe(
      'progress: building the asset lock',
    );

    const built = {
      type: 'shieldedAssetLockBuilt',
      managerId: 'm',
      walletId: WALLET,
      txid: DISPLAY_TXID,
      vout: 0,
      outPoint: `${DISPLAY_TXID}:0`,
    };
    await settle(() =>
      emitNativeEvent({ ...built, operationId: 'another' }, 'DashSdkShielded'),
    );
    expect(text('shieldedFundFromAssetLock-progress')).toBe(
      'progress: building the asset lock',
    );
    await settle(() =>
      emitNativeEvent({ ...built, operationId: 'fund-1' }, 'DashSdkShielded'),
    );
    expect(text('shieldedFundFromAssetLock-progress')).toContain(
      `asset lock ${DISPLAY_TXID}:0 built`,
    );

    await settle(() => call.resolve(null));
    expect(text('shieldedFundFromAssetLock-progress')).toBe(
      'progress: submitted: the note arrives with a later shielded sync',
    );
    expect(output('shieldedFundFromAssetLock')).toStrictEqual({
      call: 1,
      ok: true,
      value: null,
    });
  });

  test('should say a held lock is resumed, not funded again', async () => {
    nativeModule.shieldedFundFromAssetLock.mockRejectedValue(
      Object.assign(new Error('lock held'), {
        code: NATIVE_ERROR_CODE,
        userInfo: {
          domain: 'wallet',
          code: 30,
          consensusCode: null,
          consensusKind: null,
          delivery: 'lockHeld',
          retryable: false,
          message: 'lock held',
        },
      }),
    );
    await open('shieldedFund');
    await press('shieldedFundFromAssetLock-button');
    expect(text('shieldedFundFromAssetLock-progress')).toBe(
      'progress: failed: an asset lock is held. Resume it from Pending fundings; do not fund again.',
    );
    expect(output('shieldedFundFromAssetLock')).toMatchObject({
      ok: false,
      error: { delivery: 'lockHeld' },
    });
  });

  test("should say Platform refused a maybeSent funding the package marked, and when not marked that it may still execute", async () => {
    const rejection = (platformRefusal: boolean) =>
      Object.assign(new Error('refused'), {
        code: NATIVE_ERROR_CODE,
        userInfo: {
          domain: 'wallet',
          code: 99,
          consensusCode: 40706,
          consensusKind: 'state',
          delivery: 'maybeSent',
          retryable: false,
          platformRefusal,
          message: 'refused',
        },
      });
    nativeModule.shieldedFundFromAssetLock.mockRejectedValueOnce(rejection(true));
    await open('shieldedFund');
    await press('shieldedFundFromAssetLock-button');
    expect(text('shieldedFundFromAssetLock-progress')).toBe(
      'progress: failed: Platform refused this (consensus error code 40706). Check before trying again.',
    );
    expect(output('shieldedFundFromAssetLock')).toMatchObject({
      ok: false,
      error: { delivery: 'maybeSent', consensusCode: 40706, platformRefusal: true },
    });

    nativeModule.shieldedFundFromAssetLock.mockRejectedValueOnce(rejection(false));
    await press('shieldedFundFromAssetLock-button');
    expect(text('shieldedFundFromAssetLock-progress')).toBe(
      'progress: failed, but it may still execute: do not fund again. A later sync shows the note.',
    );
  });

  test("should fill the drain's minimums from the preview and hold its id before the drain", async () => {
    nativeModule.shieldedWalletDrainPreview.mockResolvedValue({
      status: 'inputLimitMayBeExceeded',
      candidateInputCount: '900',
      candidateBalanceDuffs: '250000',
      poolFeeCredits: '5000000',
      estimatedL1FeeDuffs: null,
      estimatedRecipientCredits: '244774000',
      estimatedLockDuffs: '249774',
    });
    nativeModule.shieldedFundFromWalletDrain.mockImplementation(() => {
      // The id is held before the call is made.
      expect(drainStore.all()).toHaveLength(1);
      return Promise.resolve({ state: 'pending', outpoint: null, error: null });
    });
    await open('shieldedFund');
    await type('shieldedWalletDrainPreview-fundingAccount-input', '1');
    await press('shieldedWalletDrainPreview-button');
    expect(inputValue('shieldedFundFromWalletDrain-minimumLockDuffs-input')).toBe(
      '249774',
    );
    expect(
      inputValue('shieldedFundFromWalletDrain-minimumRecipientCredits-input'),
    ).toBe('244774000');
    expect(inputValue('shieldedFundFromWalletDrain-fundingAccount-input')).toBe('1');
    await press('walletDrainPreviewAllowsStart-button');
    expect(nativeCalls().walletDrainPreviewAllowsStart).toStrictEqual([
      ['inputLimitMayBeExceeded'],
    ]);

    const operationId = inputValue('shieldedFundFromWalletDrain-operationId-input');
    expect(operationId).toMatch(UUID_PATTERN);
    await type('shieldedFundFromWalletDrain-recipient-input', RECIPIENT);
    await press('shieldedFundFromWalletDrain-button');
    expect(nativeCalls().shieldedFundFromWalletDrain).toStrictEqual([
      [
        'm',
        {
          walletId: WALLET,
          operationId,
          fundingAccount: 1,
          recipient: RECIPIENT,
          minimumLockDuffs: '249774',
          minimumRecipientCredits: '244774000',
        },
      ],
    ]);
    expect(drainStore.all()).toMatchObject([
      { operationId, lastRead: 'pending', outpoint: null },
    ]);

    await press('shieldedFundFromWalletDrain-newOperationId-button');
    expect(inputValue('shieldedFundFromWalletDrain-operationId-input')).not.toBe(
      operationId,
    );
  });

  test('should show the progress of the funding with its evidence and the evidence it resolved with', async () => {
    const call = deferred<unknown>();
    nativeModule.shieldedFundFromAssetLockWithWaitResult.mockReturnValue(call.promise);
    await open('shieldedFund');
    await type('shieldedFundFromAssetLock-amountDuffs-input', '100000');
    await type('shieldedFundFromAssetLock-recipient-input', RECIPIENT);
    await type('shieldedFundFromAssetLock-operationId-input', 'fund-2');

    await press('shieldedFundFromAssetLockWithWaitResult-button');
    // The same arguments as the plain funding, from the fields they share.
    expect(nativeCalls().shieldedFundFromAssetLock).toBeUndefined();
    expect(nativeCalls().shieldedFundFromAssetLockWithWaitResult).toStrictEqual([
      [
        'm',
        {
          walletId: WALLET,
          fundingAccount: 0,
          amountDuffs: '100000',
          recipient: RECIPIENT,
          operationId: 'fund-2',
        },
      ],
    ]);
    await settle(() =>
      emitNativeEvent(
        {
          type: 'shieldedAssetLockBuilt',
          managerId: 'm',
          walletId: WALLET,
          operationId: 'fund-2',
          txid: DISPLAY_TXID,
          vout: 0,
          outPoint: `${DISPLAY_TXID}:0`,
        },
        'DashSdkShielded',
      ),
    );
    expect(text('shieldedFundFromAssetLock-progress')).toContain(`asset lock ${DISPLAY_TXID}:0 built`);

    // The normal result: one waited shield_from_asset_lock step.
    const evidence = {
      kind: 'available',
      steps: [
        {
          step: 'shield_from_asset_lock',
          wait: {
            kind: 'waited',
            evidence: {
              guarantee: { type: 'affectedState' },
              executionProved: true,
              ownerBalance: null,
              metadata: {
                height: '50',
                coreChainLockedHeight: 7,
                epoch: 3,
                timeMs: '1800000000050',
                protocolVersion: 16,
                chainId: 'd',
              },
              receipt: { blockHeight: '50', code: 0, gasUsed: '2100' },
              stateBeforeBlock: { type: 'notInResponse' },
            },
          },
        },
      ],
    };
    await settle(() => call.resolve(evidence));
    expect(text('shieldedFundFromAssetLock-progress')).toBe(
      'progress: submitted: the note arrives with a later shielded sync',
    );
    expect(output('shieldedFundFromAssetLockWithWaitResult')).toStrictEqual({ call: 1, ok: true, value: evidence });
  });

  test("should hold the drain's id before the drain with its evidence and keep the outcome it resolved with", async () => {
    const written = {
      outcome: {
        state: 'pending',
        outpoint: { txid: DISPLAY_TXID, vout: 1 },
        error: {
          domain: 'wallet',
          code: 20,
          consensusCode: null,
          consensusKind: null,
          delivery: 'maybeSent',
          retryable: false,
          message: 'unconfirmed',
        },
      },
      evidence: null,
    };
    nativeModule.shieldedFundFromWalletDrainWithWaitResult.mockImplementation(() => {
      // The id is held before the call is made.
      expect(drainStore.all()).toHaveLength(1);
      return Promise.resolve(written);
    });
    await open('shieldedFund');
    const operationId = inputValue('shieldedFundFromWalletDrain-operationId-input');
    await type('shieldedFundFromWalletDrain-recipient-input', RECIPIENT);

    await press('shieldedFundFromWalletDrainWithWaitResult-button');
    expect(nativeCalls().shieldedFundFromWalletDrain).toBeUndefined();
    expect(nativeCalls().shieldedFundFromWalletDrainWithWaitResult).toStrictEqual([
      ['m', { walletId: WALLET, operationId, fundingAccount: 0, recipient: RECIPIENT }],
    ]);
    // A failed drain resolves: its outcome is kept as the plain form's is, and it has no evidence.
    expect(output('shieldedFundFromWalletDrainWithWaitResult')).toStrictEqual({ call: 1, ok: true, value: written });
    expect(drainStore.all()).toMatchObject([
      { operationId, lastRead: 'pending', outpoint: { txid: DISPLAY_TXID, vout: 1 } },
    ]);
  });
});

describe('pending fundings', () => {
  test('should list the stored locks, open a row, and fill the resume from one', async () => {
    const lock = {
      outPoint: `${DISPLAY_TXID}:1`,
      status: 4,
      amountDuffs: '100000',
      account: 2,
      recipient: RECIPIENT,
      operationId: '6f1c2b0e8d3a4b5c9e7f0a1b2c3d4e5f',
      createdAtMs: '1700000000000',
      updatedAtMs: '1700000000500',
    };
    nativeModule.shieldedAssetLocks.mockResolvedValue([lock]);
    await open('shieldedPending');
    await press('shieldedAssetLocks-button');
    expect(text('shieldedAssetLocks-count')).toBe('rows: 1');

    await press('shieldedAssetLocks-row-0-use-button');
    expect(inputValue('shieldedResumeFundFromAssetLock-txid-input')).toBe(DISPLAY_TXID);
    expect(inputValue('shieldedResumeFundFromAssetLock-vout-input')).toBe('1');
    expect(inputValue('shieldedResumeFundFromAssetLock-recipient-input')).toBe(
      RECIPIENT,
    );
    // The lock names a drain: its id is held again.
    expect(text('walletDrains-count')).toBe('rows: 1');
    expect(drainStore.all()[0]).toMatchObject({
      operationId: '6f1c2b0e-8d3a-4b5c-9e7f-0a1b2c3d4e5f',
      fundingAccount: 2,
    });

    await press('shieldedResumeFundFromAssetLock-button');
    expect(nativeCalls().shieldedResumeFundFromAssetLock).toStrictEqual([
      [
        'm',
        { walletId: WALLET, txid: DISPLAY_TXID, vout: 1, recipient: RECIPIENT },
      ],
    ]);

    await press('shieldedAssetLocks-row-0');
    expect(shownTestIds().has('screen-shieldedRowDetail')).toBe(true);
    expect(JSON.parse(text('shieldedRowDetail-output'))).toStrictEqual(lock);
  });

  test("should forget a drain id only when Rust's rule says so, and keep what it offers otherwise", async () => {
    drainStore.add({
      operationId: '6f1c2b0e-8d3a-4b5c-9e7f-0a1b2c3d4e5f',
      walletId: WALLET,
      fundingAccount: 0,
      recipient: RECIPIENT,
    });
    await open('shieldedPending');
    expect(text('walletDrains-count')).toBe('rows: 1');

    nativeModule.shieldedWalletDrainStatus.mockResolvedValue({
      state: 'pending',
      outpoint: { txid: DISPLAY_TXID, vout: 0 },
      error: null,
    });
    nativeModule.walletDrainKeepsStoredId.mockResolvedValue(true);
    nativeModule.walletDrainRecoveryAction.mockResolvedValue('resume');
    await settle(() => press('walletDrains-row-0-reconcile-button'));
    expect(nativeModule.walletDrainKeepsStoredId).toHaveBeenCalledWith({
      read: { kind: 'reported', state: 'pending' },
      attemptOverlappedRead: false,
    });
    expect(nativeModule.walletDrainRecoveryAction).toHaveBeenCalledWith({
      attemptInFlight: false,
      lastRead: { kind: 'reported', state: 'pending' },
      readNamedAssetLock: true,
    });
    expect(drainStore.all()[0]).toMatchObject({
      lastRead: 'pending',
      action: 'resume',
      outpoint: { txid: DISPLAY_TXID, vout: 0 },
    });

    await press('walletDrains-row-0-use-button');
    expect(inputValue('shieldedWalletDrainStatus-operationId-input')).toBe(
      '6f1c2b0e-8d3a-4b5c-9e7f-0a1b2c3d4e5f',
    );
    expect(inputValue('shieldedResumeFundFromAssetLock-txid-input')).toBe(DISPLAY_TXID);

    nativeModule.shieldedWalletDrainStatus.mockRejectedValue(new Error('read failed'));
    nativeModule.walletDrainKeepsStoredId.mockResolvedValue(false);
    await settle(() => press('walletDrains-row-0-reconcile-button'));
    expect(nativeModule.walletDrainKeepsStoredId).toHaveBeenLastCalledWith({
      read: { kind: 'failed' },
      attemptOverlappedRead: false,
    });
    expect(text('walletDrains-count')).toBe('rows: 0');
  });
});

describe('lists and fill-ins', () => {
  test('should list activity entries and open one', async () => {
    const entry = {
      account: 0,
      entryId: '01'.repeat(32),
      kind: 1,
      direction: 0,
      status: 2,
      amount: '1000',
      fee: null,
      blockHeight: null,
      createdAtMs: '1700000000000',
      identityId: null,
      counterparty: null,
      memo: null,
      memoText: null,
    };
    nativeModule.shieldedActivity.mockResolvedValue([entry]);
    await open('shielded');
    await press('shieldedActivity-button');
    expect(text('shieldedActivity-count')).toBe('rows: 1');
    await press('shieldedActivity-row-0');
    expect(JSON.parse(text('shieldedRowDetail-output'))).toStrictEqual(entry);
  });

  test('should fill the abandon from a recovery record', async () => {
    nativeModule.shieldedIdentityDebitRecoveryRecords.mockResolvedValue([
      {
        account: 3,
        activityId: 'ab'.repeat(32),
        identityId: null,
        nonce: null,
        amount: null,
        status: 'unknown',
      },
    ]);
    await open('shieldedRecovery');
    await press('shieldedIdentityDebitRecoveryRecords-button');
    await press('shieldedIdentityDebitRecoveryRecords-row-0-use-button');
    await press('abandonShieldedIdentityDebit-acknowledgePossibleExecution-true');
    await press('abandonShieldedIdentityDebit-button');
    expect(nativeCalls().abandonShieldedIdentityDebit).toStrictEqual([
      [
        'm',
        {
          walletId: WALLET,
          account: 3,
          activityId: 'ab'.repeat(32),
          acknowledgePossibleExecution: true,
        },
      ],
    ]);
  });

  test("should fill a token pool's spends from its row, with the session's identity for the identity-funded ones", async () => {
    nativeModule.shieldedTokenPoolBalances.mockResolvedValue([
      {
        tokenId: 'cd'.repeat(32),
        dataContractId: 'cc'.repeat(32),
        tokenPosition: 2,
        account: 1,
        balance: '500',
        unspentNoteCount: 2,
        reservedBalance: '0',
        scannedNoteCount: null,
        poolNoteCount: null,
        scannedHeight: null,
        lastError: null,
      },
    ]);
    await open('shieldedTokenPools');
    await press('shieldedTokenPoolBalances-button');
    await press('shieldedTokenPoolBalances-row-0-use-button');
    expect(inputValue('shieldedTokenPoolUnwatch-tokenId-input')).toBe('cd'.repeat(32));

    await type('shieldedTokenBurnFromPoolFromIdentity-amount-input', '7');
    await press('shieldedTokenBurnFromPoolFromIdentity-button');
    expect(nativeCalls().shieldedTokenBurnFromPoolFromIdentity).toStrictEqual([
      [
        'm',
        {
          walletId: WALLET,
          account: 1,
          contractId: 'cc'.repeat(32),
          tokenPosition: 2,
          amount: '7',
          identityId: 'i',
        },
      ],
    ]);
  });

  test("should set the session's identity to one created from the pool", async () => {
    nativeModule.shieldedIdentityCreateFromPool.mockResolvedValue('cd'.repeat(32));
    await open('shieldedIdentityPool');
    await type(
      'shieldedIdentityCreateFromPool-keys-input',
      '[{"keyId":0,"keyType":0,"purpose":0,"securityLevel":0,"publicKey":"02","readOnly":false}]',
    );
    await press('shieldedIdentityCreateFromPool-button');
    expect(nativeCalls().shieldedIdentityCreateFromPool[0][1]).toMatchObject({
      keys: [{ keyId: 0, publicKey: '02', readOnly: false }],
    });
    expect(inputValue('session-identityId-input')).toBe('cd'.repeat(32));
  });

  test("should set the session's identity to one created from the pool with its evidence, the identity proved by a later read", async () => {
    const written = {
      value: 'cd'.repeat(32),
      evidence: {
        kind: 'available',
        steps: [
          {
            step: 'identity_create_from_shielded_pool',
            wait: { kind: 'absent', reason: { type: 'effectProvedByLaterRead' } },
          },
        ],
      },
    };
    nativeModule.shieldedIdentityCreateFromPoolWithWaitResult.mockResolvedValue(written);
    await open('shieldedIdentityPool');
    await type(
      'shieldedIdentityCreateFromPool-keys-input',
      '[{"keyId":0,"keyType":0,"purpose":0,"securityLevel":0,"publicKey":"02","readOnly":false}]',
    );
    await press('shieldedIdentityCreateFromPoolWithWaitResult-button');

    // The same arguments as the plain create, from the fields they share.
    expect(nativeCalls().shieldedIdentityCreateFromPool).toBeUndefined();
    expect(nativeCalls().shieldedIdentityCreateFromPoolWithWaitResult[0][1]).toMatchObject({
      keys: [{ keyId: 0, publicKey: '02', readOnly: false }],
    });
    expect(output('shieldedIdentityCreateFromPoolWithWaitResult')).toStrictEqual({ call: 1, ok: true, value: written });
    expect(inputValue('session-identityId-input')).toBe('cd'.repeat(32));
  });

  test('should show the seeding progress of its own call', async () => {
    const call = deferred<null>();
    nativeModule.seedShieldedPoolNotes.mockReturnValue(call.promise);
    await open('shieldedSeed');
    await press('seedShieldedPoolNotes-button');
    const [, args] = nativeCalls().seedShieldedPoolNotes[0] as [
      string,
      { operationId: string },
    ];
    expect(args.operationId).toMatch(/^seed:/);
    await settle(() =>
      emitNativeEvent(
        {
          type: 'shieldedSeedProgress',
          managerId: 'm',
          walletId: WALLET,
          operationId: args.operationId,
          batchIndex: '0',
          batchesTotalEstimate: '16',
          poolNotesNow: '12',
          target: '250',
        },
        'DashSdkShielded',
      ),
    );
    expect(text('seedShieldedPoolNotes-progress')).toBe(
      'progress: batch 1 of about 16: 12 of 250 notes',
    );
    await settle(() => call.resolve(null));
  });

  test('should show the seeding progress of the run with its evidence and every batch it resolved with', async () => {
    const call = deferred<unknown>();
    nativeModule.seedShieldedPoolNotesWithWaitResult.mockReturnValue(call.promise);
    await open('shieldedSeed');
    await type('seedShieldedPoolNotes-targetTotalNotes-input', '0');
    await press('seedShieldedPoolNotesWithWaitResult-button');
    expect(nativeCalls().seedShieldedPoolNotes).toBeUndefined();
    const [, args] = nativeCalls().seedShieldedPoolNotesWithWaitResult[0] as [
      string,
      { operationId: string; targetTotalNotes: string },
    ];
    // A target of zero goes to native as typed: the package does not refuse it.
    expect(args.targetTotalNotes).toBe('0');
    expect(args.operationId).toMatch(/^seed:/);
    await settle(() =>
      emitNativeEvent(
        {
          type: 'shieldedSeedProgress',
          managerId: 'm',
          walletId: WALLET,
          operationId: args.operationId,
          batchIndex: '1',
          batchesTotalEstimate: '2',
          poolNotesNow: '30',
          target: '40',
        },
        'DashSdkShielded',
      ),
    );
    expect(text('seedShieldedPoolNotes-progress')).toBe('progress: batch 2 of about 2: 30 of 40 notes');

    // Two batches: two steps of one name, in the order they were sent.
    const batch = (height: string) => ({
      step: 'shield_from_asset_lock',
      wait: {
        kind: 'waited',
        evidence: {
          guarantee: { type: 'affectedState' },
          executionProved: true,
          ownerBalance: null,
          metadata: { height, coreChainLockedHeight: 7, epoch: 3, timeMs: '1800000000050', protocolVersion: 16, chainId: 'd' },
          receipt: { blockHeight: height, code: 0, gasUsed: '2100' },
          stateBeforeBlock: { type: 'notInResponse' },
        },
      },
    });
    const evidence = { kind: 'available', steps: [batch('50'), batch('51')] };
    await settle(() => call.resolve(evidence));
    expect(output('seedShieldedPoolNotesWithWaitResult')).toStrictEqual({ call: 1, ok: true, value: evidence });
  });
});

describe('event log', () => {
  test("should show the shielded module's events in the Sync home event log until it unsubscribes", async () => {
    const event = {
      type: 'shieldedSeedProgress',
      managerId: 'm',
      walletId: WALLET,
      operationId: 'seed-1',
      batchIndex: '0',
      batchesTotalEstimate: '16',
      poolNotesNow: '12',
      target: '250',
    };

    // The log subscribes with addListener, which reaches DashSdkShielded's
    // emitter only if shielded.ts registered it.
    await press('events-subscribe-button');
    expect(text('events-status')).toBe('subscriptions: 1');
    await settle(() => emitNativeEvent(event, 'DashSdkShielded'));
    expect(text('events-count')).toBe('received: 1');
    expect(JSON.parse(text('events-output'))).toEqual([
      { received: 1, subscription: 1, event },
    ]);

    await press('events-unsubscribe-button');
    await settle(() => emitNativeEvent(event, 'DashSdkShielded'));
    expect(text('events-count')).toBe('received: 1');
  });
});
