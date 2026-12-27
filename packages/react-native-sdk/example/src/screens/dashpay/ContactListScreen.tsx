/**
 * DashPay > Contacts and requests: the session identity's stored contact
 * request rows, grouped as the reference apps' Contacts and Requests lists
 * group them (contacts, hidden contacts, incoming and outgoing requests), with
 * a search over aliases and ids, and the identity's private-request
 * readiness. A contact row opens its detail; a request row opens the
 * request.
 *
 * The rows are the SDK's stored rows. Refresh reads the network first, as the
 * reference apps' pull to refresh does (`contactRequestReads.ts`, which goes on
 * when this screen is left); `dashPayContactRequests` only loads what earlier
 * syncs stored. A list is called empty only once a read went to the end: until
 * then its top says how far the requests were read.
 */
import React, { useMemo, useState } from 'react';
import {
  dashPayContactRequests,
  privateContactReadiness,
  privatePaymentsRestoreFailure,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Button, Section, TextField } from '../../components/fields';
import { useNavigation } from '../../navigation/Navigator';
import { useSession } from '../../session';
import { Flow } from '../wallet/parts';
import { Message, RequestLines } from './ContactRequestParts';
import {
  contactRequestReads,
  readStateControl,
  readStateOf,
  readStateTestId,
  readStateText,
  rowsOfIdentity,
  useContactRequestReads,
} from './contactRequestReads';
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
  const reads = useContactRequestReads();
  const rows = rowsOfIdentity(reads, managerId, walletId, identityId);
  const read = readStateOf(reads, managerId, walletId, identityId);
  const [search, setSearch] = useState('');

  const all = useMemo(() => groupContactRequests(rows ?? []), [rows]);
  const groups = useMemo(() => {
    const keep = (list: ContactRow[]) =>
      list.filter(contact => matchesSearch(contact, search));
    return {
      contacts: keep(all.contacts),
      hidden: keep(all.hidden),
      incoming: keep(all.incoming),
      outgoing: keep(all.outgoing),
    };
  }, [all, search]);

  const isListEmpty = (rows ?? []).length === 0;
  const readText = readStateText(read, isListEmpty);
  const readControl = readStateControl(read, isListEmpty);
  const refresh = () =>
    contactRequestReads.refresh(managerId, walletId, identityId);
  // Only a read that went to the end says that there is nothing.
  const emptyText = (group: readonly ContactRow[], text: string) => {
    if (group.length > 0) {
      return 'None matches the search.';
    }
    return read.kind === 'complete' ? text : null;
  };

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
      <RequestLines ours={{ walletId, identityId }} />
      <Section
        title="Refresh"
        note="Uses managerId, walletId and identityId. Runs dashPaySyncNow, syncPrivateContactRequests and syncKeyExchangeContactRequests one after the other, for every identity of the wallet, then loads the rows below."
        testID="contactRequests"
      >
        <Flow name="contactRequests-refresh" title="Refresh" run={refresh} />
        {readText === null ? null : (
          <Message
            testID={readStateTestId(read)}
            tone={read.kind === 'reading' ? 'muted' : 'waiting'}
          >
            {readText}
          </Message>
        )}
        {readControl === null ? null : (
          <Button
            testID="dashpay.requests.read"
            title={readControl}
            onPress={refresh}
          />
        )}
      </Section>

      <Action
        call="dashPayContactRequests"
        note="Uses managerId and identityId (ownerIdentityId). The SDK's stored rows, both directions; a contact with both is established."
        run={() => dashPayContactRequests(managerId, identityId)}
        onSuccess={value =>
          contactRequestReads.setRows(
            managerId,
            walletId,
            identityId,
            Array.isArray(value) ? value : [],
          )
        }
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
          empty={emptyText(all.contacts, 'No contacts yet.')}
          onPress={index => openContact(groups.contacts[index])}
        />
        <Rows
          testID="hidden-contacts"
          title="Hidden contacts"
          rows={groups.hidden.map(contactItem)}
          empty={emptyText(
            all.hidden,
            'No hidden contacts. Unhide one from its detail.',
          )}
          onPress={index => openContact(groups.hidden[index])}
        />
        <Rows
          testID="incoming-requests"
          title="Incoming requests"
          rows={groups.incoming.map(contactItem)}
          empty={emptyText(all.incoming, 'No pending requests from others.')}
          onPress={index => openRequest(groups.incoming[index], 'incoming')}
        />
        <Rows
          testID="outgoing-requests"
          title="Outgoing requests"
          rows={groups.outgoing.map(contactItem)}
          empty={emptyText(all.outgoing, 'No pending requests of yours.')}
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
        run={() =>
          privatePaymentsRestoreFailure(managerId, walletId, identityId)
        }
      />
    </>
  );
}
