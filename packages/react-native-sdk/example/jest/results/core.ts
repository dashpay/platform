/**
 * What the native mock resolves with in `__tests__/Coverage.test.tsx`, per
 * call of the package's `core.ts`: the shape each call's own fill-in reads (a
 * list, a review). Every call not listed in any `results/*.ts` resolves
 * `null`.
 */
import { written } from './evidence';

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
  // The shielded writes' twins: the evidence alone, or the balance beside it.
  sendShieldedTipWithWaitResult: written('shielded_transfer'),
  shieldedTransferWithWaitResult: written('shielded_transfer'),
  shieldFromIdentityWithWaitResult: { value: '99000', evidence: written('shield_from_identity') },
  sendContactRequestWithWaitResult: {
    value: { outcome: 'sent', missingShieldedAddress: null },
    evidence: written('dashpay_contact_request'),
  },
  sendPrivateContactRequestWithWaitResult: {
    value: { outcome: 'sent', missingShieldedAddress: null },
    evidence: written('dashpay_private_contact_request'),
  },
};
