/**
 * DashPay: profiles, contacts and payments (the package's `dashpay.ts`, and
 * the profile, sync and contact calls of `core.ts`).
 *
 * This area's screens, in the order its rows appear. See "Adding a screen"
 * in the README.
 */
import type { ScreenEntry } from '../../navigation/types';
import { ProfilesScreen } from './ProfilesScreen';
import { ContactsScreen } from './ContactsScreen';

export const screens: readonly ScreenEntry[] = [
  {
    tab: 'dashpay',
    section: 'Profiles',
    key: 'profiles',
    title: 'Profiles and DashPay sync',
    Component: ProfilesScreen,
  },
  {
    tab: 'dashpay',
    section: 'Contacts',
    key: 'contacts',
    title: 'Contacts',
    Component: ContactsScreen,
  },
];
