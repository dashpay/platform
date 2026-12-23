/**
 * Names: DPNS names only (the package's `names.ts`, and `resolveName` and
 * `searchNames` of `core.ts`). Contest detail and masternode voting are the
 * voting area's screens.
 *
 * This area's screens, in the order its rows appear. See "Adding a screen"
 * in the README.
 */
import type { ScreenEntry } from '../../navigation/types';
import { DpnsQueriesScreen } from './DpnsQueriesScreen';
import { DpnsSyncScreen } from './DpnsSyncScreen';
import { DpnsTransitionsScreen } from './DpnsTransitionsScreen';
import { GiveUpNameScreen } from './GiveUpNameScreen';
import { IdentityNamesScreen } from './IdentityNamesScreen';
import { MarketplaceNameScreen } from './MarketplaceNameScreen';
import { MarketplaceScreen } from './MarketplaceScreen';
import { NamesScreen } from './NamesScreen';
import { RegisterNameScreen } from './RegisterNameScreen';
import { SelectMainNameScreen } from './SelectMainNameScreen';

export const screens: readonly ScreenEntry[] = [
  {
    tab: 'identities',
    section: 'Names',
    key: 'names',
    title: 'DPNS names',
    Component: NamesScreen,
  },
  {
    tab: 'identities',
    section: 'Names',
    key: 'dpns-identity-names',
    title: 'Identity names',
    Component: IdentityNamesScreen,
  },
  {
    tab: 'identities',
    section: 'Names',
    key: 'dpns-register',
    title: 'Register name',
    Component: RegisterNameScreen,
  },
  {
    tab: 'identities',
    section: 'Names',
    key: 'dpns-marketplace',
    title: 'Username marketplace',
    Component: MarketplaceScreen,
  },
  // The manager-wide sync that keeps the marketplace state fresh; the iOS
  // marketplace screen shows its state too.
  {
    tab: 'identities',
    section: 'Names',
    key: 'dpns-sync',
    title: 'DPNS sync',
    Component: DpnsSyncScreen,
  },
  // Detail screens, pushed from the ones above.
  {
    tab: 'identities',
    key: 'dpns-select-main-name',
    title: 'Main name',
    Component: SelectMainNameScreen,
  },
  {
    tab: 'identities',
    key: 'dpns-name',
    title: 'Give up name',
    Component: GiveUpNameScreen,
  },
  {
    tab: 'identities',
    key: 'dpns-marketplace-name',
    title: 'Marketplace name',
    Component: MarketplaceNameScreen,
  },
  {
    tab: 'settings',
    section: 'Platform queries',
    key: 'dpns-queries',
    title: 'DPNS queries',
    Component: DpnsQueriesScreen,
  },
  // The raw registration call; Register name above is the guarded flow.
  {
    tab: 'settings',
    section: 'State transitions',
    key: 'dpns-transitions',
    title: 'DPNS transitions',
    Component: DpnsTransitionsScreen,
  },
];
