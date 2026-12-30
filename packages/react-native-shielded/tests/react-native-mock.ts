/**
 * Stand-in for `react-native` in unit tests.
 * `TurboModuleRegistry.getEnforcing('DashShielded')` returns
 * {@link nativeModule}: every method is a `jest.fn()` created on first use.
 */
const methods = new Map<string, jest.Mock>();

/** The mocked native module `DashShielded`. */
export const nativeModule = new Proxy({} as Record<string, jest.Mock>, {
  get(_target, property) {
    const name = String(property);
    let method = methods.get(name);
    if (method === undefined) {
      method = jest.fn();
      methods.set(name, method);
    }
    return method;
  },
});

/** Resets every mocked method. */
export function resetNativeModule(): void {
  methods.forEach((method) => method.mockReset());
}

export const TurboModuleRegistry = {
  getEnforcing: (name: string) => {
    if (name !== 'DashShielded') {
      throw new Error(`unexpected module ${name}`);
    }
    return nativeModule;
  },
};
