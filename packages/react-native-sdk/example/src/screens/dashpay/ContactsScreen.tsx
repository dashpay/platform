/**
 * DashPay contacts: sending public and private contact requests, syncing
 * them, the contact lists, accepting a request, a private contact's details
 * and reserving a contact's payment address. The session's identityId is
 * our own identity in every call: the sender, the one accepting, the payer.
 *
 * Every call that sends to a contact, or answers one, is recorded in `contactRequests`, as
 * those of the other screens are: while one runs for a contact no other is made, and the
 * output says so. Else the wallet decides again on each, and only its answer that an earlier
 * request is not settled is said here in its place.
 *
 * An accept that is paid from the shielded balance asks first
 * (`useAcceptQuestion`): one through a key exchange always, and
 * `acceptContactRequest` where the wallet answers the request privately. Where it
 * asks nothing it makes `acceptPublicContactRequest`, which cannot pay from there:
 * `acceptContactRequest` would, for a private request that the wallet finds only then.
 */
import React, { useState } from 'react';
import {
  acceptContactRequest,
  acceptContactRequestThroughKeyExchange,
  acceptContactRequestThroughKeyExchangeWithWaitResult,
  acceptPublicContactRequest,
  acceptPublicContactRequestWithWaitResult,
  contactLists,
  contactRequestRoute,
  privateContact,
  latestContactRequests,
  reserveContactPaymentAddress,
  sendContactRequest,
  sendContactRequestWithWaitResult,
  sendKeyExchangeContactRequest,
  sendKeyExchangeContactRequestWithWaitResult,
  sendPrivateContactRequest,
  sendPrivateContactRequestWithWaitResult,
  syncContactRequests,
  syncContactRequestsReporting,
  syncKeyExchangeContactRequests,
  syncPrivateContactRequests,
} from '@dashevo/react-native-sdk';
import type {
  AcceptedContactRequest,
  ContactRequestIntent,
  ContactRequestResult,
  KeyExchangeRequestIntent,
  KeyExchangeRequestOutcome,
  SendContactRequestArgs,
  SendKeyExchangeContactRequestArgs,
  SendPrivateContactRequestArgs,
  WalletWriteResult,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { ChoiceField, Section, TextField } from '../../components/fields';
import {
  numberArg,
  optionalText,
  requiredNumberArg,
  withoutOmitted,
} from '../../inputs';
import { useSession } from '../../session';
import { useAcceptQuestion } from './AcceptQuestion';
import {
  alreadySentMessage,
  olderAcceptNote,
  olderSendNote,
  OLDER_REQUEST_INTENT_NOTE,
} from './contactRequestNotices';
import { useContactRequestReads } from './contactRequestReads';
import { contactRequests, endOfSend, untilDeleted } from './contactRequests';
import type { RequestKind } from './contactRequests';
import { thenAskShown } from './contactRequestWatch';
import { walletRepliesPrivately } from './contactRequestRoutes';
import { contactNameInText } from './contactRequestRuns';
import { useShieldedAddressChoice } from './useShieldedAddressChoice';

export function ContactsScreen() {
  const { managerId, walletId, identityId } = useSession();

  const [requestRecipientId, setRequestRecipientId] = useState('');
  const [requestIntent, setRequestIntent] =
    useState<ContactRequestIntent>('first');
  const [requestAccountLabel, setRequestAccountLabel] = useState('');
  const [requestAutoAcceptProof, setRequestAutoAcceptProof] = useState('');

  const [privateAccount, setPrivateAccount] = useState('');
  const [privateRecipientId, setPrivateRecipientId] = useState('');
  const [privateIntent, setPrivateIntent] =
    useState<ContactRequestIntent>('first');
  const [privateAccountLabel, setPrivateAccountLabel] = useState('');
  const [privateAutoAcceptProof, setPrivateAutoAcceptProof] = useState('');

  const requestAddress = useShieldedAddressChoice('sendContactRequest');
  const privateAddress = useShieldedAddressChoice('sendPrivateContactRequest');
  const acceptAddress = useShieldedAddressChoice('acceptContactRequest');
  const publicAddress = useShieldedAddressChoice('acceptPublicContactRequest');

  const [maxPages, setMaxPages] = useState('');

  const [acceptSenderIdentityId, setAcceptSenderIdentityId] = useState('');
  const [acceptAccount, setAcceptAccount] = useState('');
  const [publicSenderId, setPublicSenderId] = useState('');

  const [routeContactId, setRouteContactId] = useState('');
  const [exchangeAccount, setExchangeAccount] = useState('0');
  const [exchangeRecipientId, setExchangeRecipientId] = useState('');
  const [exchangeIntent, setExchangeIntent] =
    useState<KeyExchangeRequestIntent>('first');
  const [exchangeAccountLabel, setExchangeAccountLabel] = useState('');
  const [exchangeSenderId, setExchangeSenderId] = useState('');
  const [exchangeAcceptAccount, setExchangeAcceptAccount] = useState('0');
  const [latestContactId, setLatestContactId] = useState('');

  const reads = useContactRequestReads();
  const accept = useAcceptQuestion('acceptContactRequest-question');
  const exchangeAccept = useAcceptQuestion(
    'acceptContactRequestThroughKeyExchange-question',
  );
  const exchangeAcceptWritten = useAcceptQuestion(
    'acceptContactRequestThroughKeyExchangeWithWaitResult-question',
  );
  /** The public send's arguments, from the fields below. */
  const publicRequestArgs = () =>
    withoutOmitted<SendContactRequestArgs>({
      senderId: identityId,
      recipientId: requestRecipientId,
      intent: requestIntent,
      accountLabel: optionalText(requestAccountLabel),
      autoAcceptProof: optionalText(requestAutoAcceptProof),
      shieldedAddress: requestAddress.arg,
    });
  /** The private send's arguments, from the fields below. */
  const privateRequestArgs = () =>
    withoutOmitted<SendPrivateContactRequestArgs>({
      account: requiredNumberArg(privateAccount),
      senderId: identityId,
      recipientId: privateRecipientId,
      intent: privateIntent,
      accountLabel: optionalText(privateAccountLabel),
      autoAcceptProof: optionalText(privateAutoAcceptProof),
      shieldedAddress: privateAddress.arg,
    });
  /** The send through a key exchange's arguments, from the fields below. */
  const exchangeRequestArgs = () =>
    withoutOmitted<SendKeyExchangeContactRequestArgs>({
      account: requiredNumberArg(exchangeAccount),
      senderId: identityId,
      recipientId: exchangeRecipientId,
      intent: exchangeIntent,
      accountLabel: optionalText(exchangeAccountLabel),
    });
  const pairWith = (contactId: string) => ({
    managerId,
    walletId,
    identityId,
    contactId,
  });
  const paidRequest = (
    contactId: string,
    kind: RequestKind,
  ) => ({
    pair: pairWith(contactId),
    kind,
    contactName: contactNameInText(reads, pairWith(contactId)),
  });

  const olderCall = (contactId: string) => ({
    kind: 'older' as const,
    pair: pairWith(contactId),
  });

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
        pays
        note={`Uses managerId, walletId and identityId (senderId). This request is public: anybody can see on chain which two identities it connects. ${OLDER_REQUEST_INTENT_NOTE} Both identities need the classical DashPay keys. One created at protocol version 16 has none until it adds them: Identities > Identity > Keys > Add or disable keys.`}
        noteOf={olderSendNote}
        run={() =>
          contactRequests.track(olderCall(requestRecipientId), () =>
            sendContactRequest(managerId, walletId, publicRequestArgs()),
          )
        }
      >
        <TextField
          testID="sendContactRequest-recipientId-input"
          label="recipientId"
          value={requestRecipientId}
          onChangeText={setRequestRecipientId}
        />
        <ChoiceField
          testID="sendContactRequest-intent"
          label="intent"
          options={['first', 'again'] as const}
          value={requestIntent}
          onChange={setRequestIntent}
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
        {requestAddress.field}
      </Action>

      <Action
        call="sendContactRequestWithWaitResult"
        pays
        note="The same public request with the fields above, returning the result as value beside the evidence of its wait (one step, dashpay_contact_request). A request this call found on Platform has it absent with earlierResultAdopted; one the wallet tracked as sent already has no steps, which never says that nothing was sent. Press one of the two. A maybeSent rejection may have published it: sync contact requests before sending again."
        noteOf={(written: WalletWriteResult<ContactRequestResult> | undefined) => olderSendNote(written?.value)}
        run={() =>
          contactRequests.track(olderCall(requestRecipientId), () =>
            sendContactRequestWithWaitResult(managerId, walletId, publicRequestArgs()),
          )
        }
      />

      <Action
        call="sendPrivateContactRequest"
        pays
        note={`Uses managerId, walletId and identityId (senderId). Paid from the shielded account. ${OLDER_REQUEST_INTENT_NOTE}`}
        noteOf={olderSendNote}
        run={() =>
          contactRequests.track(olderCall(privateRecipientId), () =>
            sendPrivateContactRequest(managerId, walletId, privateRequestArgs()),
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
        <ChoiceField
          testID="sendPrivateContactRequest-intent"
          label="intent"
          options={['first', 'again'] as const}
          value={privateIntent}
          onChange={setPrivateIntent}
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
        {privateAddress.field}
      </Action>

      <Action
        call="sendPrivateContactRequestWithWaitResult"
        pays
        note="The same private request with the fields above, returning the result as value beside the evidence of its wait: one step, dashpay_private_contact_request, holding a wait for a request this call paid for. A public request a proved read of this call found on Platform has dashpay_contact_request absent with earlierResultAdopted, and one the wallet tracked as sent already has no steps: nothing paid, which never says that nothing was sent. Press one of the two. A maybeSent rejection may be on chain: start no other write for it, as a shielded sync that does not show it proves nothing."
        noteOf={(written: WalletWriteResult<ContactRequestResult> | undefined) => olderSendNote(written?.value)}
        run={() =>
          contactRequests.track(olderCall(privateRecipientId), () =>
            sendPrivateContactRequestWithWaitResult(managerId, walletId, privateRequestArgs()),
          )
        }
      />

      <Action
        call="syncContactRequests"
        note="Uses managerId and walletId. Public requests of every identity of the wallet."
        run={() => thenAskShown(() => syncContactRequests(managerId, walletId))}
      />

      <Action
        call="syncContactRequestsReporting"
        note="Uses managerId and walletId. The same read, which says which identities it did not cover. It resolves also when Platform answered for none (reachedNone)."
        run={() => thenAskShown(() => syncContactRequestsReporting(managerId, walletId))}
      />

      <Action
        call="syncPrivateContactRequests"
        note="Uses managerId and walletId. Private requests of every identity of the wallet."
        run={() =>
          thenAskShown(() =>
            syncPrivateContactRequests(managerId, walletId, numberArg(maxPages)),
          )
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
        run={async () => {
          const isSameWallet = untilDeleted(walletId);
          const report = await thenAskShown(() =>
            syncKeyExchangeContactRequests(managerId, walletId),
          );
          if (report?.disposition === 'complete' && isSameWallet()) {
            contactRequests.wereRead(managerId, walletId);
          }
          return report;
        }}
      />

      <Section
        title="Through a key exchange (protocol version 16)"
        note="The single calls. DashPay > Add contact, a request's page and a contact's page run them in order: syncKeyExchangeContactRequests, contactRequestRoute, then the call that pays."
      />

      <Action
        call="contactRequestRoute"
        note="Uses managerId, walletId and identityId. How a request to the contact goes out now, as Rust decides it. Sends nothing."
        run={() =>
          contactRequestRoute(
            managerId,
            walletId,
            identityId,
            optionalText(routeContactId),
          )
        }
      >
        <TextField
          testID="contactRequestRoute-contactId-input"
          label="contactId (empty: left out, the identity's own side)"
          value={routeContactId}
          onChangeText={setRouteContactId}
        />
      </Action>

      <Action
        call="sendKeyExchangeContactRequest"
        pays
        note="Uses managerId, walletId and identityId (senderId). Paid from the shielded account; takes a minute or two and goes on when this screen is left. first finds a request already sent through a key exchange and pays nothing then; every rotation can pay, a repeated one included."
        run={() =>
          contactRequests.track(
            paidRequest(exchangeRecipientId, exchangeIntent),
            () =>
              sendKeyExchangeContactRequest(
                managerId,
                walletId,
                exchangeRequestArgs(),
              ),
            endOfSend,
          )
        }
        noteOf={outcome =>
          outcome === 'alreadySent' ? alreadySentMessage(exchangeIntent) : null
        }
      >
        <TextField
          testID="sendKeyExchangeContactRequest-account-input"
          label="account (shielded; empty: left out)"
          value={exchangeAccount}
          onChangeText={setExchangeAccount}
        />
        <TextField
          testID="sendKeyExchangeContactRequest-recipientId-input"
          label="recipientId"
          value={exchangeRecipientId}
          onChangeText={setExchangeRecipientId}
        />
        <ChoiceField
          testID="sendKeyExchangeContactRequest-intent"
          label="intent"
          options={['first', 'rotation'] as const}
          value={exchangeIntent}
          onChange={setExchangeIntent}
        />
        <TextField
          testID="sendKeyExchangeContactRequest-accountLabel-input"
          label="accountLabel (empty: left out)"
          value={exchangeAccountLabel}
          onChangeText={setExchangeAccountLabel}
        />
      </Action>

      <Action
        call="sendKeyExchangeContactRequestWithWaitResult"
        pays
        note="The same request through a key exchange with the fields above, returning the outcome as value beside the evidence of its wait: one step, dashpay_key_exchange_contact_request, holding a wait for sent, which this call paid for; no steps for alreadySent (the wallet had sent it), which never says that nothing was sent. Never earlierResultAdopted. Press one of the two. A maybeSent rejection may be on chain: start no other write for it, as a shielded sync that does not show it proves nothing."
        run={() =>
          contactRequests.track(
            paidRequest(exchangeRecipientId, exchangeIntent),
            () =>
              sendKeyExchangeContactRequestWithWaitResult(
                managerId,
                walletId,
                exchangeRequestArgs(),
              ),
            written => endOfSend(written.value),
          )
        }
        noteOf={(written: WalletWriteResult<KeyExchangeRequestOutcome> | undefined) =>
          written?.value === 'alreadySent' ? alreadySentMessage(exchangeIntent) : null
        }
      />

      <Action
        call="acceptContactRequestThroughKeyExchange"
        pays
        note="Uses managerId, walletId and identityId (ourIdentityId). Replies through a key exchange, paid from the shielded account. A request sent to them before is taken as the reply, and nothing is paid then: the call does not say which. Asks first."
        run={async () => {
          await exchangeAccept.ask(
            pairWith(exchangeSenderId),
            async () => true,
          );
          return contactRequests.track(
            paidRequest(exchangeSenderId, 'reply'),
            () =>
              acceptContactRequestThroughKeyExchange(
                managerId,
                walletId,
                identityId,
                exchangeSenderId,
                requiredNumberArg(exchangeAcceptAccount),
              ),
            () => ({ kind: 'sent' }),
          );
        }}
      >
        <TextField
          testID="acceptContactRequestThroughKeyExchange-senderIdentityId-input"
          label="senderIdentityId"
          value={exchangeSenderId}
          onChangeText={setExchangeSenderId}
        />
        <TextField
          testID="acceptContactRequestThroughKeyExchange-account-input"
          label="account (shielded; empty: passed as undefined)"
          value={exchangeAcceptAccount}
          onChangeText={setExchangeAcceptAccount}
        />
      </Action>
      {exchangeAccept.question}

      <Action
        call="acceptContactRequestThroughKeyExchangeWithWaitResult"
        pays
        note="The same accept with the fields above, resolving with the evidence of its wait, which says what the plain call does not: one step, dashpay_key_exchange_contact_request, holding a wait is a reply this call paid for. A request sent to them before, taken as the reply with nothing paid, has dashpay_contact_request absent with earlierResultAdopted (a public one a proved read of this call found) or no steps. Asks first. Press one of the two. A maybeSent rejection may be on chain: start no other write for it, as a shielded sync that does not show it proves nothing."
        run={async () => {
          await exchangeAcceptWritten.ask(
            pairWith(exchangeSenderId),
            async () => true,
          );
          return contactRequests.track(
            paidRequest(exchangeSenderId, 'reply'),
            () =>
              acceptContactRequestThroughKeyExchangeWithWaitResult(
                managerId,
                walletId,
                identityId,
                exchangeSenderId,
                requiredNumberArg(exchangeAcceptAccount),
              ),
            () => ({ kind: 'sent' }),
          );
        }}
      />
      {exchangeAcceptWritten.question}

      <Action
        call="latestContactRequests"
        note="Uses managerId, walletId and identityId. Local state: how the latest request in each direction went, and whether another one through a key exchange can follow ours (rotation). Only possible says that it can."
        run={() =>
          latestContactRequests(
            managerId,
            walletId,
            identityId,
            latestContactId,
          )
        }
      >
        <TextField
          testID="latestContactRequests-contactId-input"
          label="contactId"
          value={latestContactId}
          onChangeText={setLatestContactId}
        />
      </Action>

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
        pays
        note="Uses managerId, walletId and identityId (ourIdentityId). Replies the way the request came: privately, paid from the shielded account, to a private one. Asks the wallet which it is (privateContact), and asks you before it pays. For a public one it calls acceptPublicContactRequest, which sends nothing where the wallet finds a private request after all: press again then."
        noteOf={olderAcceptNote}
        run={async () => {
          const pair = pairWith(acceptSenderIdentityId);
          const hasAgreed = await accept.ask(pair, () =>
            walletRepliesPrivately(pair),
          );
          return contactRequests.track(olderCall(acceptSenderIdentityId), () =>
            hasAgreed
              ? acceptContactRequest(
                  managerId,
                  walletId,
                  identityId,
                  acceptSenderIdentityId,
                  requiredNumberArg(acceptAccount),
                  acceptAddress.arg,
                )
              : acceptPublicContactRequest(
                  managerId,
                  walletId,
                  identityId,
                  acceptSenderIdentityId,
                  acceptAddress.arg,
                ),
          );
        }}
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
        {acceptAddress.field}
      </Action>
      {accept.question}

      <Action
        call="acceptPublicContactRequest"
        pays
        note="Uses managerId, walletId and identityId (ourIdentityId). Replies with a public contactRequest document, for a document fee, and never pays from the shielded balance: code 68, with nothing sent, for a request that came privately."
        noteOf={olderAcceptNote}
        run={() =>
          contactRequests.track(olderCall(publicSenderId), () =>
            acceptPublicContactRequest(
              managerId,
              walletId,
              identityId,
              publicSenderId,
              publicAddress.arg,
            ),
          )
        }
      >
        <TextField
          testID="acceptPublicContactRequest-senderIdentityId-input"
          label="senderIdentityId"
          value={publicSenderId}
          onChangeText={setPublicSenderId}
        />
        {publicAddress.field}
      </Action>

      <Action
        call="acceptPublicContactRequestWithWaitResult"
        pays
        note="The same public accept with the fields above, returning the result as value beside the evidence of its reply's wait (one step, dashpay_contact_request). A reply this call found on Platform has it absent with earlierResultAdopted; one the wallet tracked already has no steps, which never says that no reply was sent. Press one of the two. A maybeSent rejection may have published the reply: sync contact requests before accepting again."
        noteOf={(written: WalletWriteResult<AcceptedContactRequest> | undefined) => olderAcceptNote(written?.value)}
        run={() =>
          contactRequests.track(olderCall(publicSenderId), () =>
            acceptPublicContactRequestWithWaitResult(
              managerId,
              walletId,
              identityId,
              publicSenderId,
              publicAddress.arg,
            ),
          )
        }
      />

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
