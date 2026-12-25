/**
 * Stand-in for `react-native` in unit tests.
 * `TurboModuleRegistry.getEnforcing(name)` returns the mock of the native
 * module `name` ({@link nativeModuleOf}), one per name: every method is a
 * `jest.fn()` created on first use, and `onEvent` keeps real subscriptions
 * that {@link emitNativeEvent} delivers to.
 */
type Handler = (event: unknown) => void;

interface ModuleMock {
  readonly proxy: Record<string, jest.Mock>;
  readonly methods: Map<string, jest.Mock>;
  readonly handlers: Set<Handler>;
}

const modules = new Map<string, ModuleMock>();

function createModule(): ModuleMock {
  const methods = new Map<string, jest.Mock>();
  const handlers = new Set<Handler>();
  const onEvent = (handler: Handler): { remove(): void } => {
    handlers.add(handler);
    return { remove: () => handlers.delete(handler) };
  };
  const proxy = new Proxy({} as Record<string, jest.Mock>, {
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
  return { proxy, methods, handlers };
}

function moduleMock(name: string): ModuleMock {
  let mock = modules.get(name);
  if (mock === undefined) {
    mock = createModule();
    modules.set(name, mock);
  }
  return mock;
}

/** The mocked native module `name` (`DashSdk`, `DashSdkWallet`, ...). */
export function nativeModuleOf(name: string): Record<string, jest.Mock> {
  return moduleMock(name).proxy;
}

/** The mocked native module `DashSdk`. */
export const nativeModule = nativeModuleOf('DashSdk');

/** Delivers `event` to every handler subscribed to module `name`, as its native `emitOnEvent` would. */
export function emitNativeEvent(event: unknown, name = 'DashSdk'): void {
  moduleMock(name).handlers.forEach((handler) => handler(event));
}

/** The number of live `onEvent` subscriptions of module `name`, or of every module when omitted. */
export function subscriptionCount(name?: string): number {
  if (name !== undefined) {
    return moduleMock(name).handlers.size;
  }
  return [...modules.values()].reduce((sum, mock) => sum + mock.handlers.size, 0);
}

/** Resets every mocked method of every module. */
export function resetNativeModule(): void {
  modules.forEach((mock) => mock.methods.forEach((method) => method.mockReset()));
}

export const TurboModuleRegistry = {
  getEnforcing: (name: string) => {
    if (!name.startsWith('DashSdk')) {
      throw new Error(`unexpected module ${name}`);
    }
    return nativeModuleOf(name);
  },
};
