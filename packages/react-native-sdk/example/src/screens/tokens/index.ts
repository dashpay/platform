/**
 * Tokens (the package's `tokens.ts`), under Settings as in the reference
 * apps; the token and group queries under Settings > Platform queries, and
 * batch transactions under Settings > State transitions.
 *
 * This area's screens, in the order its rows appear. See "Adding a screen"
 * in the README.
 */
import type { ScreenEntry } from '../../navigation/types';
import { BatchTransactionsScreen } from './BatchTransactionsScreen';
import { GroupQueriesScreen } from './GroupQueriesScreen';
import { TokenActionsScreen } from './TokenActionsScreen';
import { TokenCoSignScreen } from './TokenCoSignScreen';
import { TokenConfigScreen } from './TokenConfigScreen';
import { TokenDetailScreen } from './TokenDetailScreen';
import { TokenGroupActionsScreen } from './TokenGroupActionsScreen';
import { TokenHistoryScreen } from './TokenHistoryScreen';
import { TokenQueriesScreen } from './TokenQueriesScreen';
import { TokensScreen } from './TokensScreen';
import { TokenSyncScreen } from './TokenSyncScreen';

export const screens: readonly ScreenEntry[] = [
  {
    tab: 'settings',
    section: 'Tokens',
    key: 'tokens',
    title: 'Tokens',
    Component: TokensScreen,
  },
  {
    tab: 'settings',
    section: 'Tokens',
    key: 'token-sync',
    title: 'Identity token sync',
    Component: TokenSyncScreen,
  },
  {
    tab: 'settings',
    section: 'Tokens',
    key: 'token-actions',
    title: 'Token actions',
    Component: TokenActionsScreen,
  },
  {
    tab: 'settings',
    section: 'Tokens',
    key: 'token-config',
    title: 'Token configuration',
    Component: TokenConfigScreen,
  },
  {
    tab: 'settings',
    section: 'Tokens',
    key: 'token-group-actions',
    title: 'Pending group actions',
    Component: TokenGroupActionsScreen,
  },
  {
    tab: 'settings',
    section: 'Tokens',
    key: 'token-history',
    title: 'Token history',
    Component: TokenHistoryScreen,
  },
  {
    tab: 'settings',
    key: 'token-detail',
    title: 'Token',
    Component: TokenDetailScreen,
  },
  {
    tab: 'settings',
    key: 'token-cosign',
    title: 'Co-sign a proposal',
    Component: TokenCoSignScreen,
  },
  {
    tab: 'settings',
    section: 'Platform queries',
    key: 'token-queries',
    title: 'Token queries',
    Component: TokenQueriesScreen,
  },
  {
    tab: 'settings',
    section: 'Platform queries',
    key: 'group-queries',
    title: 'Group queries',
    Component: GroupQueriesScreen,
  },
  {
    tab: 'settings',
    section: 'State transitions',
    key: 'batch-transactions',
    title: 'Batch transactions',
    Component: BatchTransactionsScreen,
  },
];
