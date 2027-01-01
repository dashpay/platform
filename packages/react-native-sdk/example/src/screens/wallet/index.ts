/**
 * Wallets: mnemonics, wallets, accounts, balances, transactions and Core
 * payments (the package's `wallet.ts`).
 *
 * This area's screens, in the order its rows appear. See "Adding a screen"
 * in the README. The screens without a section are details other screens
 * push: an account, a Core address, a transaction.
 */
import type { ScreenEntry } from '../../navigation/types';
import { AccountDetailScreen } from './AccountDetailScreen';
import { AccountsScreen } from './AccountsScreen';
import { CoreAddressDetailScreen } from './CoreAddressDetailScreen';
import { KeyHealthScreen } from './KeyHealthScreen';
import { PendingOperationsScreen } from './PendingOperationsScreen';
import { ProviderKeysScreen } from './ProviderKeysScreen';
import { ReceiveScreen } from './ReceiveScreen';
import { SeedBackupScreen } from './SeedBackupScreen';
import { SendScreen } from './SendScreen';
import { StoredWalletsScreen } from './StoredWalletsScreen';
import { TransactionDetailScreen } from './TransactionDetailScreen';
import { TransactionsScreen } from './TransactionsScreen';
import { WalletDetailScreen } from './WalletDetailScreen';
import { WalletScreen } from './WalletScreen';

export const screens: readonly ScreenEntry[] = [
  {
    tab: 'wallets',
    section: 'Setup',
    key: 'wallet',
    title: 'Manager and wallets',
    Component: WalletScreen,
  },
  {
    tab: 'wallets',
    section: 'Wallets',
    key: 'walletSeedBackup',
    title: 'Create wallet with seed backup',
    Component: SeedBackupScreen,
  },
  {
    tab: 'wallets',
    section: 'Wallets',
    key: 'walletStored',
    title: 'Stored wallets and recovery',
    Component: StoredWalletsScreen,
  },
  {
    tab: 'wallets',
    section: 'Wallets',
    key: 'walletDetail',
    title: 'Wallet detail',
    Component: WalletDetailScreen,
  },
  {
    tab: 'wallets',
    section: 'Wallets',
    key: 'walletPendingOperations',
    title: 'Pending operations',
    Component: PendingOperationsScreen,
  },
  {
    tab: 'wallets',
    section: 'Accounts',
    key: 'walletAccounts',
    title: 'Accounts',
    Component: AccountsScreen,
  },
  {
    tab: 'wallets',
    section: 'Accounts',
    key: 'walletProviderKeys',
    title: 'Provider keys',
    Component: ProviderKeysScreen,
  },
  {
    tab: 'wallets',
    section: 'Core',
    key: 'walletReceive',
    title: 'Receive',
    Component: ReceiveScreen,
  },
  {
    tab: 'wallets',
    section: 'Core',
    key: 'walletSend',
    title: 'Send',
    Component: SendScreen,
  },
  {
    tab: 'wallets',
    section: 'Core',
    key: 'walletTransactions',
    title: 'Transactions',
    Component: TransactionsScreen,
  },
  {
    tab: 'wallets',
    section: 'Security',
    key: 'walletKeyHealth',
    title: 'Key health',
    Component: KeyHealthScreen,
  },
  {
    tab: 'wallets',
    key: 'walletAccountDetail',
    title: 'Account',
    Component: AccountDetailScreen,
  },
  {
    tab: 'wallets',
    key: 'walletCoreAddressDetail',
    title: 'Core address',
    Component: CoreAddressDetailScreen,
  },
  {
    tab: 'wallets',
    key: 'walletTransactionDetail',
    title: 'Transaction',
    Component: TransactionDetailScreen,
  },
];
