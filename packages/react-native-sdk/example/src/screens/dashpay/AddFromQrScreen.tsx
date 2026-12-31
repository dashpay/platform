/**
 * DashPay > Add contact from a contact code: a request to the identity that showed
 * the code, the way Rust says it is reached. ← the scan of KotlinExampleApp's
 * `AddContactScreen` and of SwiftExampleApp's `AddContactView`.
 *
 * The code is pasted: this app has no camera dependency. **Read the code** has the
 * wallet read it, looks its username up and checks how its owner is reached
 * (`FirstRequestForm`, with all its guards). A request through a key exchange is then
 * sent from the code on a tap, and the wallet says whether it carries the code's
 * proof. One of the older kinds goes out with `sendContactRequestFromQr`.
 *
 * A code has a key in it, so it is never logged, and kept by this form alone.
 */
import React, { useRef, useState } from 'react';
import {
  contactCodeKind,
  contactCodeUsername,
  resolveName,
  sendContactRequestFromQr,
  sendContactRequestFromQrWithWaitResult,
  sendKeyExchangeContactRequestFromCode,
  sendKeyExchangeContactRequestFromCodeWithWaitResult,
} from '@dashevo/react-native-sdk';
import type {
  ContactRequestIntent,
  ContactRequestResult,
  KeyExchangeRequestFromCode,
  SendKeyExchangeContactRequestFromCodeArgs,
  WalletWriteResult,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import {
  Button,
  ChoiceField,
  Section,
  TextField,
} from '../../components/fields';
import { requiredNumberArg, withoutOmitted } from '../../inputs';
import { useScoped } from '../../scoped';
import { useSession } from '../../session';
import { hexToBase58, idAsHex } from '../contracts/model';
import { FirstRequestForm } from './FirstRequestForm';
import type { ContactCode } from './FirstRequestForm';
import { Buttons, Message, RequestLines } from './ContactRequestParts';
import {
  alreadySentMessage,
  olderSendNote,
  OLDER_REQUEST_INTENT_NOTE,
} from './contactRequestNotices';
import { errorText } from './contactRequestOutcomes';
import {
  contactRequests,
  endOfSendFromCode,
  sentFromCodeMessage,
} from './contactRequests';
import { idInText } from './contactRequestRuns';
import { useShieldedAddressChoice } from './useShieldedAddressChoice';

/** What the older send says where it is not known whose code it is. */
const READ_CODE_FIRST_MESSAGE =
  'Nothing was sent. Press Read the code above first: it finds whose code this is.';

/** What reading a code gave. */
type CodeRead =
  | { kind: 'reading' }
  | { kind: 'refused'; message: string }
  | { kind: 'read'; code: ContactCode; ownerId: string };

export function AddFromQrScreen() {
  const { managerId, walletId, identityId } = useSession();
  const [uri, setUri] = useState('');
  const [recipientId, setRecipientId] = useState('');
  const [account, setAccount] = useState('0');
  const [olderIntent, setOlderIntent] = useState<ContactRequestIntent>('first');
  const address = useShieldedAddressChoice('sendContactRequestFromQr');
  // By number, as a text that was changed and is back is read anew: its username may
  // belong to somebody else by now.
  const scope = [managerId, walletId, identityId, uri].join('\n');
  const visit = useRef({ scope, number: 0 });
  if (visit.current.scope !== scope) {
    visit.current = { scope, number: visit.current.number + 1 };
  }
  const [read, setRead] = useScoped<CodeRead>(String(visit.current.number));

  const pairWith = (ownerId: string) => ({
    managerId,
    walletId,
    identityId,
    contactId: idAsHex(ownerId),
  });

  /** The request from the code to recipientId, as the tracker records it. */
  const fromCodeRequest = () => ({
    pair: {
      managerId,
      walletId,
      identityId,
      contactId: recipientId,
    },
    kind: 'first' as const,
    contactName: idInText(recipientId),
  });
  /** The send from the code's arguments, from the fields below. */
  const fromCodeArgs = () =>
    withoutOmitted<SendKeyExchangeContactRequestFromCodeArgs>({
      account: requiredNumberArg(account),
      senderId: identityId,
      recipientId,
      code: uri,
    });
  /** What the output says of a send from the code. */
  const fromCodeNote = (sent: KeyExchangeRequestFromCode | null | undefined) => {
    const end = endOfSendFromCode(sent);
    return end.kind === 'sent'
      ? sentFromCodeMessage(end)
      : end.kind === 'alreadySent'
      ? alreadySentMessage('first')
      : null;
  };

  const readCode = async () => {
    const text = uri.trim();
    setRead({ kind: 'reading' });
    const refuse = (message: string) => setRead({ kind: 'refused', message });
    let username: string;
    try {
      username = await contactCodeUsername(text);
    } catch (error) {
      refuse(
        `This contact code could not be read, so nothing was sent. ${errorText(
          error,
        )}`,
      );
      return;
    }
    let ownerId: string | null;
    try {
      ownerId = await resolveName(managerId, walletId, username);
    } catch (error) {
      refuse(
        `${username} could not be looked up, so nothing was sent. Try again. ${errorText(
          error,
        )}`,
      );
      return;
    }
    if (ownerId === null) {
      refuse(`${username} couldn't be found. Nothing was sent.`);
      return;
    }
    setRead({ kind: 'read', code: { text, username }, ownerId });
  };

  return (
    <>
      <Section
        title="Add contact from a contact code"
        note="The session's identityId is the sender. Paste the dash:?du=...&dapk=... text of the code the contact shows (Your profile > showContactCode)."
      >
        <TextField
          testID="dashpay.qr.code"
          label="contact code"
          value={uri}
          onChangeText={setUri}
        />
        <Buttons>
          <Button
            testID="dashpay.qr.read"
            title="Read the code"
            disabled={read?.kind === 'reading'}
            onPress={() => {
              readCode();
            }}
          />
        </Buttons>
        {read?.kind === 'reading' ? (
          <Message testID="dashpay.qr.reading" tone="muted">
            Finding whose code this is…
          </Message>
        ) : null}
        {read?.kind === 'refused' ? (
          <Message testID="dashpay.qr.refused" tone="error">
            {read.message}
          </Message>
        ) : null}
      </Section>
      {read?.kind === 'read' ? (
        <FirstRequestForm
          testID="dashpay.qr"
          title={`The code of ${read.code.username}`}
          note={`Identity ${
            hexToBase58(read.ownerId) ?? read.ownerId
          }. A contact code belongs to the identity that showed it.`}
          pair={pairWith(read.ownerId)}
          code={read.code}
        />
      ) : (
        <RequestLines ours={{ walletId, identityId }} />
      )}
      <Action
        call="contactCodeUsername"
        note="The username the code above names, as the wallet reads it. Asks no network."
        run={() => contactCodeUsername(uri)}
      />
      <Action
        call="contactCodeKind"
        note="Which kind of request the code above holds a key for. Where its owner is reached another way, a request carries no proof that it came from the code."
        run={() => contactCodeKind(uri)}
      />
      <Action
        call="sendContactRequestFromQr"
        note={`Uses managerId, walletId and identityId (senderIdentityId). Sends an older request to the owner of the code, once Read the code above found whose it is. This request is public: anybody can see on chain which two identities it connects. ${OLDER_REQUEST_INTENT_NOTE} It is listed under Contacts and requests once the DashPay sync stores it.`}
        noteOf={olderSendNote}
        run={() =>
          read?.kind === 'read'
            ? contactRequests.track(
                { kind: 'older', pair: pairWith(read.ownerId) },
                () =>
                  sendContactRequestFromQr(
                    managerId,
                    walletId,
                    identityId,
                    uri,
                    olderIntent,
                    address.arg,
                  ),
              )
            : // What runs to its owner, or waits, is not known before.
              Promise.reject(new Error(READ_CODE_FIRST_MESSAGE))
        }
      >
        <TextField
          testID="sendContactRequestFromQr-uri-input"
          label="uri"
          value={uri}
          onChangeText={setUri}
        />
        <ChoiceField
          testID="sendContactRequestFromQr-intent"
          label="intent"
          options={['first', 'again'] as const}
          value={olderIntent}
          onChange={setOlderIntent}
        />
        {address.field}
      </Action>
      <Action
        call="sendContactRequestFromQrWithWaitResult"
        note="The same older request to the owner of the code above, once Read the code above found whose it is, returning the result as value beside the evidence of its wait (one step, dashpay_contact_request). A request this call found on Platform has it absent with earlierResultAdopted; one the wallet tracked as sent already has no steps, which never says that nothing was sent. Press one of the two."
        noteOf={(written: WalletWriteResult<ContactRequestResult> | undefined) => olderSendNote(written?.value)}
        run={() =>
          read?.kind === 'read'
            ? contactRequests.track(
                { kind: 'older', pair: pairWith(read.ownerId) },
                () =>
                  sendContactRequestFromQrWithWaitResult(
                    managerId,
                    walletId,
                    identityId,
                    uri,
                    olderIntent,
                    address.arg,
                  ),
              )
            : // What runs to its owner, or waits, is not known before.
              Promise.reject(new Error(READ_CODE_FIRST_MESSAGE))
        }
      />
      <Action
        call="sendKeyExchangeContactRequestFromCode"
        pays
        note="Uses managerId, walletId, identityId (senderId) and the code above. recipientId is the owner of the code that you agreed to. Paid from the shielded account; takes a minute or two and goes on when this screen is left. One already sent through a key exchange is found, and nothing is paid then."
        run={() =>
          contactRequests.track(
            fromCodeRequest(),
            () =>
              sendKeyExchangeContactRequestFromCode(
                managerId,
                walletId,
                fromCodeArgs(),
              ),
            endOfSendFromCode,
          )
        }
        noteOf={fromCodeNote}
      >
        <TextField
          testID="sendKeyExchangeContactRequestFromCode-account-input"
          label="account (shielded; empty: left out)"
          value={account}
          onChangeText={setAccount}
        />
        <TextField
          testID="sendKeyExchangeContactRequestFromCode-recipientId-input"
          label="recipientId"
          value={recipientId}
          onChangeText={setRecipientId}
        />
      </Action>
      <Action
        call="sendKeyExchangeContactRequestFromCodeWithWaitResult"
        pays
        note="The same request from the code above to recipientId, with the fields above, returning what the plain call returns as value beside the evidence of its wait: one step, dashpay_key_exchange_contact_request, holding a wait for sent, which this call paid for; no steps for alreadySent, which never says that nothing was sent. Never earlierResultAdopted. Press one of the two. A maybeSent rejection may be on chain: start no other write for it, as a shielded sync that does not show it proves nothing."
        run={() =>
          contactRequests.track(
            fromCodeRequest(),
            () =>
              sendKeyExchangeContactRequestFromCodeWithWaitResult(
                managerId,
                walletId,
                fromCodeArgs(),
              ),
            written => endOfSendFromCode(written.value),
          )
        }
        noteOf={(written: WalletWriteResult<KeyExchangeRequestFromCode> | undefined) =>
          fromCodeNote(written?.value)
        }
      />
    </>
  );
}
