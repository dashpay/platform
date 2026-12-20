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
 * Subscribes `handler` to every registered emitter. The returned
 * subscription's `remove()` removes it from all of them. If one emitter
 * throws, the subscriptions already made are removed before the error is
 * rethrown, so a failed call leaves nothing attached.
 */
export function subscribeAll(handler: (event: unknown) => void): EmitterSubscription {
  const subscriptions: EmitterSubscription[] = [];
  try {
    emitters.forEach((emitter) => subscriptions.push(emitter(handler)));
  } catch (error) {
    subscriptions.forEach((subscription) => subscription.remove());
    throw error;
  }
  return {
    remove: () => subscriptions.forEach((subscription) => subscription.remove()),
  };
}
