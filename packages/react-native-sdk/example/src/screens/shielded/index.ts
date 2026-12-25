/**
 * Shielded pool (the package's `shielded.ts`, and the shielded calls of
 * `core.ts`).
 *
 * This area's screens, in the order its rows appear. See "Adding a screen"
 * in the README. They sit where the reference apps put the features: the
 * wallet's shielded pool under Wallets, identities funded from the pool
 * under Identities, the token actions through a pool under Settings >
 * Tokens. `shieldedRowDetail` is the detail every list row pushes.
 */
import type { ScreenEntry } from '../../navigation/types';
import { ShieldedFundScreen } from './ShieldedFundScreen';
import { ShieldedIdentityPoolScreen } from './ShieldedIdentityPoolScreen';
import { ShieldedPendingScreen } from './ShieldedPendingScreen';
import { ShieldedProverScreen } from './ShieldedProverScreen';
import { ShieldedRecoveryScreen } from './ShieldedRecoveryScreen';
import { ShieldedRowDetailScreen } from './ShieldedRowDetailScreen';
import { ShieldedScreen } from './ShieldedScreen';
import { ShieldedSeedScreen } from './ShieldedSeedScreen';
import { ShieldedSpendScreen } from './ShieldedSpendScreen';
import { ShieldedTokenActionsScreen } from './ShieldedTokenActionsScreen';
import { ShieldedTokenPoolsScreen } from './ShieldedTokenPoolsScreen';

export const screens: readonly ScreenEntry[] = [
  {
    tab: 'wallets',
    section: 'Shielded',
    key: 'shielded',
    title: 'Shielded pool',
    Component: ShieldedScreen,
  },
  {
    tab: 'wallets',
    section: 'Shielded',
    key: 'shieldedFund',
    title: 'Fund from Core',
    Component: ShieldedFundScreen,
  },
  {
    tab: 'wallets',
    section: 'Shielded',
    key: 'shieldedPending',
    title: 'Pending fundings',
    Component: ShieldedPendingScreen,
  },
  {
    tab: 'wallets',
    section: 'Shielded',
    key: 'shieldedSpend',
    title: 'Unshield and withdraw',
    Component: ShieldedSpendScreen,
  },
  {
    tab: 'wallets',
    section: 'Shielded',
    key: 'shieldedProver',
    title: 'Prover and fees',
    Component: ShieldedProverScreen,
  },
  {
    tab: 'wallets',
    section: 'Shielded',
    key: 'shieldedRecovery',
    title: 'Identity debit recovery',
    Component: ShieldedRecoveryScreen,
  },
  {
    tab: 'wallets',
    section: 'Shielded',
    key: 'shieldedTokenPools',
    title: 'Token pools',
    Component: ShieldedTokenPoolsScreen,
  },
  {
    tab: 'wallets',
    section: 'Shielded',
    key: 'shieldedSeed',
    title: 'Seed the pool',
    Component: ShieldedSeedScreen,
  },
  {
    tab: 'identities',
    section: 'Shielded pool',
    key: 'shieldedIdentityPool',
    title: 'Identity from the pool',
    Component: ShieldedIdentityPoolScreen,
  },
  {
    tab: 'settings',
    section: 'Tokens',
    key: 'shieldedTokenActions',
    title: 'Token actions through a pool',
    Component: ShieldedTokenActionsScreen,
  },
  {
    tab: 'wallets',
    key: 'shieldedRowDetail',
    title: 'Detail',
    Component: ShieldedRowDetailScreen,
  },
];
