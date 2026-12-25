/**
 * What the native mock resolves with in `__tests__/Coverage.test.tsx`, per
 * call of the package's `core.ts`: the shape each call's own fill-in reads (a
 * list, a review). Every call not listed in any `results/*.ts` resolves
 * `null`.
 */
export const RESULTS: Readonly<Record<string, unknown>> = {
  openManager: 'manager-1',
  loadWallets: [],
  createWallet: 'ab'.repeat(32),
  walletIdentityIds: [],
  discoverIdentities: [],
  parseShieldedTipAmount: '50000000000',
  reviewShieldedTip: {
    recipient: { identityId: 'cd'.repeat(32), address: 'ef'.repeat(43) },
    change: { kind: 'new' },
    unresolved: false,
  },
};
