/**
 * Sync: Core SPV and Platform sync status and their events (the package's
 * `sync.ts`). The Sync tab's home also shows the event log.
 *
 * This area's screens, in the order its rows appear. See "Adding a screen"
 * in the README. The reference apps put the masternodes a wallet owns and
 * the tracked masternodes on the Identities tab and the ban list in
 * Settings, so these do too. Tracked Masternodes and its detail follow the
 * reference apps' screens; Tracked masternode calls holds the same calls one
 * `Action` each.
 */
import type { ScreenEntry } from '../../navigation/types';
import { BannedAddressesScreen } from './BannedAddressesScreen';
import { CoreSyncScreen } from './CoreSyncScreen';
import { DashPaySyncStatusScreen } from './DashPaySyncStatusScreen';
import { MasternodeDetailScreen } from './MasternodeDetailScreen';
import { MasternodesScreen } from './MasternodesScreen';
import { PlatformSyncScreen } from './PlatformSyncScreen';
import { ResyncScreen } from './ResyncScreen';
import { ShieldedSyncStatusScreen } from './ShieldedSyncStatusScreen';
import { TrackedMasternodeCallsScreen } from './TrackedMasternodeCallsScreen';
import { TrackedMasternodeDetailScreen } from './TrackedMasternodeDetailScreen';
import { TrackedMasternodesScreen } from './TrackedMasternodesScreen';

export const screens: readonly ScreenEntry[] = [
  {
    tab: 'sync',
    section: 'Sync status',
    key: 'syncCore',
    title: 'Core (SPV)',
    Component: CoreSyncScreen,
  },
  {
    tab: 'sync',
    section: 'Sync status',
    key: 'syncPlatform',
    title: 'Platform addresses',
    Component: PlatformSyncScreen,
  },
  {
    tab: 'sync',
    section: 'Sync status',
    key: 'syncDashPay',
    title: 'DashPay',
    Component: DashPaySyncStatusScreen,
  },
  {
    tab: 'sync',
    section: 'Sync status',
    key: 'syncShielded',
    title: 'Shielded',
    Component: ShieldedSyncStatusScreen,
  },
  {
    tab: 'sync',
    section: 'Sync status',
    key: 'syncResync',
    title: 'Resync wallet',
    Component: ResyncScreen,
  },
  {
    tab: 'identities',
    section: 'Masternodes',
    key: 'masternodes',
    title: 'Masternodes',
    Component: MasternodesScreen,
  },
  {
    tab: 'identities',
    key: 'masternodeDetail',
    title: 'Masternode',
    Component: MasternodeDetailScreen,
  },
  {
    tab: 'identities',
    section: 'Masternodes',
    key: 'trackedMasternodes',
    title: 'Tracked Masternodes',
    Component: TrackedMasternodesScreen,
  },
  {
    tab: 'identities',
    key: 'trackedMasternodeDetail',
    title: 'Tracked Masternode',
    Component: TrackedMasternodeDetailScreen,
  },
  {
    tab: 'identities',
    section: 'Masternodes',
    key: 'trackedMasternodeCalls',
    title: 'Tracked masternode calls',
    Component: TrackedMasternodeCallsScreen,
  },
  {
    tab: 'settings',
    section: 'Diagnostics',
    key: 'bannedAddresses',
    title: 'Banned addresses',
    Component: BannedAddressesScreen,
  },
];
