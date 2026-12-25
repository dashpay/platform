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
 * as `close()` does. A `close()` while a read waits ends the iteration without an error, also
 * while the subscription is still opening. An error that ends the subscription ends the
 * iteration by throwing it. Either way the subscription's streams are released, and
 * `resumeHeight` keeps the height to resume from.
 */
export class EventSubscription implements AsyncIterableIterator<wasm.SubscriptionEvent> {
  private readonly opening: Promise<wasm.StateTransitionSubscription>;

  /** Resolves when the subscription is closed, so a read waiting on the opening ends. */
  private readonly closing: Promise<undefined>;

  private signalClosing!: () => void;

  private subscription?: wasm.StateTransitionSubscription;

  /** The read of the WASM subscription in progress, if any. */
  private reading?: Promise<unknown>;

  private ended = false;

  private endedResumeHeight?: bigint;

  constructor(opening: Promise<wasm.StateTransitionSubscription>) {
    this.closing = new Promise((resolve) => {
      this.signalClosing = () => resolve(undefined);
    });
    this.opening = opening.then((subscription) => {
      if (this.ended) {
        // Closed while it opened: its resume height is still the one to resume from.
        this.release(subscription);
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
      // A close while the subscription opens ends this read at once: the opening is not
      // waited for, and a failure of it after the close is not this read's to throw.
      const subscription = await Promise.race([this.opening, this.closing]);
      if (this.ended || subscription === undefined) {
        return { done: true, value: undefined };
      }
      const reading = subscription.next();
      this.reading = reading;
      try {
        event = await reading;
      } finally {
        if (this.reading === reading) {
          this.reading = undefined;
        }
      }
    } catch (error) {
      if (this.ended) {
        return { done: true, value: undefined };
      }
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
    this.signalClosing();
    const { subscription, reading } = this;
    if (subscription) {
      this.release(subscription, reading);
    }
  }

  /**
   * Close a WASM subscription, keep its resume height and free it. A read in progress gives
   * the subscription back as it settles, which can move the resume height, so the height is
   * read, and the subscription freed, only after `reading` settled.
   */
  private release(
    subscription: wasm.StateTransitionSubscription,
    reading?: Promise<unknown>,
  ): void {
    subscription.close();
    const finish = () => {
      this.endedResumeHeight = subscription.resumeHeight;
      if (this.subscription === subscription) {
        this.subscription = undefined;
      }
      subscription.free();
    };
    if (reading) {
      reading.then(finish, finish);
    } else {
      finish();
    }
  }
}
