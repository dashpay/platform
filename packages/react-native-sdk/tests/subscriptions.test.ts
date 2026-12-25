/**
 * Event subscriptions (`subscribeToEvents` in `platform.ts`): the filters and
 * options reach native unchanged, native's events reach the listener in
 * order and one at a time, `remove()` cancels once, and how a subscription
 * ended is told apart with its final resume height. Also the native methods
 * `tests/helpers/specs.ts` lists as `SUBSCRIPTION_METHODS`, which no
 * forwarding case reaches.
 */
import * as api from '../src/index';
import type { NativeSubscriptionEvent } from '../src/NativeDashSdkPlatform';
import type {
  EventSubscription,
  EventSubscriptionEnd,
  StateTransitionFilter,
  SubscribeToEventsOptions,
  SubscriptionEvent,
} from '../src/index';
import type { Fits } from './helpers/shapes';
import { SUBSCRIPTION_METHODS } from './helpers/specs';
import { emitNativeEvent, nativeModuleOf, resetNativeModule, subscriptionCount } from './react-native-mock';

const M = 'manager-1';
const PLATFORM = 'DashSdkPlatform';
const native = () => nativeModuleOf(PLATFORM);

/** Heights above 2^53, which a JavaScript number cannot hold exactly. */
const BIG = '9007199254740993';
const BIG_NEXT = '9007199254740994';
const HASH = 'ab'.repeat(32);
const BYTES = '0203'.repeat(40);

const contract = 'GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec';
const owner = '4EfA9Jrvv3nnCFdSf7fad59851iiTRZ6Wcu6YVJ4iSeF';

/** Lets the task that hands held events to the listener run. */
const nextTask = () => new Promise((resolve) => { setTimeout(resolve, 0); });

/** A native `subscribeToEvents` that resolves `height`. */
function opensAt(height: string): void {
  native().subscribeToEvents.mockResolvedValueOnce(height);
}

/** The subscription id the last `subscribeToEvents` gave native. */
function lastId(): string {
  const { calls } = native().subscribeToEvents.mock;
  return calls[calls.length - 1][1] as string;
}

function emit(event: Omit<NativeSubscriptionEvent, 'subscriptionId'>, id = lastId()): void {
  emitNativeEvent({ subscriptionId: id, ...event }, PLATFORM);
}

const stateTransition = {
  type: 'stateTransition',
  resumeHeight: BIG,
  blockHeight: BIG,
  blockTimeMs: '1766000000123',
  protocolVersion: 16,
  stateTransitionHash: HASH,
  stateTransitionBytes: BYTES,
  matchedFilters: [0, 2],
  matchedBatchPositions: [1],
};
const checkpoint = { type: 'checkpoint', resumeHeight: BIG_NEXT, blockHeight: BIG };

/** Opens a subscription at `height` that records what its listener receives. */
async function open(
  height = BIG,
  filters: StateTransitionFilter[] = [{ type: 'documents', dataContractId: contract }],
  options: SubscribeToEventsOptions = {},
): Promise<{ subscription: EventSubscription; received: SubscriptionEvent[] }> {
  opensAt(height);
  const received: SubscriptionEvent[] = [];
  const subscription = await api.subscribeToEvents(M, filters, options, (event) => received.push(event));
  await nextTask();
  return { subscription, received };
}

beforeEach(() => {
  resetNativeModule();
});

describe('subscription plumbing', () => {
  it('should list exactly the native methods no exported function of the same name forwards to', () => {
    expect(SUBSCRIPTION_METHODS).toStrictEqual(['subscribeToEvents', 'acknowledgeSubscriptionEvent', 'cancelSubscription']);
    expect(typeof (api as Record<string, unknown>).acknowledgeSubscriptionEvent).toBe('undefined');
    expect(typeof (api as Record<string, unknown>).cancelSubscription).toBe('undefined');
  });

  it('should keep every public event field within the plain native event shape', () => {
    type Carried = SubscriptionEvent & { subscriptionId: string; resumeHeight: string };
    const fits: Fits<Carried, NativeSubscriptionEvent> = true;

    expect(fits).toBe(true);
  });
});

describe('subscribeToEvents: filters and options', () => {
  const actions = ['create', 'replace', 'delete', 'transfer', 'updatePrice', 'purchase'] as const;
  const roles = ['any', 'sender', 'recipient'] as const;

  it('should pass a documents filter with every field, every action and every clause unchanged', async () => {
    const filters: StateTransitionFilter[] = [{
      type: 'documents',
      dataContractId: contract,
      documentTypeName: 'domain',
      batchOwnerId: owner,
      actions: actions.map((action) => ({
        action,
        newDocumentWhere: '[{"field":"label","operator":"==","value":"alice"}]',
        originalDocumentWhere: '[{"field":"$id","operator":"in","value":["a","b"]}]',
        ownerIds: [owner],
        price: '{"operator":"<=","value":18446744073709551615}',
      })),
    }];
    const options: SubscribeToEventsOptions = {
      fromBlockHeight: BIG,
      sources: 2,
      idleTimeoutMs: '18446744073709551615',
      maxBackoffMs: '30000',
      interruptedAfterFailures: 3,
    };

    await open(BIG, filters, options);

    expect(native().subscribeToEvents).toHaveBeenCalledTimes(1);
    const [manager, id, sentFilters, sentOptions] = native().subscribeToEvents.mock.calls[0];
    expect(manager).toBe(M);
    expect(typeof id).toBe('string');
    expect(sentFilters).toBe(filters);
    expect(sentOptions).toBe(options);
    expect(sentFilters).toStrictEqual(filters);
    expect(sentOptions).toStrictEqual(options);
  });

  it('should pass a documents filter with its optional fields absent, and actions without clauses', async () => {
    const filters: StateTransitionFilter[] = [
      { type: 'documents', dataContractId: contract },
      { type: 'documents', dataContractId: contract, actions: actions.map((action) => ({ action })) },
    ];

    await open(BIG, filters, {});

    expect(native().subscribeToEvents.mock.calls[0][2]).toStrictEqual([
      { type: 'documents', dataContractId: contract },
      {
        type: 'documents',
        dataContractId: contract,
        actions: [
          { action: 'create' },
          { action: 'replace' },
          { action: 'delete' },
          { action: 'transfer' },
          { action: 'updatePrice' },
          { action: 'purchase' },
        ],
      },
    ]);
    expect(native().subscribeToEvents.mock.calls[0][3]).toStrictEqual({});
  });

  it('should pass an addresses filter with every role, and with none', async () => {
    const addresses = ['tdash1qqzx0pe5hn2s0vkjd3wnyqfv8ymgqqd4hcs3g9e', 'tdash1qr7g7lqzv4t8t7smxzlx3v3d7lyc25k6q5mg2hq'];
    const filters: StateTransitionFilter[] = [
      ...roles.map((role) => ({ type: 'addresses' as const, addresses, role })),
      { type: 'addresses', addresses },
    ];

    await open(BIG, filters, { fromBlockHeight: '1' });

    expect(native().subscribeToEvents.mock.calls[0][2]).toStrictEqual([
      { type: 'addresses', addresses, role: 'any' },
      { type: 'addresses', addresses, role: 'sender' },
      { type: 'addresses', addresses, role: 'recipient' },
      { type: 'addresses', addresses },
    ]);
    expect(native().subscribeToEvents.mock.calls[0][3]).toStrictEqual({ fromBlockHeight: '1' });
  });

  it('should give each subscription its own id', async () => {
    await open();
    const first = lastId();
    await open();

    expect(lastId()).not.toBe(first);
  });
});

describe('subscribeToEvents: opening', () => {
  it('should resolve with the resume height native opened at, kept as the exact decimal string', async () => {
    const { subscription } = await open(BIG);

    expect(subscription.resumeHeight).toBe(BIG);
  });

  it('should reject a refused open with a DashSdkError and stop listening', async () => {
    const userInfo = {
      domain: 'sdk',
      code: 5,
      consensusCode: null,
      consensusKind: null,
      delivery: null,
      retryable: false,
      message: 'protocol version 16 is not active',
    };
    native().subscribeToEvents.mockRejectedValueOnce(
      Object.assign(new Error(userInfo.message), { code: api.NATIVE_ERROR_CODE, userInfo }),
    );
    const listener = jest.fn();
    const before = subscriptionCount(PLATFORM);

    const error = await api.subscribeToEvents(M, [{ type: 'documents', dataContractId: contract }], {}, listener)
      .then(() => { throw new Error('expected a rejection'); }, (reason: unknown) => reason);

    expect(error).toBeInstanceOf(api.DashSdkError);
    expect((error as api.DashSdkError).domain).toBe('sdk');
    expect((error as api.DashSdkError).code).toBe(5);
    expect(subscriptionCount(PLATFORM)).toBe(before);
    expect(native().cancelSubscription).not.toHaveBeenCalled();
    expect(listener).not.toHaveBeenCalled();
  });

  it('should hold an event that arrives before the open resolves, unacknowledged, and hand it over after', async () => {
    let resolveOpen: (height: string) => void = () => undefined;
    native().subscribeToEvents.mockImplementationOnce(() => new Promise((resolve) => { resolveOpen = resolve; }));
    const received: SubscriptionEvent[] = [];
    const opening = api.subscribeToEvents(M, [{ type: 'documents', dataContractId: contract }], {}, (event) => {
      received.push(event);
    });

    emit(checkpoint);
    expect(received).toStrictEqual([]);
    expect(native().acknowledgeSubscriptionEvent).not.toHaveBeenCalled();

    resolveOpen(BIG);
    const subscription = await opening;
    expect(received).toStrictEqual([]);

    await nextTask();
    expect(received).toStrictEqual([{ type: 'checkpoint', blockHeight: BIG }]);
    expect(native().acknowledgeSubscriptionEvent).toHaveBeenCalledTimes(1);
    expect(subscription.resumeHeight).toBe(BIG_NEXT);
  });
});

describe('subscribeToEvents: events', () => {
  it('should decode every kind of event, heights above 2^53 kept exact', async () => {
    const { subscription, received } = await open();

    emit(stateTransition);
    emit(checkpoint);
    emit({ type: 'interrupted', resumeHeight: BIG_NEXT });
    emit({ type: 'resumed', resumeHeight: BIG_NEXT });

    expect(received).toStrictEqual([
      {
        type: 'stateTransition',
        blockHeight: BIG,
        blockTimeMs: '1766000000123',
        protocolVersion: 16,
        stateTransitionHash: HASH,
        stateTransitionBytes: BYTES,
        matchedFilters: [0, 2],
        matchedBatchPositions: [1],
      },
      { type: 'checkpoint', blockHeight: BIG },
      { type: 'interrupted' },
      { type: 'resumed' },
    ]);
    expect(subscription.resumeHeight).toBe(BIG_NEXT);
  });

  it('should deliver in order and acknowledge each event once, after the listener returned', async () => {
    const order: string[] = [];
    native().acknowledgeSubscriptionEvent.mockImplementation(() => order.push('ack'));
    opensAt('100');
    await api.subscribeToEvents(M, [{ type: 'documents', dataContractId: contract }], {}, (event) => {
      order.push(event.type === 'checkpoint' ? `checkpoint ${event.blockHeight}` : event.type);
    });
    await nextTask();
    const id = lastId();

    emit({ ...stateTransition, blockHeight: '100', resumeHeight: '100' });
    emit({ type: 'checkpoint', blockHeight: '100', resumeHeight: '101' });
    emit({ type: 'checkpoint', blockHeight: '101', resumeHeight: '102' });

    expect(order).toStrictEqual(['stateTransition', 'ack', 'checkpoint 100', 'ack', 'checkpoint 101', 'ack']);
    expect(native().acknowledgeSubscriptionEvent.mock.calls).toStrictEqual([[id], [id], [id]]);
  });

  it('should follow the resume height of each event delivered', async () => {
    const heights: string[] = [];
    opensAt('100');
    let subscription: EventSubscription | null = null;
    subscription = await api.subscribeToEvents(M, [{ type: 'documents', dataContractId: contract }], {}, () => {
      heights.push(subscription?.resumeHeight ?? 'none');
    });
    await nextTask();

    emit({ ...stateTransition, blockHeight: '100', resumeHeight: '100' });
    emit({ type: 'checkpoint', blockHeight: '100', resumeHeight: '101' });

    expect(heights).toStrictEqual(['100', '101']);
  });

  it('should ignore the events of another subscription', async () => {
    const { received } = await open();

    emit(checkpoint, 'subscription-of-someone-else');

    expect(received).toStrictEqual([]);
    expect(native().acknowledgeSubscriptionEvent).not.toHaveBeenCalled();
  });

  it('should acknowledge an event whose listener threw, so the next one comes', async () => {
    opensAt(BIG);
    const listener = jest.fn(() => { throw new Error('listener failed'); });
    await api.subscribeToEvents(M, [{ type: 'documents', dataContractId: contract }], {}, listener);
    await nextTask();

    expect(() => emit(checkpoint)).toThrow('listener failed');
    expect(native().acknowledgeSubscriptionEvent).toHaveBeenCalledTimes(1);
  });

  it('should acknowledge an event of a type this version does not know, without calling the listener', async () => {
    const { received } = await open();

    emit({ type: 'somethingNew', resumeHeight: BIG });

    expect(received).toStrictEqual([]);
    expect(native().acknowledgeSubscriptionEvent).toHaveBeenCalledTimes(1);
  });
});

describe('subscribeToEvents: remove() and the end', () => {
  it('should stop delivery and cancel natively once, however often remove() is called', async () => {
    const { subscription, received } = await open();
    const id = lastId();

    emit(checkpoint);
    subscription.remove();
    subscription.remove();
    emit({ type: 'checkpoint', blockHeight: BIG_NEXT, resumeHeight: '9007199254740995' });

    expect(received).toStrictEqual([{ type: 'checkpoint', blockHeight: BIG }]);
    expect(native().cancelSubscription.mock.calls).toStrictEqual([[id]]);
    expect(native().acknowledgeSubscriptionEvent).toHaveBeenCalledTimes(1);
    // The dropped event does not move the height; the end gives the final one.
    expect(subscription.resumeHeight).toBe(BIG_NEXT);
  });

  it('should end removed after remove(), with the final resume height, and stop listening', async () => {
    const { subscription } = await open();
    const id = lastId();
    const listening = subscriptionCount(PLATFORM);
    emit(checkpoint);

    subscription.remove();
    emit({ type: 'ended', reason: 'removed', resumeHeight: '9007199254740995' }, id);
    const end = await subscription.ended;

    expect(end).toStrictEqual({ kind: 'removed', resumeHeight: '9007199254740995' });
    expect(subscription.resumeHeight).toBe('9007199254740995');
    expect(subscriptionCount(PLATFORM)).toBe(listening - 1);
    subscription.remove();
    expect(native().cancelSubscription).toHaveBeenCalledTimes(1);
  });

  it('should end failed with the SDK error as a DashSdkError and the final resume height', async () => {
    const { subscription, received } = await open();
    const listening = subscriptionCount(PLATFORM);
    emit(checkpoint);

    emit({
      type: 'ended',
      reason: 'failed',
      resumeHeight: BIG_NEXT,
      error: {
        domain: 'sdk',
        code: 3,
        consensusCode: null,
        consensusKind: null,
        delivery: null,
        heldAssetLock: null,
        retryable: false,
        message: 'every source failed',
        batchIntent: null,
        batchMayStillExecute: null,
      },
    });
    const end: EventSubscriptionEnd = await subscription.ended;

    expect(end.kind).toBe('failed');
    expect(end.resumeHeight).toBe(BIG_NEXT);
    const { error } = end as Extract<EventSubscriptionEnd, { kind: 'failed' }>;
    expect(error).toBeInstanceOf(api.DashSdkError);
    expect(api.isDashSdkError(error)).toBe(true);
    expect([error.domain, error.code, error.retryable, error.message]).toStrictEqual(['sdk', 3, false, 'every source failed']);
    expect(received).toStrictEqual([{ type: 'checkpoint', blockHeight: BIG }]);
    expect(subscription.resumeHeight).toBe(BIG_NEXT);
    expect(subscriptionCount(PLATFORM)).toBe(listening - 1);

    // Removing after the end does nothing natively.
    subscription.remove();
    expect(native().cancelSubscription).not.toHaveBeenCalled();
  });

  it('should tell a clean end and an error end apart', async () => {
    const clean = await open();
    const cleanId = lastId();
    const failed = await open();
    const failedId = lastId();

    clean.subscription.remove();
    emit({ type: 'ended', reason: 'removed', resumeHeight: '10' }, cleanId);
    emit({
      type: 'ended',
      reason: 'failed',
      resumeHeight: '20',
      error: {
        domain: 'sdk', code: 3, consensusCode: null, consensusKind: null, delivery: null, retryable: false, message: 'x',
      },
    }, failedId);

    const [cleanEnd, failedEnd] = await Promise.all([clean.subscription.ended, failed.subscription.ended]);
    expect(cleanEnd).toStrictEqual({ kind: 'removed', resumeHeight: '10' });
    expect(failedEnd.kind).toBe('failed');
    expect(failedEnd.resumeHeight).toBe('20');
  });

  it('should end managerClosed when the subscription\'s manager closes', async () => {
    const { subscription, received } = await open();

    emit({ type: 'ended', reason: 'managerClosed', resumeHeight: BIG });

    expect(await subscription.ended).toStrictEqual({ kind: 'managerClosed', resumeHeight: BIG });
    expect(received).toStrictEqual([]);
    expect(native().cancelSubscription).not.toHaveBeenCalled();
  });

  it('should still end when the end arrives held, before the listener was handed anything', async () => {
    let resolveOpen: (height: string) => void = () => undefined;
    native().subscribeToEvents.mockImplementationOnce(() => new Promise((resolve) => { resolveOpen = resolve; }));
    const listener = jest.fn();
    const opening = api.subscribeToEvents(M, [{ type: 'documents', dataContractId: contract }], {}, listener);

    emit(checkpoint);
    emit({ type: 'ended', reason: 'managerClosed', resumeHeight: BIG_NEXT });
    resolveOpen(BIG);
    const subscription = await opening;
    subscription.remove();
    await nextTask();

    expect(await subscription.ended).toStrictEqual({ kind: 'managerClosed', resumeHeight: BIG_NEXT });
    expect(listener).not.toHaveBeenCalled();
  });

  it('should still end when the listener of a held event throws before the held end is handed over', async () => {
    jest.useFakeTimers();
    try {
      let resolveOpen: (height: string) => void = () => undefined;
      native().subscribeToEvents.mockImplementationOnce(() => new Promise((resolve) => { resolveOpen = resolve; }));
      const listener = jest.fn(() => { throw new Error('listener failed'); });
      const opening = api.subscribeToEvents(M, [{ type: 'documents', dataContractId: contract }], {}, listener);

      emit(checkpoint);
      emit({ type: 'ended', reason: 'removed', resumeHeight: BIG_NEXT });
      resolveOpen(BIG);
      const subscription = await opening;

      // The listener's error still reaches the app, after the end was handed over.
      expect(() => jest.runOnlyPendingTimers()).toThrow('listener failed');
      expect(listener).toHaveBeenCalledTimes(1);
      expect(native().acknowledgeSubscriptionEvent).toHaveBeenCalledTimes(1);
      expect(await subscription.ended).toStrictEqual({ kind: 'removed', resumeHeight: BIG_NEXT });
      expect(subscription.resumeHeight).toBe(BIG_NEXT);
    } finally {
      jest.useRealTimers();
    }
  });
});
