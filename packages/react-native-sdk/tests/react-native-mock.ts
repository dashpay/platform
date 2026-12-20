/**
 * Stand-in for `react-native` in unit tests. `TurboModuleRegistry.getEnforcing`
 * returns {@link nativeModule}: every method is a `jest.fn()` created on first
 * use, and `onEvent` keeps real subscriptions that {@link emitNativeEvent}
 * delivers to.
 */
type Handler = (event: unknown) => void;

const handlers = new Set<Handler>();
const methods = new Map<string, jest.Mock>();

function onEvent(handler: Handler): { remove(): void } {
  handlers.add(handler);
  return { remove: () => handlers.delete(handler) };
}

/** The mocked native module. */
export const nativeModule: Record<string, jest.Mock> = new Proxy({} as Record<string, jest.Mock>, {
  get(_target, property) {
    if (property === 'onEvent') {
      return onEvent;
    }
    const name = String(property);
    let method = methods.get(name);
    if (method === undefined) {
      method = jest.fn();
      methods.set(name, method);
    }
    return method;
  },
});

/** Delivers `event` to every subscribed handler, as native `emitOnEvent` would. */
export function emitNativeEvent(event: unknown): void {
  handlers.forEach((handler) => handler(event));
}

/** The number of live `onEvent` subscriptions. */
export function subscriptionCount(): number {
  return handlers.size;
}

/** Resets every mocked method. */
export function resetNativeModule(): void {
  methods.forEach((method) => method.mockReset());
}

export const TurboModuleRegistry = {
  getEnforcing: (name: string) => {
    if (name !== 'DashSdk') {
      throw new Error(`unexpected module ${name}`);
    }
    return nativeModule;
  },
};
