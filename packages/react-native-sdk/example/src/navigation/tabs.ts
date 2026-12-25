/**
 * The bottom tabs, in display order, as the Swift and Kotlin example apps
 * have them. Settings holds Platform queries, contracts, tokens, state
 * transitions, diagnostics and options. Each tab's button is `tab-<key>`.
 */
import type { TabKey } from './types';

export interface TabEntry {
  key: TabKey;
  title: string;
}

export const TABS: readonly TabEntry[] = [
  { key: 'sync', title: 'Sync' },
  { key: 'wallets', title: 'Wallets' },
  { key: 'identities', title: 'Identities' },
  { key: 'dashpay', title: 'DashPay' },
  { key: 'settings', title: 'Settings' },
];
