/**
 * The JavaScript half of an event subscription (`subscribeToEvents` in
 * `platform.ts`). It marshals only: what is delivered, when, and what the
 * resume height is are the SDK's.
 *
 * - **Routing.** Each subscription gets an id here, unique in this
 *   JavaScript instance, and listens to `DashSdkPlatform`'s `onEvent` before
 *   asking native to open it, so no event of it can be missed. Native names
 *   the id in each event; events of other ids are ignored.
 * - **One event at a time.** Native reads the next event from the SDK only
 *   after this side has acknowledged the one before
 *   (`acknowledgeSubscriptionEvent`), which it does once the listener has
 *   returned. Nothing queues without bound between the SDK and the
 *   listener, and the resume height never passes an event the listener did
 *   not receive.
 * - **Before the open resolves.** An event that arrives before
 *   `subscribeToEvents` has resolved (the two travel separately) is held,
 *   unacknowledged, and handed to the listener in a later task, once the
 *   caller holds the subscription.
 * - **The end.** Native sends `ended` last, after a cancel, a manager close
 *   or an SDK error; it resolves `ended` and the emitter subscription is
 *   dropped. A JavaScript reload sends nothing: native cancels every
 *   subscription of the torn-down module itself.
 */
import NativePlatform from '../NativeDashSdkPlatform';
import type { NativeSubscriptionEvent } from '../NativeDashSdkPlatform';
import { DashSdkError, NATIVE_ERROR_CODE } from '../errors';
import type {
  EventSubscription,
  EventSubscriptionEnd,
  StateTransitionFilter,
  SubscribeToEventsOptions,
  SubscriptionEvent,
} from '../platform';
import type { DashSdkErrorInfo, ManagerId, UInt64String } from '../types';
import { call } from './call';
import type { EmitterSubscription } from './events';

let lastId = 0;

/** A subscription id no other subscription of this JavaScript instance has. */
function nextId(): string {
  lastId += 1;
  return `subscription-${lastId}`;
}

/** The public event a native event carries, or `null` for `ended` and for a type this version does not know. */
function publicEvent(event: NativeSubscriptionEvent): SubscriptionEvent | null {
  switch (event.type) {
    case 'stateTransition':
      return {
        type: 'stateTransition',
        blockHeight: event.blockHeight as UInt64String,
        blockTimeMs: event.blockTimeMs as UInt64String,
        protocolVersion: event.protocolVersion as number,
        stateTransitionHash: event.stateTransitionHash as string,
        stateTransitionBytes: event.stateTransitionBytes as string,
        matchedFilters: event.matchedFilters as number[],
        matchedBatchPositions: event.matchedBatchPositions as number[],
      };
    case 'checkpoint':
      return { type: 'checkpoint', blockHeight: event.blockHeight as UInt64String };
    case 'interrupted':
      return { type: 'interrupted' };
    case 'resumed':
      return { type: 'resumed' };
    default:
      return null;
  }
}

/**
 * The error an `ended` event of reason `failed` carries, read as every
 * rejection of the package is (`DashSdkError.fromNative`).
 */
function errorOf(event: NativeSubscriptionEvent): DashSdkError {
  const error = DashSdkError.fromNative({ code: NATIVE_ERROR_CODE, userInfo: event.error });
  if (error !== null) {
    return error;
  }
  // Native always sends the fields with `failed`; this keeps the type total.
  const info: DashSdkErrorInfo = {
    domain: 'bridge',
    code: null,
    consensusCode: null,
    consensusKind: null,
    delivery: null,
    retryable: false,
    message: 'the subscription failed and native sent no error fields',
  };
  return new DashSdkError(info, event);
}

/** The end an `ended` event reports. */
function endOf(event: NativeSubscriptionEvent): EventSubscriptionEnd {
  const { resumeHeight } = event;
  if (event.reason === 'failed') {
    return { kind: 'failed', error: errorOf(event), resumeHeight };
  }
  return { kind: event.reason as 'removed' | 'managerClosed', resumeHeight };
}

/** One subscription's state, from before its open to its end. */
class Subscription {
  readonly id = nextId();

  readonly ended: Promise<EventSubscriptionEnd>;

  private height: UInt64String = '0';

  /** Set once the caller holds the subscription: events go to the listener from then on. */
  private delivering = false;

  /** Events that arrived before `delivering`, in order. */
  private held: NativeSubscriptionEvent[] = [];

  private removed = false;

  private finished = false;

  private settle: (end: EventSubscriptionEnd) => void = () => undefined;

  private readonly emitter: EmitterSubscription;

  constructor(private readonly listener: (event: SubscriptionEvent) => void) {
    this.ended = new Promise((resolve) => {
      this.settle = resolve;
    });
    this.emitter = NativePlatform.onEvent((event) => this.receive(event));
  }

  get resumeHeight(): UInt64String {
    return this.height;
  }

  /**
   * The open resolved with `height`: hand over what was held once the caller
   * has the subscription. A listener that throws does not stop the rest,
   * the end included: the first error is thrown once all were handed over,
   * as a delivered event's listener error is.
   */
  opened(height: UInt64String): void {
    this.height = height;
    setTimeout(() => {
      this.delivering = true;
      const { held } = this;
      this.held = [];
      const failures: unknown[] = [];
      held.forEach((event) => {
        try {
          this.handle(event);
        } catch (error) {
          failures.push(error);
        }
      });
      if (failures.length > 0) {
        throw failures[0];
      }
    }, 0);
  }

  /** The open was refused: native keeps nothing of it, and nothing more is listened to. */
  discard(): void {
    this.finished = true;
    this.held = [];
    this.emitter.remove();
  }

  remove(): void {
    if (this.removed || this.finished) {
      return;
    }
    this.removed = true;
    // Held events stay: `handle` drops all but an `ended` one.
    NativePlatform.cancelSubscription(this.id);
  }

  private receive(event: NativeSubscriptionEvent): void {
    if (event.subscriptionId !== this.id || this.finished) {
      return;
    }
    if (!this.delivering) {
      this.held.push(event);
      return;
    }
    this.handle(event);
  }

  private handle(event: NativeSubscriptionEvent): void {
    if (this.finished) {
      return;
    }
    if (event.type === 'ended') {
      this.finished = true;
      this.height = event.resumeHeight;
      this.emitter.remove();
      this.settle(endOf(event));
      return;
    }
    // After `remove()` the event is dropped unacknowledged: the cancel
    // already released native's wait for it.
    if (this.removed) {
      return;
    }
    this.height = event.resumeHeight;
    const shown = publicEvent(event);
    try {
      if (shown !== null) {
        this.listener(shown);
      }
    } finally {
      NativePlatform.acknowledgeSubscriptionEvent(this.id);
    }
  }
}

/** `subscribeToEvents`: opens the subscription and returns what the caller may use of it. */
export async function openEventSubscription(
  managerId: ManagerId,
  filters: StateTransitionFilter[],
  options: SubscribeToEventsOptions,
  listener: (event: SubscriptionEvent) => void,
): Promise<EventSubscription> {
  const subscription = new Subscription(listener);
  let height: UInt64String;
  try {
    height = await call(() => NativePlatform.subscribeToEvents(managerId, subscription.id, filters, options));
  } catch (error) {
    subscription.discard();
    throw error;
  }
  subscription.opened(height);
  return {
    get resumeHeight() {
      return subscription.resumeHeight;
    },
    ended: subscription.ended,
    remove: () => subscription.remove(),
  };
}
