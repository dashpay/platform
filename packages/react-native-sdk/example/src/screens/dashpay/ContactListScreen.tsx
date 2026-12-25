/**
 * DashPay > Contacts and requests: the session identity's stored contact
 * request rows, grouped as the reference apps' Contacts and Requests lists
 * group them (contacts, hidden contacts, incoming and outgoing requests), with
 * a search over aliases and ids, and the identity's private-request
 * readiness. A contact row opens its detail; a request row opens the
 * request.
 *
 * The rows are the SDK's stored rows, which the DashPay sync fills: run
 * `dashPaySyncNow` (DashPay > Profiles and DashPay sync) or
 * `syncPrivateContactRequests` (DashPay > Contacts) first, then load them.
 */
import React, { useMemo, useState } from 'react';
import {
  dashPayContactRequests,
  privateContactReadiness,
  privatePaymentsRestoreFailure,
} from '@dashevo/react-native-sdk';
import type { StoredContactRequest } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Section, TextField } from '../../components/fields';
import { useNavigation } from '../../navigation/Navigator';
import { useSession } from '../../session';
import {
  ContactRow,
  groupContactRequests,
  matchesSearch,
  shortId,
} from './dashpayRows';
import { RowItem, Rows } from './Rows';

function contactItem(contact: ContactRow): RowItem {
  const flags = [
    contact.incoming?.paymentChannelBroken ? 'payment channel broken' : null,
    contact.accountLabel === null ? null : `account: ${contact.accountLabel}`,
  ].filter(flag => flag !== null);
  return {
    key: contact.contactIdentityId,
    title: contact.alias ?? shortId(contact.contactIdentityId),
    detail: [contact.contactIdentityId, ...flags].join('\n'),
  };
}

export function ContactListScreen() {
  const { managerId, walletId, identityId } = useSession();
  const navigation = useNavigation();
  const [rows, setRows] = useState<StoredContactRequest[]>([]);
  const [search, setSearch] = useState('');

  const groups = useMemo(() => {
    const all = groupContactRequests(rows);
    const keep = (list: ContactRow[]) =>
      list.filter(contact => matchesSearch(contact, search));
    return {
      contacts: keep(all.contacts),
      hidden: keep(all.hidden),
      incoming: keep(all.incoming),
      outgoing: keep(all.outgoing),
    };
  }, [rows, search]);

  const openContact = (contact: ContactRow) =>
    navigation.push('dashpay-contact', {
      contactId: contact.contactIdentityId,
      alias: contact.alias ?? '',
      note: contact.note ?? '',
      hidden: contact.hidden ? 'true' : 'false',
    });
  const openRequest = (contact: ContactRow, direction: string) =>
    navigation.push('dashpay-request', {
      contactId: contact.contactIdentityId,
      direction,
    });

  return (
    <>
      <Action
        call="dashPayContactRequests"
        note="Uses managerId and identityId (ownerIdentityId). The SDK's stored rows, both directions; a contact with both is established."
        run={() => dashPayContactRequests(managerId, identityId)}
        onSuccess={value => setRows(Array.isArray(value) ? value : [])}
      >
        <TextField
          testID="contacts-search-input"
          label="search (alias or id; filters the rows below)"
          value={search}
          onChangeText={setSearch}
        />
        <Rows
          testID="contacts"
          title="Contacts"
          rows={groups.contacts.map(contactItem)}
          empty="No established contacts."
          onPress={index => openContact(groups.contacts[index])}
        />
        <Rows
          testID="hidden-contacts"
          title="Hidden contacts"
          rows={groups.hidden.map(contactItem)}
          empty="No hidden contacts. Unhide one from its detail."
          onPress={index => openContact(groups.hidden[index])}
        />
        <Rows
          testID="incoming-requests"
          title="Incoming requests"
          rows={groups.incoming.map(contactItem)}
          empty="No incoming requests."
          onPress={index => openRequest(groups.incoming[index], 'incoming')}
        />
        <Rows
          testID="outgoing-requests"
          title="Outgoing requests"
          rows={groups.outgoing.map(contactItem)}
          empty="No outgoing requests."
          onPress={index => openRequest(groups.outgoing[index], 'outgoing')}
        />
      </Action>

      <Section
        title="Private requests"
        note="What a request from the session identity waits for. While private payments are not restored, every request and acceptance is refused (wallet code 72)."
      />

      <Action
        call="privateContactReadiness"
        note="Uses managerId, walletId and identityId."
        run={() => privateContactReadiness(managerId, walletId, identityId)}
      />

      <Action
        call="privatePaymentsRestoreFailure"
        note="Uses managerId, walletId and identityId. null when no restoration failed."
        run={() => privatePaymentsRestoreFailure(managerId, walletId, identityId)}
      />
    </>
  );
}
