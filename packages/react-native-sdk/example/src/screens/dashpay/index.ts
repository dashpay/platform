/**
 * DashPay: profiles, contacts and payments (the package's `dashpay.ts`, and
 * the profile, sync and contact calls of `core.ts`).
 *
 * This area's screens, in the order its rows appear. The sections follow the
 * reference apps' DashPay tab: the profile, contacts with their requests,
 * and invitations. See "Adding a screen" in the README.
 */
import type { ScreenEntry } from '../../navigation/types';
import { ProfilesScreen } from './ProfilesScreen';
import { ContactsScreen } from './ContactsScreen';
import { YourProfileScreen } from './YourProfileScreen';
import { AddContactScreen } from './AddContactScreen';
import { ContactListScreen } from './ContactListScreen';
import { ContactDetailScreen } from './ContactDetailScreen';
import { ContactRequestScreen } from './ContactRequestScreen';
import { AddFromQrScreen } from './AddFromQrScreen';
import { IgnoredSendersScreen } from './IgnoredSendersScreen';
import {
  ClaimInvitationScreen,
  CreateInvitationScreen,
  InvitationDetailScreen,
  InvitationsScreen,
} from './InvitationScreens';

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
    section: 'Profiles',
    key: 'dashpay-profile',
    title: 'Your profile',
    Component: YourProfileScreen,
  },
  {
    tab: 'dashpay',
    section: 'Contacts',
    key: 'contacts',
    title: 'Contacts',
    Component: ContactsScreen,
  },
  {
    tab: 'dashpay',
    section: 'Contacts',
    key: 'dashpay-contact-list',
    title: 'Contacts and requests',
    Component: ContactListScreen,
  },
  {
    tab: 'dashpay',
    section: 'Contacts',
    key: 'dashpay-add-contact',
    title: 'Add contact',
    Component: AddContactScreen,
  },
  {
    tab: 'dashpay',
    section: 'Contacts',
    key: 'dashpay-add-from-qr',
    title: 'Add contact from a contact code',
    Component: AddFromQrScreen,
  },
  {
    tab: 'dashpay',
    section: 'Contacts',
    key: 'dashpay-ignored',
    title: 'Ignored senders',
    Component: IgnoredSendersScreen,
  },
  {
    tab: 'dashpay',
    section: 'Invitations',
    key: 'dashpay-invitations',
    title: 'Sent invitations',
    Component: InvitationsScreen,
  },
  {
    tab: 'dashpay',
    section: 'Invitations',
    key: 'dashpay-create-invitation',
    title: 'Create invitation',
    Component: CreateInvitationScreen,
  },
  {
    tab: 'dashpay',
    section: 'Invitations',
    key: 'dashpay-claim-invitation',
    title: 'Claim invitation',
    Component: ClaimInvitationScreen,
  },
  // Detail screens, pushed from the lists above.
  {
    tab: 'dashpay',
    key: 'dashpay-contact',
    title: 'Contact',
    Component: ContactDetailScreen,
  },
  {
    tab: 'dashpay',
    key: 'dashpay-request',
    title: 'Contact request',
    Component: ContactRequestScreen,
  },
  {
    tab: 'dashpay',
    key: 'dashpay-invitation',
    title: 'Invitation',
    Component: InvitationDetailScreen,
  },
];
