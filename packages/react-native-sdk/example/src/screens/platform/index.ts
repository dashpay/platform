/**
 * Platform queries, blocks, state transitions, diagnostics and options (the
 * package's `platform.ts`), under Settings as in the reference apps.
 *
 * This area's screens, in the order its rows appear. See "Adding a screen"
 * in the README.
 *
 * Settings > Platform queries and Settings > State transitions are category
 * lists (`QueryHomes.tsx`), as in the reference apps. Any area adds a row to
 * them from its own registry: a screen with `tab: 'settings'`, no `section`,
 * and a key starting with `query-` (Platform queries) or `transition-` (State
 * transitions). The lists show those screens in registry order.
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
import { MemoryExplorerScreen } from './MemoryExplorerScreen';
import { ProtocolQueriesScreen } from './ProtocolQueriesScreen';
import { PlatformQueriesHome, StateTransitionsHome } from './QueryHomes';
import {
  AboutScreen,
  LogExportScreen,
  SdkOptionsScreen,
} from './SettingsScreens';
import { SystemQueriesScreen } from './SystemQueriesScreen';
import { TransitionStatusScreen } from './TransitionStatusScreen';

export const screens: readonly ScreenEntry[] = [
  // Settings > Platform
  {
    tab: 'settings',
    section: 'Platform',
    key: 'platformQueries',
    title: 'Platform queries',
    Component: PlatformQueriesHome,
  },
  {
    tab: 'settings',
    section: 'Platform',
    key: 'stateTransitions',
    title: 'State transitions',
    Component: StateTransitionsHome,
  },

  // Rows of Platform queries, in the reference apps' order
  {
    tab: 'settings',
    key: 'query-protocol',
    title: 'Protocol & version',
    Component: ProtocolQueriesScreen,
  },
  {
    tab: 'settings',
    key: 'query-epoch',
    title: 'Epoch & evonodes',
    Component: EpochQueriesScreen,
  },
  {
    tab: 'settings',
    key: 'query-blocks',
    title: 'Block explorer',
    Component: BlocksScreen,
  },
  {
    tab: 'settings',
    key: 'query-system',
    title: 'System & utility',
    Component: SystemQueriesScreen,
  },
  {
    tab: 'settings',
    key: 'query-transitionStatus',
    title: 'Transition status checker',
    Component: TransitionStatusScreen,
  },
  {
    tab: 'settings',
    key: 'query-diagnostics',
    title: 'Diagnostics: run all queries',
    Component: DiagnosticsScreen,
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
