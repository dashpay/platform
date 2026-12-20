/**
 * Stand-in for the package's native module (`src/NativeDashSdk.ts`) in the
 * app's tests: every method is a `jest.fn()` made on first use, and
 * `onEvent` keeps real subscriptions that {@link emitNativeEvent} delivers to.
 */
type Handler = (event: unknown) => void;

const handlers = new Set<Handler>();
const methods = new Map<string, jest.Mock>();

function onEvent(handler: Handler): { remove(): void } {
  handlers.add(handler);
  return { remove: () => handlers.delete(handler) };
}

export const nativeModule: Record<string, jest.Mock> = new Proxy(
  {} as Record<string, jest.Mock>,
  {
    get(_target, property) {
      if (property === 'onEvent') {
        return onEvent;
      }
      if (property === '__esModule') {
        return false;
      }
      const name = String(property);
      let method = methods.get(name);
      if (method === undefined) {
        method = jest.fn();
        methods.set(name, method);
      }
      return method;
    },
  },
);

/** Delivers `event` to every subscribed handler, as native `emitOnEvent` would. */
export function emitNativeEvent(event: unknown): void {
  handlers.forEach(handler => handler(event));
}

export function subscriptionCount(): number {
  return handlers.size;
}

/** Every native method that was called, with its calls, by name. */
export function nativeCalls(): Record<string, unknown[][]> {
  const calls: Record<string, unknown[][]> = {};
  methods.forEach((method, name) => {
    if (method.mock.calls.length > 0) {
      calls[name] = method.mock.calls;
    }
  });
  return calls;
}

export function resetNativeModule(): void {
  methods.forEach(method => method.mockReset());
  handlers.clear();
}
