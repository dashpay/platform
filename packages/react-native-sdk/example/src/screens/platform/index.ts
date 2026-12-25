/**
 * Platform queries, blocks, state transitions, diagnostics and options (the
 * package's `platform.ts`), under Settings as in the reference apps.
 *
 * This area's screens, in the order its rows appear. See "Adding a screen"
 * in the README: this area's query screens are rows of the Settings section
 * `Platform queries`, which every area's query screens share, as the
 * reference apps' Platform Queries list holds them all. This area makes no
 * state transition, so it adds nothing to `State transitions`.
 */
import type { ScreenEntry } from '../../navigation/types';
import { BlockDetailScreen, BlocksScreen } from './BlocksScreens';
import {
  DataManagementScreen,
  KeychainExplorerScreen,
  KeychainItemScreen,
  StorageExplorerScreen,
} from './DataScreens';
import { DiagnosticsScreen } from './DiagnosticsScreen';
import { EpochQueriesScreen } from './EpochQueriesScreen';
import { LiveEventsScreen } from './LiveEventsScreen';
import { MemoryExplorerScreen } from './MemoryExplorerScreen';
import { ProtocolQueriesScreen } from './ProtocolQueriesScreen';
import {
  AboutScreen,
  LogExportScreen,
  SdkOptionsScreen,
} from './SettingsScreens';
import { SystemQueriesScreen } from './SystemQueriesScreen';
import { TransitionStatusScreen } from './TransitionStatusScreen';

export const screens: readonly ScreenEntry[] = [
  // Settings > Platform queries, in the reference apps' order
  {
    tab: 'settings',
    section: 'Platform queries',
    key: 'platformProtocolQueries',
    title: 'Protocol & version',
    Component: ProtocolQueriesScreen,
  },
  {
    tab: 'settings',
    section: 'Platform queries',
    key: 'platformEpochQueries',
    title: 'Epoch & evonodes',
    Component: EpochQueriesScreen,
  },
  {
    tab: 'settings',
    section: 'Platform queries',
    key: 'platformBlocks',
    title: 'Block explorer',
    Component: BlocksScreen,
  },
  {
    tab: 'settings',
    section: 'Platform queries',
    key: 'platformSystemQueries',
    title: 'System & utility',
    Component: SystemQueriesScreen,
  },
  {
    tab: 'settings',
    section: 'Platform queries',
    key: 'platformTransitionStatus',
    title: 'Transition status checker',
    Component: TransitionStatusScreen,
  },
  {
    tab: 'settings',
    section: 'Platform queries',
    key: 'platformLiveEvents',
    title: 'Live events',
    Component: LiveEventsScreen,
  },

  // Settings > Data
  {
    tab: 'settings',
    section: 'Data',
    key: 'platformStorageExplorer',
    title: 'Storage explorer',
    Component: StorageExplorerScreen,
  },
  {
    tab: 'settings',
    section: 'Data',
    key: 'platformKeychainExplorer',
    title: 'Keychain explorer',
    Component: KeychainExplorerScreen,
  },
  {
    tab: 'settings',
    section: 'Data',
    key: 'platformMemoryExplorer',
    title: 'Wallet memory explorer',
    Component: MemoryExplorerScreen,
  },
  {
    tab: 'settings',
    section: 'Data',
    key: 'platformDataManagement',
    title: 'Data management',
    Component: DataManagementScreen,
  },

  // Settings > Diagnostics, Options and About
  {
    tab: 'settings',
    section: 'Diagnostics',
    key: 'platformDiagnostics',
    title: 'Run all platform queries',
    Component: DiagnosticsScreen,
  },
  {
    tab: 'settings',
    section: 'Diagnostics',
    key: 'platformLogExport',
    title: 'Export event log',
    Component: LogExportScreen,
  },
  {
    tab: 'settings',
    section: 'Options',
    key: 'platformSdkOptions',
    title: 'SDK and quorums',
    Component: SdkOptionsScreen,
  },
  {
    tab: 'settings',
    section: 'About',
    key: 'platformAbout',
    title: 'About',
    Component: AboutScreen,
  },

  // Detail screens other screens push
  {
    tab: 'settings',
    key: 'platformBlockDetail',
    title: 'Block',
    Component: BlockDetailScreen,
  },
  {
    tab: 'settings',
    key: 'platformKeychainItem',
    title: 'Keychain item',
    Component: KeychainItemScreen,
  },
];
