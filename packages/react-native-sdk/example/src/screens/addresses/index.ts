/**
 * Platform addresses: listing, balances, funding, transfers and withdrawals
 * (the package's `addresses.ts`).
 *
 * This area's screens, in the order its rows appear. See "Adding a screen"
 * in the README. The wallet's Platform address screens are on the Wallets
 * tab, as in the reference apps' wallet detail; the address queries are
 * under Settings > Platform queries.
 */
import type { ScreenEntry } from '../../navigation/types';
import { AddressBranchStateScreen } from './AddressBranchStateScreen';
import { AddressQueriesScreen } from './AddressQueriesScreen';
import { AddressSyncQueriesScreen } from './AddressSyncQueriesScreen';
import { AssetLockTopUpsScreen } from './AssetLockTopUpsScreen';
import { BalanceHistoryScreen } from './BalanceHistoryScreen';
import { FundFromCoreScreen } from './FundFromCoreScreen';
import { PlatformAddressDetailScreen } from './PlatformAddressDetailScreen';
import { PlatformAddressesScreen } from './PlatformAddressesScreen';
import { PostQuantumAddressesScreen } from './PostQuantumAddressesScreen';
import { ResumeTopUpScreen } from './ResumeTopUpScreen';
import { TransferScreen } from './TransferScreen';
import { WithdrawScreen } from './WithdrawScreen';

const PLATFORM_ADDRESSES = 'Platform addresses';
const PLATFORM_QUERIES = 'Platform queries';

export const screens: readonly ScreenEntry[] = [
  {
    tab: 'wallets',
    section: PLATFORM_ADDRESSES,
    key: 'platformAddresses',
    title: 'Platform addresses',
    Component: PlatformAddressesScreen,
  },
  {
    tab: 'wallets',
    key: 'platformAddressDetail',
    title: 'Platform address',
    Component: PlatformAddressDetailScreen,
  },
  {
    tab: 'wallets',
    section: PLATFORM_ADDRESSES,
    key: 'platformAddressBalanceHistory',
    title: 'Balance history',
    Component: BalanceHistoryScreen,
  },
  {
    tab: 'wallets',
    section: PLATFORM_ADDRESSES,
    key: 'transferPlatformCredits',
    title: 'Transfer between addresses',
    Component: TransferScreen,
  },
  {
    tab: 'wallets',
    section: PLATFORM_ADDRESSES,
    key: 'withdrawPlatformCredits',
    title: 'Withdraw to Core',
    Component: WithdrawScreen,
  },
  {
    tab: 'wallets',
    section: PLATFORM_ADDRESSES,
    key: 'fundPlatformAddresses',
    title: 'Top up from Core',
    Component: FundFromCoreScreen,
  },
  {
    tab: 'wallets',
    section: PLATFORM_ADDRESSES,
    key: 'walletAssetLocks',
    title: 'Asset-lock top-ups',
    Component: AssetLockTopUpsScreen,
  },
  {
    tab: 'wallets',
    key: 'resumeFundPlatformAddresses',
    title: 'Resume top-up',
    Component: ResumeTopUpScreen,
  },
  {
    tab: 'wallets',
    section: PLATFORM_ADDRESSES,
    key: 'postQuantumAddresses',
    title: 'Post-quantum addresses',
    Component: PostQuantumAddressesScreen,
  },
  {
    tab: 'settings',
    section: PLATFORM_QUERIES,
    key: 'addressQueries',
    title: 'Address info',
    Component: AddressQueriesScreen,
  },
  {
    tab: 'settings',
    section: PLATFORM_QUERIES,
    key: 'addressSyncQueries',
    title: 'Address sync queries',
    Component: AddressSyncQueriesScreen,
  },
  {
    tab: 'settings',
    section: PLATFORM_QUERIES,
    key: 'addressBranchState',
    title: 'Address branch state',
    Component: AddressBranchStateScreen,
  },
];
