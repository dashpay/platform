/**
 * The native event emitters every `addListener` subscription fans in from.
 *
 * Each native module that declares a `readonly onEvent:
 * CodegenTypes.EventEmitter<...>` registers it here once, when its file is
 * imported:
 *
 * ```ts
 * registerEmitter((handler) => NativeDashSdkSync.onEvent(handler));
 * ```
 *
 * `src/index.ts` imports every module's file, so every emitter is registered
 * before the host can call `addListener`.
 */

/** A subscription to one emitter, as React Native returns it. */
export interface EmitterSubscription {
  remove(): void;
}

/** Subscribes `handler` to one native module's events. */
export type NativeEmitter = (handler: (event: unknown) => void) => EmitterSubscription;

const emitters: NativeEmitter[] = [];

/** Adds a module's emitter to those every later {@link subscribeAll} subscribes to. */
export function registerEmitter(emitter: NativeEmitter): void {
  emitters.push(emitter);
}

/**
 * Removes every subscription, also when one `remove()` throws; then throws
 * the first such error, if any.
 */
function removeEach(subscriptions: EmitterSubscription[]): void {
  const failures: unknown[] = [];
  subscriptions.forEach((subscription) => {
    try {
      subscription.remove();
    } catch (error) {
      failures.push(error);
    }
  });
  if (failures.length > 0) {
    throw failures[0];
  }
}

/**
 * Subscribes `handler` to every registered emitter. The returned
 * subscription's `remove()` removes it from all of them, each one even when
 * another's removal throws. If one emitter throws, the subscriptions already
 * made are removed before that error is rethrown (an error from one of those
 * removals is dropped in its favour), so a failed call leaves nothing
 * attached.
 */
export function subscribeAll(handler: (event: unknown) => void): EmitterSubscription {
  const subscriptions: EmitterSubscription[] = [];
  try {
    emitters.forEach((emitter) => subscriptions.push(emitter(handler)));
  } catch (error) {
    try {
      removeEach(subscriptions);
    } catch {
      // The subscription error is the one the caller needs to see.
    }
    throw error;
  }
  return {
    remove: () => removeEach(subscriptions),
  };
}
