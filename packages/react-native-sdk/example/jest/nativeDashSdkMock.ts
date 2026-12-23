/**
 * Stand-in for the package's native modules (`src/Native*.ts`) in the app's
 * tests; `setup.js` mocks every one with {@link nativeModuleOf}. Every method
 * is a `jest.fn()` made on first use, shared by name across modules (method
 * names are unique across the package's specs, which its own tests check),
 * so `nativeModule[call]` and {@link nativeCalls} reach a call of any module.
 * Each module's `onEvent` keeps its own subscriptions, which
 * {@link emitNativeEvent} delivers to.
 */
type Handler = (event: unknown) => void;

const methods = new Map<string, jest.Mock>();
const handlers = new Map<string, Set<Handler>>();
const proxies = new Map<string, Record<string, jest.Mock>>();

function handlersOf(moduleName: string): Set<Handler> {
  let set = handlers.get(moduleName);
  if (set === undefined) {
    set = new Set();
    handlers.set(moduleName, set);
  }
  return set;
}

function method(name: string): jest.Mock {
  let mock = methods.get(name);
  if (mock === undefined) {
    mock = jest.fn();
    methods.set(name, mock);
  }
  return mock;
}

/** The mock of the native module `moduleName` (`DashSdk`, `DashSdkWallet`, ...). */
export function nativeModuleOf(moduleName: string): Record<string, jest.Mock> {
  let proxy = proxies.get(moduleName);
  if (proxy === undefined) {
    const onEvent = (handler: Handler): { remove(): void } => {
      handlersOf(moduleName).add(handler);
      return { remove: () => handlersOf(moduleName).delete(handler) };
    };
    proxy = new Proxy({} as Record<string, jest.Mock>, {
      get(_target, property) {
        if (property === 'onEvent') {
          return onEvent;
        }
        if (property === '__esModule') {
          return false;
        }
        return method(String(property));
      },
    });
    proxies.set(moduleName, proxy);
  }
  return proxy;
}

/** Every method of every module, by name. */
export const nativeModule: Record<string, jest.Mock> =
  nativeModuleOf('DashSdk');

/** Delivers `event` to every handler subscribed to `moduleName`, as its native `emitOnEvent` would. */
export function emitNativeEvent(event: unknown, moduleName = 'DashSdk'): void {
  handlersOf(moduleName).forEach(handler => handler(event));
}

/** The live `onEvent` subscriptions of every module. */
export function subscriptionCount(): number {
  let count = 0;
  handlers.forEach(set => {
    count += set.size;
  });
  return count;
}

/** Every native method that was called, with its calls, by name. */
export function nativeCalls(): Record<string, unknown[][]> {
  const calls: Record<string, unknown[][]> = {};
  methods.forEach((mock, name) => {
    if (mock.mock.calls.length > 0) {
      calls[name] = mock.mock.calls;
    }
  });
  return calls;
}

export function resetNativeModule(): void {
  methods.forEach(mock => mock.mockReset());
  handlers.forEach(set => set.clear());
}
