/**
 * Settings > Platform queries > Live events: a press of `subscribeToEvents`
 * opens one subscription with the filter the form holds, its events fill the
 * list newest first with the resume height, Stop and leaving the screen
 * cancel it, how it ended shows, and the resume height saved per filter
 * fills `fromBlockHeight` for the next run.
 *
 * @format
 */

import { NATIVE_ERROR_CODE } from '@dashevo/react-native-sdk';
import {
  allByTestId,
  inputValue,
  open,
  output,
  press,
  renderApp,
  settle,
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
  DPNS_CONTRACT_ID,
  forgetSavedHeights,
} from '../src/screens/platform/liveEvents';

const PLATFORM = 'DashSdkPlatform';
const BIG = '9007199254740993';
const BIG_NEXT = '9007199254740994';
const HASH = 'ab'.repeat(32);

/** The subscription id the last native `subscribeToEvents` was given. */
function lastId(): string {
  const { calls } = nativeModule.subscribeToEvents.mock;
  return calls[calls.length - 1][1] as string;
}

/** Lets the package hand the subscription's events to its listener. */
async function nextTask(): Promise<void> {
  await settle(() => new Promise(resolve => setTimeout(resolve, 0)));
}

async function emit(event: Record<string, unknown>): Promise<void> {
  await settle(() =>
    emitNativeEvent({ subscriptionId: lastId(), ...event }, PLATFORM),
  );
}

async function start(height = BIG): Promise<void> {
  nativeModule.subscribeToEvents.mockResolvedValueOnce(height);
  await press('subscribeToEvents-button');
  await nextTask();
}

const transition = {
  type: 'stateTransition',
  resumeHeight: BIG,
  blockHeight: BIG,
  blockTimeMs: '1766000000123',
  protocolVersion: 16,
  stateTransitionHash: HASH,
  stateTransitionBytes: '0203',
  matchedFilters: [0],
  matchedBatchPositions: [],
};

beforeEach(async () => {
  resetNativeModule();
  forgetSavedHeights();
  await renderApp();
  await type('session-managerId-input', 'm');
  await type('session-walletId-input', 'ee'.repeat(32));
  await open('platformLiveEvents');
});

afterEach(unmountApp);

test('should open a live documents subscription on the DPNS contract and show the resume height it opened at', async () => {
  await start();

  const calls = nativeCalls();
  expect(Object.keys(calls)).toStrictEqual(['subscribeToEvents']);
  expect(calls.subscribeToEvents[0]).toStrictEqual([
    'm',
    lastId(),
    [{ type: 'documents', dataContractId: DPNS_CONTRACT_ID }],
    {},
  ]);
  expect(output('subscribeToEvents')).toStrictEqual({
    call: 1,
    ok: true,
    value: BIG,
  });
  expect(text('liveEvents-status')).toBe('Streaming');
  expect(text('liveEvents-resumeHeight')).toBe(BIG);
  expect(text('liveEvents-saved')).toBe('(none saved)');
});

test('should pass a document type and a start height when they are typed', async () => {
  await type('subscribeToEvents-documentType-input', 'domain');
  await type('subscribeToEvents-fromBlockHeight-input', BIG);
  await start();

  expect(nativeModule.subscribeToEvents.mock.calls[0].slice(2)).toStrictEqual([
    [
      {
        type: 'documents',
        dataContractId: DPNS_CONTRACT_ID,
        documentTypeName: 'domain',
      },
    ],
    { fromBlockHeight: BIG },
  ]);
});

test("should subscribe to the session wallet's platform addresses of both kinds it fills in", async () => {
  nativeModule.platformAddresses.mockResolvedValueOnce([
    { address: 'tdash1kone' },
    { address: 'tdash1ktwo' },
  ]);
  nativeModule.postQuantumAddresses.mockResolvedValueOnce([
    { address: { hash: 'aa', destination: '01aa', bech32m: 'tdash1qthree' } },
  ]);
  await press('subscribeToEvents-filter-walletAddresses');
  await press('liveEvents-walletAddresses-button');

  const wallet = [['m', 'ee'.repeat(32)]];
  expect(nativeModule.platformAddresses.mock.calls).toStrictEqual(wallet);
  expect(nativeModule.postQuantumAddresses.mock.calls).toStrictEqual(wallet);
  expect(inputValue('subscribeToEvents-addresses-input')).toBe(
    'tdash1kone\ntdash1ktwo\ntdash1qthree',
  );
  expect(text('liveEvents-walletAddresses')).toBe(
    '2 P2PKH platform addresses\n1 post-quantum platform addresses',
  );

  await start();
  expect(nativeModule.subscribeToEvents.mock.calls[0][2]).toStrictEqual([
    {
      type: 'addresses',
      addresses: ['tdash1kone', 'tdash1ktwo', 'tdash1qthree'],
    },
  ]);
});

test('should say why it fills in no post-quantum address', async () => {
  nativeModule.platformAddresses.mockResolvedValueOnce([
    { address: 'tdash1kone' },
  ]);
  nativeModule.postQuantumAddresses.mockResolvedValueOnce([]);
  await press('subscribeToEvents-filter-walletAddresses');
  await press('liveEvents-walletAddresses-button');

  expect(inputValue('subscribeToEvents-addresses-input')).toBe('tdash1kone');
  expect(text('liveEvents-walletAddresses')).toMatch(
    /^1 P2PKH .*\n0 post-quantum .*storesPostQuantumAddresses true/,
  );
});

test('should fill in the addresses it could read when the other read fails', async () => {
  nativeModule.platformAddresses.mockResolvedValueOnce([
    { address: 'tdash1kone' },
  ]);
  nativeModule.postQuantumAddresses.mockRejectedValueOnce(
    new Error('walletId names no wallet loaded in this manager'),
  );
  await press('subscribeToEvents-filter-walletAddresses');
  await press('liveEvents-walletAddresses-button');

  expect(inputValue('subscribeToEvents-addresses-input')).toBe('tdash1kone');
  expect(text('liveEvents-walletAddresses')).toMatch(
    /^1 P2PKH platform addresses\nPost-quantum: [^]*names no wallet loaded/,
  );

  // Nothing read: what was typed stays.
  nativeModule.platformAddresses.mockRejectedValueOnce(new Error('closed'));
  nativeModule.postQuantumAddresses.mockRejectedValueOnce(new Error('closed'));
  await press('liveEvents-walletAddresses-button');
  expect(inputValue('subscribeToEvents-addresses-input')).toBe('tdash1kone');
});

test('should list each event newest first, heights above 2^53 exact, acknowledging each one', async () => {
  await start();

  await emit(transition);
  await emit({ type: 'checkpoint', blockHeight: BIG, resumeHeight: BIG_NEXT });
  await emit({ type: 'interrupted', resumeHeight: BIG_NEXT });
  expect(text('liveEvents-status')).toBe(
    'Interrupted: no source can stream; read another way until resumed',
  );
  await emit({ type: 'resumed', resumeHeight: BIG_NEXT });

  expect(text('liveEvents-status')).toBe('Streaming');
  expect(text('liveEvents-count')).toBe('4');
  expect(text('liveEvents-row-4-title')).toBe('Resumed');
  expect(text('liveEvents-row-3-title')).toBe('Interrupted');
  expect(text('liveEvents-row-2-title')).toBe('Checkpoint');
  expect(text('liveEvents-row-2-subtitle')).toBe(`height ${BIG}`);
  expect(text('liveEvents-row-1-title')).toBe('State transition');
  expect(text('liveEvents-row-1-subtitle')).toBe(
    `height ${BIG}, hash ${HASH}, matched filters: 0`,
  );
  const list = allByTestId('liveEvents-rows').find(
    node => typeof node.type === 'string',
  );
  const order = (
    list?.findAll(
      node =>
        typeof node.type === 'string' &&
        /^liveEvents-row-\d+$/.test(node.props.testID ?? ''),
    ) ?? []
  ).map(node => node.props.testID);
  expect(order).toStrictEqual([
    'liveEvents-row-4',
    'liveEvents-row-3',
    'liveEvents-row-2',
    'liveEvents-row-1',
  ]);
  expect(text('liveEvents-resumeHeight')).toBe(BIG_NEXT);
  // A checkpoint saves the resume height for the filter.
  expect(text('liveEvents-saved')).toBe(BIG_NEXT);
  expect(nativeModule.acknowledgeSubscriptionEvent).toHaveBeenCalledTimes(4);
});

test('should stop once on Stop and show Stopped with the final resume height, saved for the filter', async () => {
  await start('100');
  const id = lastId();

  await press('liveEvents-stop-button');
  await press('liveEvents-stop-button');
  expect(nativeModule.cancelSubscription.mock.calls).toStrictEqual([[id]]);
  expect(text('liveEvents-status')).toBe('Stopping');

  await emit({ type: 'ended', reason: 'removed', resumeHeight: '120' });
  expect(text('liveEvents-status')).toBe('Stopped');
  expect(text('liveEvents-resumeHeight')).toBe('120');
  expect(text('liveEvents-saved')).toBe('120');
  expect(allByTestId('liveEvents-error')).toHaveLength(0);
});

test('should fill fromBlockHeight with the height saved for the filter, and keep heights apart per filter', async () => {
  await start('100');
  await press('liveEvents-stop-button');
  await emit({ type: 'ended', reason: 'removed', resumeHeight: '120' });

  await press('liveEvents-resume-button');
  expect(inputValue('subscribeToEvents-fromBlockHeight-input')).toBe('120');

  await type('subscribeToEvents-documentType-input', 'preorder');
  expect(text('liveEvents-saved')).toBe('(none saved)');
  await type('subscribeToEvents-documentType-input', '');
  expect(text('liveEvents-saved')).toBe('120');

  await start('120');
  expect(nativeModule.subscribeToEvents.mock.calls[1][3]).toStrictEqual({
    fromBlockHeight: '120',
  });
  expect(text('liveEvents-status')).toBe('Streaming');
});

test('should show the error that ended a subscription, and keep its resume height', async () => {
  await start('100');

  await emit({
    type: 'ended',
    reason: 'failed',
    resumeHeight: '101',
    error: {
      domain: 'sdk',
      code: 3,
      consensusCode: null,
      consensusKind: null,
      delivery: null,
      retryable: false,
      message: 'every source failed',
    },
  });

  expect(text('liveEvents-status')).toBe('Ended with an error');
  expect(text('liveEvents-resumeHeight')).toBe('101');
  expect(text('liveEvents-saved')).toBe('101');
  expect(JSON.parse(text('liveEvents-error'))).toMatchObject({
    kind: 'DashSdkError',
    domain: 'sdk',
    code: 3,
    message: 'every source failed',
  });
});

test('should show when its manager closed it', async () => {
  await start('100');

  await emit({ type: 'ended', reason: 'managerClosed', resumeHeight: '100' });

  expect(text('liveEvents-status')).toBe('Ended: its manager closed');
});

test('should show a refused open as the call error', async () => {
  nativeModule.subscribeToEvents.mockRejectedValueOnce(
    Object.assign(new Error('protocol version 16 is not active'), {
      code: NATIVE_ERROR_CODE,
      userInfo: {
        domain: 'sdk',
        code: 5,
        consensusCode: null,
        consensusKind: null,
        delivery: null,
        retryable: false,
        message: 'protocol version 16 is not active',
      },
    }),
  );

  await press('subscribeToEvents-button');

  expect(text('subscribeToEvents-status')).toBe('error');
  expect(output('subscribeToEvents')).toMatchObject({
    ok: false,
    error: { kind: 'DashSdkError', domain: 'sdk', code: 5 },
  });
  expect(text('liveEvents-status')).toBe('Could not open');
});

test('should stop the open run before it starts another', async () => {
  await start('100');
  const first = lastId();

  await start('100');

  expect(nativeModule.cancelSubscription.mock.calls).toStrictEqual([[first]]);
  expect(lastId()).not.toBe(first);
});

test('should cancel the run when the screen is left', async () => {
  await start('100');
  const id = lastId();

  await press('back-button');

  expect(nativeModule.cancelSubscription.mock.calls).toStrictEqual([[id]]);
});
