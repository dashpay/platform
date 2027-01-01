/**
 * The batch transactions screen: the composer sends what was typed as one
 * list, and the reference apps' guard holds. A batch that may still execute
 * shows so first, and neither its items nor a new batch are offered until a
 * resolution proves it can no longer execute; a failure that signed nothing
 * leaves the items to send again. The notice explains PV16 fees and limits.
 * The app checks no item count and shows the SDK's refusal as it came, and a
 * press while an earlier one is still being sent makes no call.
 *
 * @format
 */

import { DashSdkError, NATIVE_ERROR_CODE } from '@dashevo/react-native-sdk';
import type { BatchIntent } from '@dashevo/react-native-sdk';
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
  nativeCalls,
  nativeModule,
  resetNativeModule,
} from '../jest/nativeDashSdkMock';
import {
  BATCH_OUTCOME,
  PENDING_BATCH,
  SETTLED_BATCH,
} from '../jest/results/tokens';
import {
  failedAttempt,
  holds,
  refusal,
} from '../src/screens/tokens/batchGuard';
import {
  EMPTY_DRAFT,
  itemOf,
} from '../src/screens/tokens/BatchTransactionsScreen';

const IDENTITY = 'bb'.repeat(32);
const CONTRACT = 'cc'.repeat(32);
const RECIPIENT = 'cd'.repeat(32);

/** A rejection of the batch call, with the batch fields native sends. */
function batchRejection(fields: Record<string, unknown>) {
  return Object.assign(new Error('batch failed'), {
    code: NATIVE_ERROR_CODE,
    userInfo: {
      domain: 'wallet',
      code: null,
      consensusCode: null,
      consensusKind: null,
      delivery: null,
      retryable: false,
      batchIntent: null,
      batchMayStillExecute: null,
      message: 'batch failed',
      ...fields,
    },
  });
}

beforeEach(async () => {
  resetNativeModule();
  await renderApp();
  await type('session-managerId-input', 'm');
  await type('session-walletId-input', 'w');
  await type('session-identityId-input', IDENTITY);
  await open('batch-transactions');
});

afterEach(unmountApp);

/** Adds two token transfers through the composer. */
async function composeTwoTransfers(): Promise<void> {
  await type('batchItem-contractId-input', CONTRACT);
  await type('batchItem-identityId-input', RECIPIENT);
  await type('batchItem-amount-input', '18446744073709551615');
  await press('batchItem-add-button');
  await type('batchItem-amount-input', '1');
  await press('batchItem-add-button');
}

test('should explain PV16 execution and still pass any item count to the SDK', async () => {
  expect(text('batch-limit-note')).toContain('PV16');
  expect(text('batch-limit-note')).toContain('2 to 10 items');
  expect(text('batch-limit-note')).toContain('paid refusal');
  expect(text('batch-limit-note')).toContain('first item’s nonce');
  expect(text('batch-limit-note')).toContain('original wallet and signer');
  expect(text('batch-limit-note')).toContain('10412');
  expect(text('batch-limit-note')).toContain('after signing');
  expect(text('batch-limit-note')).toContain('batchMayStillExecute');
  expect(text('batch-store-note')).toContain('configureShielded');
  expect(text('batch-store-note')).toContain('No bindShielded is needed');
  const empty = batchRejection({
    code: 2,
    batchMayStillExecute: false,
    message: 'a batch takes at least one item',
  });
  nativeModule.executeBatch.mockRejectedValue(empty);

  // No item at all: the app checks no count, the SDK does.
  await press('executeBatch-button');

  expect(nativeCalls()).toStrictEqual({
    executeBatch: [
      [
        'm',
        'w',
        { identityId: IDENTITY, items: [], userFeeIncrease: undefined },
      ],
    ],
  });
  // Every field as native sent it; the output leaves out a null batchIntent.
  expect(output('executeBatch')).toStrictEqual({
    call: 1,
    ok: false,
    error: {
      kind: 'DashSdkError',
      domain: 'wallet',
      code: 2,
      consensusCode: null,
      consensusKind: null,
      delivery: null,
      retryable: false,
      platformRefusal: false,
      batchMayStillExecute: false,
      message: 'a batch takes at least one item',
    },
  });
  expect(text('batch-mayStillExecute-status')).toBe('no');
});

test('should show the protocol limit refusal of two items as it came, and leave the items to send again', async () => {
  const limit = batchRejection({
    code: 6,
    consensusCode: 10412,
    consensusKind: 'basic',
    delivery: 'notSent',
    // Refused before signing: Rust classes it as not sent and retryable.
    retryable: true,
    batchMayStillExecute: false,
    message:
      'batch refused: Amount of document transitions must be less or equal to 1',
  });
  nativeModule.executeBatch.mockRejectedValue(limit);
  await composeTwoTransfers();

  await press('executeBatch-button');

  expect(nativeCalls().executeBatch).toMatchObject([
    [
      'm',
      'w',
      {
        identityId: IDENTITY,
        items: [{ amount: '18446744073709551615' }, { amount: '1' }],
      },
    ],
  ]);
  expect(output('executeBatch')).toStrictEqual({
    call: 1,
    ok: false,
    error: {
      kind: 'DashSdkError',
      domain: 'wallet',
      code: 6,
      consensusCode: 10412,
      consensusKind: 'basic',
      delivery: 'notSent',
      retryable: true,
      platformRefusal: false,
      batchMayStillExecute: false,
      message:
        'batch refused: Amount of document transitions must be less or equal to 1',
    },
  });
  expect(text('batch-mayStillExecute-status')).toBe('no');
  expect(shownTestIds().has('batch-doNotResign')).toBe(false);
  expect(shownTestIds().has('batch-composer-section')).toBe(true);
});

test('should make no second native call while the first press of executeBatch is pending', async () => {
  let reject: (error: unknown) => void = () => undefined;
  nativeModule.executeBatch
    .mockImplementationOnce(
      () =>
        new Promise((_, rejectWith) => {
          reject = rejectWith;
        }),
    )
    .mockResolvedValueOnce(BATCH_OUTCOME);
  await composeTwoTransfers();

  await press('executeBatch-button');
  await press('executeBatch-button');

  expect(nativeCalls().executeBatch).toHaveLength(1);
  expect(output('executeBatch')).toMatchObject({
    call: 2,
    ok: false,
    error: { message: expect.stringContaining('is still being sent') },
  });
  expect(text('executeBatch-status')).toBe('running');

  // The first press settles with nothing signed: the flag is cleared, and
  // the next press reaches the SDK.
  await settle(() => reject(batchRejection({ batchMayStillExecute: false })));
  expect(text('executeBatch-status')).toBe('error');
  expect(output('executeBatch')).toMatchObject({ call: 1, ok: false });

  await press('executeBatch-button');

  expect(nativeCalls().executeBatch).toHaveLength(2);
  expect(text('executeBatch-status')).toBe('ok');
});

test('should send the composed items to executeBatch as one list, and never sign them again once executed', async () => {
  nativeModule.executeBatch.mockResolvedValue(BATCH_OUTCOME);
  expect(text('batch-mayStillExecute-status')).toBe('no batch sent yet');
  await composeTwoTransfers();
  expect(text('batch-items-row-1-title')).toBe('#1 tokenTransfer');

  await press('executeBatch-button');

  const transfer = {
    kind: 'tokenTransfer',
    contractId: CONTRACT,
    tokenPosition: 0,
    recipientId: RECIPIENT,
    publicNote: undefined,
  };
  expect(nativeCalls()).toStrictEqual({
    executeBatch: [
      [
        'm',
        'w',
        {
          identityId: IDENTITY,
          items: [
            { ...transfer, amount: '18446744073709551615' },
            { ...transfer, amount: '1' },
          ],
          userFeeIncrease: undefined,
        },
      ],
    ],
  });
  expect(text('executeBatch-status')).toBe('ok');
  expect(text('batch-mayStillExecute-status')).toBe('no');
  expect(text('batch-receipt')).toContain(
    'the receipt proves the batch executed',
  );
  expect(text('batch-result-items-row-0-title')).toBe('#0 tokenTransfer');
  expect(shownTestIds().has('batch-composer-section')).toBe(false);

  await press('executeBatch-button');
  expect(nativeCalls().executeBatch).toHaveLength(1);
  expect(output('executeBatch')).toMatchObject({
    call: 2,
    ok: false,
    error: {
      kind: 'other',
      message: expect.stringContaining('these items were already signed'),
    },
  });

  await press('batch-newBatch-button');
  expect(shownTestIds().has('batch-composer-section')).toBe(true);
  expect(text('batch-mayStillExecute-status')).toBe('no batch sent yet');
});

test.each([
  [
    { kind: 'unreadable', reason: '$.result.items: missing' },
    '$.result.items: missing',
  ],
  [{ kind: 'notWritten' }, 'the call returned none'],
])('should show a batch that went through without a readable outcome as sent, not as failed: %j', async (given, why) => {
  nativeModule.executeBatch.mockResolvedValue(given);
  nativeModule.listPendingBatches.mockResolvedValue([]);
  await composeTwoTransfers();

  await press('executeBatch-button');

  expect(text('executeBatch-status')).toBe('ok');
  expect(text('batch-result-unreadable')).toContain(why);
  expect(text('batch-result-unreadable')).toContain(
    'Platform did not refuse it',
  );
  expect(shownTestIds().has('batch-receipt')).toBe(false);

  // No record came with it: the items stay locked, and nothing new is
  // offered until the pending list was read.
  expect(text('batch-mayStillExecute-status')).toBe('YES');
  await press('executeBatch-button');
  expect(nativeCalls().executeBatch).toHaveLength(1);

  await press('listPendingBatches-button');
  expect(shownTestIds().has('batch-newBatch-button')).toBe(true);
  await press('executeBatch-button');
  expect(nativeCalls().executeBatch).toHaveLength(1);
});

test.each([
  ['an empty list', IDENTITY, []],
  ['an unresolved record', IDENTITY, [PENDING_BATCH]],
  ["another signer's list", 'ab'.repeat(32), []],
])('should not say that a batch no record names can no longer execute after reading %s', async (_, signer, records) => {
  nativeModule.executeBatch.mockResolvedValue({ kind: 'notWritten' });
  nativeModule.listPendingBatches.mockResolvedValue(records);
  await composeTwoTransfers();
  await press('executeBatch-button');
  expect(text('batch-mayStillExecute-status')).toBe('YES');

  await type('batch-identityId-input', signer);
  await press('listPendingBatches-button');

  expect(nativeCalls().listPendingBatches).toStrictEqual([['m', 'w', signer]]);
  expect(text('batch-mayStillExecute-status')).toBe('unknown');
});

test('should hold everything while a batch may still execute, until a resolution proves it settled', async () => {
  nativeModule.executeBatch.mockRejectedValue(
    batchRejection({ batchIntent: PENDING_BATCH, batchMayStillExecute: true }),
  );
  nativeModule.listPendingBatches.mockResolvedValue([PENDING_BATCH]);
  nativeModule.resolvePendingBatch
    .mockResolvedValueOnce(PENDING_BATCH)
    .mockResolvedValueOnce(SETTLED_BATCH);
  await composeTwoTransfers();

  await press('executeBatch-button');

  expect(text('batch-mayStillExecute-status')).toBe('YES');
  expect(text('batch-doNotResign')).toContain('Do not sign these items again');
  expect(output('executeBatch')).toMatchObject({
    ok: false,
    error: {
      kind: 'DashSdkError',
      batchMayStillExecute: true,
      batchIntent: PENDING_BATCH,
    },
  });
  expect(shownTestIds().has('batch-newBatch-button')).toBe(false);
  await press('executeBatch-button');
  expect(nativeCalls().executeBatch).toHaveLength(1);
  expect(output('executeBatch')).toMatchObject({
    call: 2,
    error: {
      message: expect.stringContaining('the last batch may still execute'),
    },
  });

  // Reading the pending list does not lift it; a row fills the resolution.
  await press('listPendingBatches-button');
  expect(text('batch-pending-row-0-subtitle')).toBe(
    'may still execute: never sign its items again',
  );
  await press('batch-pending-row-0');
  expect(inputValue('resolvePendingBatch-intentId-input')).toBe(
    PENDING_BATCH.intentId,
  );
  expect(text('batch-mayStillExecute-status')).toBe('YES');

  // Nothing proved yet: it still holds.
  await press('resolvePendingBatch-button');
  expect(text('batch-resolve-note')).toContain(
    'No proof has settled this batch yet',
  );
  expect(text('batch-mayStillExecute-status')).toBe('YES');

  // Proved included: it no longer may execute, and a new batch is offered.
  await press('resolvePendingBatch-button');
  expect(nativeCalls().resolvePendingBatch).toStrictEqual([
    ['m', 'w', IDENTITY, PENDING_BATCH.intentId],
    ['m', 'w', IDENTITY, PENDING_BATCH.intentId],
  ]);
  expect(text('batch-mayStillExecute-status')).toBe('no');
  expect(shownTestIds().has('batch-doNotResign')).toBe(false);
  expect(text('batch-settled-row-0-title')).toContain('included in block 42');
  expect(shownTestIds().has('batch-newBatch-button')).toBe(true);
});

test('should hold after a failure that is not a batch error until the pending batches are read after it', async () => {
  nativeModule.executeBatch.mockRejectedValue(new TypeError('lost'));
  nativeModule.listPendingBatches.mockResolvedValue([]);
  await composeTwoTransfers();

  await press('executeBatch-button');

  expect(text('batch-mayStillExecute-status')).toBe('YES');
  expect(text('batch-doNotResign')).toContain('Read the pending batches');

  await press('listPendingBatches-button');

  expect(text('batch-mayStillExecute-status')).toBe('unknown');
  expect(shownTestIds().has('batch-newBatch-button')).toBe(true);
  // The items themselves are still not offered again.
  await press('executeBatch-button');
  expect(nativeCalls().executeBatch).toHaveLength(1);
});

test('should leave the items to send again after a failure that signed nothing', async () => {
  nativeModule.executeBatch
    .mockRejectedValueOnce(batchRejection({ batchMayStillExecute: false }))
    .mockResolvedValueOnce(BATCH_OUTCOME);
  await composeTwoTransfers();

  await press('executeBatch-button');

  expect(text('batch-mayStillExecute-status')).toBe('no');
  expect(shownTestIds().has('batch-composer-section')).toBe(true);
  await press('executeBatch-button');
  expect(nativeCalls().executeBatch).toHaveLength(2);
  expect(text('executeBatch-status')).toBe('ok');
});

test('should send a JSON item exactly as typed, and remove an item from its row before sending', async () => {
  nativeModule.executeBatch.mockResolvedValue(BATCH_OUTCOME);
  const json = {
    kind: 'tokenBurn',
    contractId: CONTRACT,
    tokenPosition: 1,
    amount: '5',
    group: { kind: 'propose', position: 0 },
  };
  await type('batchItem-json-input', JSON.stringify(json));
  await press('batchItem-addJson-button');
  await type('batchItem-json-input', 'not json');
  await press('batchItem-addJson-button');
  expect(text('batch-items-row-1-title')).toBe('#1 item');
  await press('batch-items-row-1');
  await type('executeBatch-userFeeIncrease-input', '3');

  await press('executeBatch-button');

  expect(nativeCalls().executeBatch).toStrictEqual([
    ['m', 'w', { identityId: IDENTITY, items: [json], userFeeIncrease: 3 }],
  ]);
});

test('should write each kind with the fields its SDK item takes', () => {
  const draft = {
    ...EMPTY_DRAFT,
    contractId: CONTRACT,
    documentType: 'note',
    documentId: 'ab'.repeat(32),
  };
  expect(
    itemOf({ ...draft, kind: 'documentCreate', properties: '{"a":1}' }),
  ).toStrictEqual({
    kind: 'documentCreate',
    contractId: CONTRACT,
    documentType: 'note',
    properties: '{"a":1}',
  });
  expect(itemOf({ ...draft, kind: 'tokenSetPrice', price: '' })).toMatchObject({
    pricing: null,
  });
  expect(itemOf({ ...draft, kind: 'tokenSetPrice', price: '9' })).toMatchObject(
    {
      pricing: { kind: 'singlePrice', price: '9' },
    },
  );
  expect(
    itemOf({ ...draft, kind: 'tokenFreeze', identityId: RECIPIENT }),
  ).toMatchObject({
    kind: 'tokenFreeze',
    frozenIdentityId: RECIPIENT,
  });
  expect(
    itemOf({
      ...draft,
      kind: 'tokenDirectPurchase',
      amount: '10',
      price: '900',
    }),
  ).toStrictEqual({
    kind: 'tokenDirectPurchase',
    contractId: CONTRACT,
    tokenPosition: 0,
    amount: '10',
    totalAgreedPrice: '900',
  });
});

test('should let other items be signed at once after a proved refusal, whatever the delivery says', () => {
  const refusalOf = (batchMayStillExecute: boolean, intent: BatchIntent) =>
    failedAttempt(
      new DashSdkError({
        domain: 'wallet',
        code: 6,
        consensusCode: 40105,
        consensusKind: 'state',
        delivery: 'maybeSent',
        retryable: false,
        batchIntent: intent,
        batchMayStillExecute,
        message: 'batch refused',
      }),
      0,
    );
  const proved = refusalOf(false, {
    ...SETTLED_BATCH,
    state: {
      ...SETTLED_BATCH.state,
      receipt: { ...SETTLED_BATCH.state.receipt, code: 40105 },
    },
  } as BatchIntent);
  expect(proved).toMatchObject({ mayStillExecute: false, itemsSent: true });
  expect(holds(proved, [], 0)).toBe(false);
  // The refused items themselves are not offered again: a new batch is.
  expect(refusal(proved, [], 0)).toContain('Start a new batch');

  const unproved = refusalOf(true, PENDING_BATCH as BatchIntent);
  expect(holds(unproved, [], 0)).toBe(true);
});

test('should offer a signed batch that was never sent again only when the SDK says so', () => {
  const neverSent = {
    ...PENDING_BATCH,
    mayStillExecute: false,
    neverSent: true,
  } as BatchIntent;
  const signedNotSent = (retryable: boolean) =>
    failedAttempt(
      new DashSdkError({
        domain: 'wallet',
        code: null,
        consensusCode: null,
        consensusKind: null,
        delivery: null,
        retryable,
        batchIntent: neverSent,
        batchMayStillExecute: false,
        message: 'signed, never sent',
      }),
      0,
    );
  expect(signedNotSent(true)).toMatchObject({
    mayStillExecute: false,
    itemsSent: false,
  });
  expect(signedNotSent(false)).toMatchObject({
    mayStillExecute: false,
    itemsSent: true,
  });
  expect(holds(signedNotSent(false), [], 0)).toBe(false);

  const unknown = failedAttempt(new Error('plain'), 0);
  expect(unknown).toMatchObject({
    mayStillExecute: true,
    verdictGiven: false,
    itemsSent: true,
  });
  expect(holds(unknown, [], 0)).toBe(true);
  expect(holds(unknown, [], 1)).toBe(false);
  expect(refusal(unknown, [], 1)).toContain('these items were already signed');
  expect(refusal(null, [], 0)).toBeNull();
});
