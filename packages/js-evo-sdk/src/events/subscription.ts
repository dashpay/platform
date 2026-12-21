import type * as wasm from '../wasm.js';

/**
 * A subscription to committed state transitions, read with `for await`:
 *
 * ```typescript
 * const subscription = sdk.events.subscribe(filters, { fromBlockHeight: saved });
 * for await (const event of subscription) {
 *   if (event.type === 'checkpoint') save(subscription.resumeHeight);
 * }
 * ```
 *
 * Leaving the loop early (`break`, `return`, or a throw in its body) closes the subscription,
 * as `close()` does. A `close()` while a read waits ends the iteration without an error. An
 * error that ends the subscription ends the iteration by throwing it. Either way the
 * subscription's streams are released, and `resumeHeight` keeps the height to resume from.
 */
export class EventSubscription implements AsyncIterableIterator<wasm.SubscriptionEvent> {
  private readonly opening: Promise<wasm.StateTransitionSubscription>;

  private subscription?: wasm.StateTransitionSubscription;

  private ended = false;

  private endedResumeHeight?: bigint;

  constructor(opening: Promise<wasm.StateTransitionSubscription>) {
    this.opening = opening.then((subscription) => {
      if (this.ended) {
        // Closed while it opened.
        EventSubscription.release(subscription);
      } else {
        this.subscription = subscription;
      }
      return subscription;
    });
    // A failure to open is thrown by the first `next()`; it is not left unhandled meanwhile.
    this.opening.catch(() => {});
  }

  /**
   * The height to pass as `fromBlockHeight` after a restart: the last checkpoint + 1, at first
   * the height the subscription started at. It never goes down, and stays readable once the
   * subscription has ended, which is when to save it. `undefined` until the subscription has
   * opened, and when it never did.
   */
  get resumeHeight(): bigint | undefined {
    return this.subscription?.resumeHeight ?? this.endedResumeHeight;
  }

  /** Whether the subscription has ended: closed, left, or ended by an error. */
  get closed(): boolean {
    return this.ended;
  }

  [Symbol.asyncIterator](): AsyncIterableIterator<wasm.SubscriptionEvent> {
    return this;
  }

  async next(): Promise<IteratorResult<wasm.SubscriptionEvent, undefined>> {
    if (this.ended) {
      return { done: true, value: undefined };
    }
    let event: wasm.SubscriptionEvent | undefined;
    try {
      const subscription = await this.opening;
      if (this.ended) {
        return { done: true, value: undefined };
      }
      event = await subscription.next();
    } catch (error) {
      this.close();
      throw error;
    }
    if (event === undefined) {
      this.close();
      return { done: true, value: undefined };
    }
    return { done: false, value: event };
  }

  /** Called when a `for await` loop is left early: closes the subscription. */
  async return(): Promise<IteratorResult<wasm.SubscriptionEvent, undefined>> {
    this.close();
    return { done: true, value: undefined };
  }

  /**
   * End the subscription and release its streams. A pending `next()` resolves as done.
   * Calling it again does nothing.
   */
  close(): void {
    if (this.ended) {
      return;
    }
    this.ended = true;
    const { subscription } = this;
    if (subscription) {
      this.subscription = undefined;
      this.endedResumeHeight = EventSubscription.release(subscription);
    }
  }

  /** Close and free a wasm subscription, returning its resume height. */
  private static release(subscription: wasm.StateTransitionSubscription): bigint {
    subscription.close();
    const { resumeHeight } = subscription;
    subscription.free();
    return resumeHeight;
  }
}
