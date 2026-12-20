/**
 * What the native mock resolves with in `__tests__/Coverage.test.tsx`, per
 * call of the package's `identities.ts`, where a screen's fill-in reads the result
 * (a list, an object). Every call not listed in any `results/*.ts` resolves
 * `null`.
 */
export const RESULTS: Readonly<Record<string, unknown>> = {};
