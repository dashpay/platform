/**
 * The forwarding cases every module's calls are checked with. An area lists
 * its cases in `tests/cases/<area>.ts` with {@link forward};
 * `tests/forwarding.test.ts` runs every case of every area and fails when an
 * exported function has no case or a spec method is reached by none.
 */
import type * as api from '../../src/index';
import { moduleOfMethod } from './specs';

type Api = typeof api;

/** The name of every exported function that returns a promise. */
export type FnName = {
  [K in keyof Api]: Api[K] extends (...args: any[]) => Promise<unknown> ? K : never;
}[keyof Api];

export type ArgsOf<K extends FnName> = Api[K] extends (...args: infer P) => Promise<unknown> ? P : never;

export interface ForwardCase {
  title: string;
  fn: FnName;
  args: unknown[];
  /** The native module the call must reach. */
  module: string;
  method: string;
  nativeArgs: unknown[];
  result: unknown;
}

/**
 * One public call, the native method it must reach with exactly
 * `nativeArgs`, and the value native resolves with, which the call must
 * return unchanged. The module is the one whose spec declares `method`.
 */
export function forward<K extends FnName>(
  fn: K,
  args: ArgsOf<K>,
  method: string,
  nativeArgs: unknown[],
  result: unknown,
  note = '',
): ForwardCase {
  return {
    title: note === '' ? fn : `${fn} (${note})`,
    fn,
    args,
    module: moduleOfMethod(method),
    method,
    nativeArgs,
    result,
  };
}

/** Test ids used by the cases. */
export const M = 'manager-1';
export const W = 'aa'.repeat(32);
export const I = 'bb'.repeat(32);
export const C = 'cc'.repeat(32);
export const ADDR = 'dd'.repeat(43);
