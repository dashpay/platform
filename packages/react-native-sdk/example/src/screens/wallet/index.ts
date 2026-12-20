/**
 * Wallets: mnemonics, wallets, accounts, balances, transactions and Core
 * payments (the package's `wallet.ts`).
 *
 * This area's screens, in the order its rows appear. See "Adding a screen"
 * in the README.
 */
import type { ScreenEntry } from '../../navigation/types';
import { WalletScreen } from './WalletScreen';

export const screens: readonly ScreenEntry[] = [
  {
    tab: 'wallets',
    section: 'Setup',
    key: 'wallet',
    title: 'Manager and wallets',
    Component: WalletScreen,
  },
];
