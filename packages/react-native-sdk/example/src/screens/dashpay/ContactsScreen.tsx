/**
 * DashPay contacts: sending public and private contact requests, syncing
 * them, the contact lists, accepting a request, a private contact's details
 * and reserving a contact's payment address. The session's identityId is
 * our own identity in every call: the sender, the one accepting, the payer.
 */
import React, { useState } from 'react';
import {
  acceptContactRequest,
  contactLists,
  privateContact,
  reserveContactPaymentAddress,
  sendContactRequest,
  sendPrivateContactRequest,
  syncContactRequests,
  syncKeyExchangeContactRequests,
  syncPrivateContactRequests,
} from '@dashevo/react-native-sdk';
import type {
  SendContactRequestArgs,
  SendPrivateContactRequestArgs,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Section, TextField } from '../../components/fields';
import {
  numberArg,
  optionalText,
  requiredNumberArg,
  withoutOmitted,
} from '../../inputs';
import { useSession } from '../../session';

export function ContactsScreen() {
  const { managerId, walletId, identityId } = useSession();

  const [requestRecipientId, setRequestRecipientId] = useState('');
  const [requestAccountLabel, setRequestAccountLabel] = useState('');
  const [requestAutoAcceptProof, setRequestAutoAcceptProof] = useState('');

  const [privateAccount, setPrivateAccount] = useState('');
  const [privateRecipientId, setPrivateRecipientId] = useState('');
  const [privateAccountLabel, setPrivateAccountLabel] = useState('');
  const [privateAutoAcceptProof, setPrivateAutoAcceptProof] = useState('');

  const [maxPages, setMaxPages] = useState('');

  const [acceptSenderIdentityId, setAcceptSenderIdentityId] = useState('');
  const [acceptAccount, setAcceptAccount] = useState('');

  const [privateContactIdentityId, setPrivateContactIdentityId] = useState('');
  const [reserveToContactIdentityId, setReserveToContactIdentityId] =
    useState('');

  return (
    <>
      <Section
        title="Contact requests"
        note="The session's identityId is the sender. Neither SDK announces an incoming request: sync, then read contactLists."
      />

      <Action
        call="sendContactRequest"
        note="Uses managerId, walletId and identityId (senderId). Both identities need the classical DashPay keys. One created at protocol version 16 has none until it adds them: Identities > Identity > Keys > Add or disable keys."
        run={() =>
          sendContactRequest(
            managerId,
            walletId,
            withoutOmitted<SendContactRequestArgs>({
              senderId: identityId,
              recipientId: requestRecipientId,
              accountLabel: optionalText(requestAccountLabel),
              autoAcceptProof: optionalText(requestAutoAcceptProof),
            }),
          )
        }
      >
        <TextField
          testID="sendContactRequest-recipientId-input"
          label="recipientId"
          value={requestRecipientId}
          onChangeText={setRequestRecipientId}
        />
        <TextField
          testID="sendContactRequest-accountLabel-input"
          label="accountLabel (empty: left out)"
          value={requestAccountLabel}
          onChangeText={setRequestAccountLabel}
        />
        <TextField
          testID="sendContactRequest-autoAcceptProof-input"
          label="autoAcceptProof (hex; empty: left out)"
          value={requestAutoAcceptProof}
          onChangeText={setRequestAutoAcceptProof}
        />
      </Action>

      <Action
        call="sendPrivateContactRequest"
        note="Uses managerId, walletId and identityId (senderId). Paid from the shielded account."
        run={() =>
          sendPrivateContactRequest(
            managerId,
            walletId,
            withoutOmitted<SendPrivateContactRequestArgs>({
              account: requiredNumberArg(privateAccount),
              senderId: identityId,
              recipientId: privateRecipientId,
              accountLabel: optionalText(privateAccountLabel),
              autoAcceptProof: optionalText(privateAutoAcceptProof),
            }),
          )
        }
      >
        <TextField
          testID="sendPrivateContactRequest-account-input"
          label="account (shielded; empty: left out)"
          value={privateAccount}
          onChangeText={setPrivateAccount}
        />
        <TextField
          testID="sendPrivateContactRequest-recipientId-input"
          label="recipientId"
          value={privateRecipientId}
          onChangeText={setPrivateRecipientId}
        />
        <TextField
          testID="sendPrivateContactRequest-accountLabel-input"
          label="accountLabel (empty: left out)"
          value={privateAccountLabel}
          onChangeText={setPrivateAccountLabel}
        />
        <TextField
          testID="sendPrivateContactRequest-autoAcceptProof-input"
          label="autoAcceptProof (hex; empty: left out)"
          value={privateAutoAcceptProof}
          onChangeText={setPrivateAutoAcceptProof}
        />
      </Action>

      <Action
        call="syncContactRequests"
        note="Uses managerId and walletId. Public requests of every identity of the wallet."
        run={() => syncContactRequests(managerId, walletId)}
      />

      <Action
        call="syncPrivateContactRequests"
        note="Uses managerId and walletId. Private requests of every identity of the wallet."
        run={() =>
          syncPrivateContactRequests(managerId, walletId, numberArg(maxPages))
        }
      >
        <TextField
          testID="syncPrivateContactRequests-maxPages-input"
          label="maxPages (empty: left out, read to the end)"
          value={maxPages}
          onChangeText={setMaxPages}
        />
      </Action>

      <Action
        call="syncKeyExchangeContactRequests"
        note="Uses managerId and walletId. Requests that came through a key exchange (protocol version 16), of every identity of the wallet; reads the key exchanges first. An identity created earlier needs the keys for key exchanges: Identities > Identity > Keys > Add or disable keys."
        run={() => syncKeyExchangeContactRequests(managerId, walletId)}
      />

      <Section
        title="Contacts"
        note="The session's identityId is our identity."
      />

      <Action
        call="contactLists"
        note="Uses managerId, walletId and identityId. Local state."
        run={() => contactLists(managerId, walletId, identityId)}
      />

      <Action
        call="acceptContactRequest"
        note="Uses managerId, walletId and identityId (ourIdentityId). Replies the way the request came: privately, paid from the shielded account, to a private one."
        run={() =>
          acceptContactRequest(
            managerId,
            walletId,
            identityId,
            acceptSenderIdentityId,
            requiredNumberArg(acceptAccount),
          )
        }
      >
        <TextField
          testID="acceptContactRequest-senderIdentityId-input"
          label="senderIdentityId"
          value={acceptSenderIdentityId}
          onChangeText={setAcceptSenderIdentityId}
        />
        <TextField
          testID="acceptContactRequest-account-input"
          label="account (shielded; empty: passed as undefined)"
          value={acceptAccount}
          onChangeText={setAcceptAccount}
        />
      </Action>

      <Action
        call="privateContact"
        note="Uses managerId, walletId and identityId (ourIdentityId). Local state."
        run={() =>
          privateContact(
            managerId,
            walletId,
            identityId,
            privateContactIdentityId,
          )
        }
      >
        <TextField
          testID="privateContact-contactIdentityId-input"
          label="contactIdentityId"
          value={privateContactIdentityId}
          onChangeText={setPrivateContactIdentityId}
        />
      </Action>

      <Action
        call="reserveContactPaymentAddress"
        note="Uses managerId, walletId and identityId (fromIdentityId). Each call consumes an address for good."
        run={() =>
          reserveContactPaymentAddress(
            managerId,
            walletId,
            identityId,
            reserveToContactIdentityId,
          )
        }
      >
        <TextField
          testID="reserveContactPaymentAddress-toContactIdentityId-input"
          label="toContactIdentityId"
          value={reserveToContactIdentityId}
          onChangeText={setReserveToContactIdentityId}
        />
      </Action>
    </>
  );
}
