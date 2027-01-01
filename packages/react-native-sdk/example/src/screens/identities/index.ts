/**
 * Identities: registration, top-ups, transfers, withdrawals and keys (the
 * package's `identities.ts`), and the identity rows under Settings.
 *
 * This area's screens, in the order its rows appear. See "Adding a screen"
 * in the README. The detail screens (no section) are pushed from the
 * Identities list and the identity detail, as in the reference apps.
 */
import type { ScreenEntry } from '../../navigation/types';
import { CreateIdentityScreen } from './CreateIdentityScreen';
import { IdentitiesScreen } from './IdentitiesScreen';
import { IdentityDetailScreen } from './IdentityDetailScreen';
import { IdentityQueriesScreen } from './IdentityQueriesScreen';
import { IdentityTransitionsScreen } from './IdentityTransitionsScreen';
import { KeyDeriveScreen } from './KeyDeriveScreen';
import { KeyDetailScreen } from './KeyDetailScreen';
import { KeyLimitsScreen } from './KeyLimitsScreen';
import { KeysScreen } from './KeysScreen';
import { LoadIdentityScreen } from './LoadIdentityScreen';
import { SearchIdentitiesScreen } from './SearchIdentitiesScreen';
import { TopUpScreen } from './TopUpScreen';
import { TransferScreen } from './TransferScreen';
import { UnfinishedLocksScreen } from './UnfinishedLocksScreen';
import { UpdateIdentityScreen } from './UpdateIdentityScreen';
import { WithdrawScreen } from './WithdrawScreen';

export const screens: readonly ScreenEntry[] = [
  {
    tab: 'identities',
    section: 'Identities',
    key: 'identities',
    title: 'Identities',
    Component: IdentitiesScreen,
  },
  {
    tab: 'identities',
    section: 'Identities',
    key: 'identity-create',
    title: 'Create identity',
    Component: CreateIdentityScreen,
  },
  {
    tab: 'identities',
    section: 'Identities',
    key: 'identity-load',
    title: 'Load identity',
    Component: LoadIdentityScreen,
  },
  {
    tab: 'identities',
    section: 'Identities',
    key: 'identity-search',
    title: 'Search wallets for identities',
    Component: SearchIdentitiesScreen,
  },
  {
    tab: 'identities',
    section: 'Identities',
    key: 'identity-unfinished-locks',
    title: 'Unfinished asset locks',
    Component: UnfinishedLocksScreen,
  },
  { tab: 'identities', key: 'identity-detail', title: 'Identity', Component: IdentityDetailScreen },
  { tab: 'identities', key: 'identity-top-up', title: 'Top up identity', Component: TopUpScreen },
  { tab: 'identities', key: 'identity-transfer', title: 'Transfer credits', Component: TransferScreen },
  { tab: 'identities', key: 'identity-withdraw', title: 'Withdraw credits', Component: WithdrawScreen },
  { tab: 'identities', key: 'identity-keys', title: 'Identity keys', Component: KeysScreen },
  { tab: 'identities', key: 'identity-key-detail', title: 'Identity key', Component: KeyDetailScreen },
  { tab: 'identities', key: 'identity-update', title: 'Add or disable keys', Component: UpdateIdentityScreen },
  { tab: 'identities', key: 'identity-key-derive', title: 'Derive a key', Component: KeyDeriveScreen },
  { tab: 'identities', key: 'identity-key-limits', title: 'Key limits', Component: KeyLimitsScreen },
  {
    tab: 'settings',
    section: 'Platform queries',
    key: 'identity-queries',
    title: 'Identity queries',
    Component: IdentityQueriesScreen,
  },
  {
    tab: 'settings',
    section: 'State transitions',
    key: 'identity-transitions',
    title: 'Identity transitions',
    Component: IdentityTransitionsScreen,
  },
];
