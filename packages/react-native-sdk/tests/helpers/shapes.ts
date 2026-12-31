/**
 * Type-level checks that a public type and its plain native shape agree.
 * A module exposes a native result as its public type by a type assertion
 * alone, so these keep the two in step. A mismatch fails type-checking
 * (`npm run typecheck`, and ts-jest when the test runs).
 *
 * ```ts
 * it('should keep every public type within its native shape', () => {
 *   expect(shape<DashPayProfile, NativeDashPayProfile>(true)).toBe(true);
 * });
 * ```
 */

/**
 * `true` when every variant of the public type `P` fits the plain native
 * shape `N`: each field exists there with a compatible type.
 */
export type Fits<P, N> = [P] extends [N] ? true : never;

/** Every key of every variant of `T`. `keyof` alone gives a union only its common keys. */
type KeysOfEveryVariant<T> = T extends unknown ? keyof T : never;

/**
 * `true` when the public type `P` and the plain native shape `N` name the
 * same fields. `Fits` alone lets a field stay in `P` after it left `N`, since
 * an extra property is still assignable; this fails type-checking for a
 * field either side has and the other lacks.
 */
export type SameKeys<P, N> = [KeysOfEveryVariant<P>] extends [keyof N]
  ? ([keyof N] extends [KeysOfEveryVariant<P>] ? true : never)
  : never;

/**
 * Compiles only when `P` fits `N` and both name the same fields: the
 * argument's type is then `true`, otherwise `never`. Returns its argument.
 */
export function shape<P, N>(agree: Fits<P, N> & SameKeys<P, N>): boolean {
  return agree;
}
