/**
 * The app's tabs, in display order. A screen is one entry here: its tab gets
 * the testID `tab-<key>` and its content `screen-<key>`. Screens stay mounted
 * when another tab is shown, so their fields, outputs and event subscriptions
 * survive a tab switch.
 */
import type { ComponentType } from 'react';
import { ContactsScreen } from './ContactsScreen';
import { NamesScreen } from './NamesScreen';
import { ProfilesScreen } from './ProfilesScreen';
import { ShieldedScreen } from './ShieldedScreen';
import { WalletScreen } from './WalletScreen';

export interface ScreenEntry {
  key: string;
  title: string;
  Component: ComponentType;
}

export const SCREENS: readonly ScreenEntry[] = [
  { key: 'wallet', title: 'Wallet', Component: WalletScreen },
  { key: 'names', title: 'Names', Component: NamesScreen },
  { key: 'profiles', title: 'Profiles', Component: ProfilesScreen },
  { key: 'shielded', title: 'Shielded', Component: ShieldedScreen },
  { key: 'contacts', title: 'Contacts', Component: ContactsScreen },
];
