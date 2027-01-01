/**
 * Every call of every module forwards its arguments unchanged to its native
 * method and returns what native returns, and every rejection becomes a
 * `DashSdkError` with the native fields intact. The one change is the
 * `$nullFields` list `tokenUpdateConfig` and `executeBatch` add for iOS
 * (`src/internal/null-fields.ts`), which their cases list.
 *
 * The cases live per area in `tests/cases/<area>.ts`. This file fails when an
 * exported function has no case, or when a method of any spec
 * (`src/Native*.ts`) is reached by none: a method added to a spec without an
 * exported function, or a function added without a case, fails here.
 */
import * as api from '../src/index';
import { nativeModuleOf, resetNativeModule } from './react-native-mock';
import type { ForwardCase } from './helpers/forwarding';
import { NOT_FORWARDED, readSpecs } from './helpers/specs';
import { cases as addresses } from './cases/addresses';
import { cases as contracts } from './cases/contracts';
import { cases as core, tipArgs } from './cases/core';
import { cases as dashpay } from './cases/dashpay';
import { cases as identities } from './cases/identities';
import { cases as names } from './cases/names';
import { cases as voting } from './cases/voting';
import { cases as platform } from './cases/platform';
import { cases as shielded } from './cases/shielded';
import { cases as sync } from './cases/sync';
import { cases as tokens } from './cases/tokens';
import { cases as wallet } from './cases/wallet';

const cases: ForwardCase[] = [
  ...core,
  ...wallet,
  ...sync,
  ...addresses,
  ...identities,
  ...names,
  ...voting,
  ...dashpay,
  ...shielded,
  ...contracts,
  ...tokens,
  ...platform,
];

/**
 * Exported functions that are not calls of a native method, and the two
 * that do not resolve native's value as it is: `subscribeToEvents`, which
 * resolves a subscription object (`tests/subscriptions.test.ts`), and
 * `discoverPostQuantumAddresses` (`tests/post-quantum-discovery.test.ts`).
 */
const NOT_CALLS = [
  'addListener',
  'isDashSdkError',
  'DashSdkError',
  'PostQuantumDiscoveryStop',
  'subscribeToEvents',
  'discoverPostQuantumAddresses',
];

function invoke(c: ForwardCase): Promise<unknown> {
  return (api[c.fn] as (...args: unknown[]) => Promise<unknown>)(...c.args);
}

function native(c: ForwardCase): jest.Mock {
  return nativeModuleOf(c.module)[c.method];
}

beforeEach(() => {
  resetNativeModule();
});

describe('forwarding', () => {
  it.each(cases.map((c) => [c.title, c]))(
    'should forward the exact arguments and return the native result unchanged: %s',
    async (_title, c) => {
      native(c).mockResolvedValueOnce(c.result);

      const result = await invoke(c);

      expect(native(c)).toHaveBeenCalledTimes(1);
      expect(native(c).mock.calls[0]).toStrictEqual(c.nativeArgs);
      expect(result).toBe(c.result);
    },
  );

  it('should pass argument objects through without copying them', async () => {
    nativeModuleOf('DashSdk').sendShieldedTip.mockResolvedValueOnce(undefined);

    await api.sendShieldedTip('manager-1', tipArgs);

    expect(nativeModuleOf('DashSdk').sendShieldedTip.mock.calls[0][1]).toBe(tipArgs);
  });

  it('should have a forwarding case for every exported function', () => {
    const exported = Object.entries(api)
      .filter(([name, value]) => typeof value === 'function' && !NOT_CALLS.includes(name))
      .map(([name]) => name)
      .sort();
    const covered = [...new Set(cases.map((c) => c.fn))].sort();

    expect(covered).toStrictEqual(exported);
  });

  it('should reach every method of every native spec', () => {
    const reached = [...new Set(cases.map((c) => `${c.module}.${c.method}`))].sort();
    const declared = readSpecs()
      .flatMap((spec) => spec.methods
        .filter((method) => !NOT_FORWARDED.includes(method))
        .map((method) => `${spec.module}.${method}`))
      .sort();

    expect(reached).toStrictEqual(declared);
  });

  it('should reach each method through the exported function of the same name', () => {
    const renamed = cases.filter((c) => c.fn !== c.method).map((c) => c.title);

    expect(renamed).toStrictEqual([]);
  });
});

describe('errors', () => {
  it.each(cases.map((c) => [c.title, c]))(
    'should reject with domain, code, delivery and retryable intact: %s',
    async (_title, c) => {
      const userInfo = {
        domain: 'wallet',
        code: 18,
        consensusCode: 40722,
        consensusKind: 'state',
        delivery: 'maybeSent',
        retryable: false,
        message: 'shielded spend unconfirmed',
      };
      const rejection = Object.assign(new Error('shielded spend unconfirmed'), {
        code: api.NATIVE_ERROR_CODE,
        userInfo,
      });
      native(c).mockRejectedValueOnce(rejection);

      const error = await invoke(c).then(
        () => { throw new Error('expected a rejection'); },
        (reason: unknown) => reason,
      );

      expect(error).toBeInstanceOf(api.DashSdkError);
      expect(api.isDashSdkError(error)).toBe(true);
      const sdkError = error as api.DashSdkError;
      expect(sdkError.domain).toBe('wallet');
      expect(sdkError.code).toBe(18);
      expect(sdkError.consensusCode).toBe(40722);
      expect(sdkError.consensusKind).toBe('state');
      expect(sdkError.delivery).toBe('maybeSent');
      expect(sdkError.retryable).toBe(false);
      expect(sdkError.message).toBe('shielded spend unconfirmed');
      expect(sdkError.cause).toBe(rejection);
    },
  );
});
