/**
 * DashPay > Contact request (pushed from Contacts and requests): accept an
 * incoming request privately, ignore its sender, and the guards the
 * reference apps read before offering a send or an accept to the pair (held
 * for a private request, or a public one awaiting its outcome). Accept and
 * ignore are not offered for an outgoing request, as in the reference apps:
 * it waits for the contact, and there is no incoming request to accept.
 *
 * `AcceptRequest` accepts the way Rust says the sender is reached, as the
 * reference apps do. The older accept that replies the way the request came is
 * `acceptContactRequest` on DashPay > Contacts. While a call for the pair runs, or
 * the wallet says that a request is not settled, the other buttons here make no
 * call, and their output says so. Both accepts are paid from the shielded balance
 * and ask first.
 */
import React, { useState } from 'react';
import {
  acceptPrivateContactRequest,
  acceptPrivateContactRequestWithWaitResult,
  ignoreContactSender,
  keyExchangeRequestPending,
  privatePairHeld,
  publicContactRequestUnconfirmed,
} from '@dashevo/react-native-sdk';
import type { AcceptedContactRequest, WalletWriteResult } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Section, TextField } from '../../components/fields';
import { requiredNumberArg } from '../../inputs';
import type { ScreenProps } from '../../navigation/types';
import { useSession } from '../../session';
import { useAcceptQuestion } from './AcceptQuestion';
import { AcceptRequest } from './AcceptRequest';
import { olderAcceptNote } from './contactRequestNotices';
import { contactRequests } from './contactRequests';
import { useShieldedAddressChoice } from './useShieldedAddressChoice';

export function ContactRequestScreen({ params }: ScreenProps) {
  const { managerId, walletId, identityId } = useSession();
  const [contactId, setContactId] = useState(params.contactId ?? '');
  const [account, setAccount] = useState('0');
  const outgoing = params.direction === 'outgoing';

  return (
    <>
      <Section
        title={`Request (${params.direction ?? 'direction unknown'})`}
        note={
          outgoing
            ? "The other identity of the request. The session's identityId is ours. An outgoing request waits for the contact: there is nothing to accept or ignore."
            : "The other identity of the request. The session's identityId is ours."
        }
      >
        <TextField
          testID="request-contactId-input"
          label="contactId"
          value={contactId}
          onChangeText={setContactId}
        />
      </Section>

      {outgoing ? null : (
        <IncomingRequestActions
          managerId={managerId}
          walletId={walletId}
          identityId={identityId}
          contactId={contactId}
          account={account}
          setAccount={setAccount}
        />
      )}

      <Section
        title="Guards"
        note="They name the request that a pair waits for. Whether one can be sent is the answer of latestContactRequests (DashPay > Contacts), which every control here follows."
      />

      <Action
        call="privatePairHeld"
        note="Uses managerId, walletId and identityId (senderIdentityId); contactId is the recipient."
        run={() => privatePairHeld(managerId, walletId, identityId, contactId)}
      />

      <Action
        call="keyExchangeRequestPending"
        note="Uses managerId, walletId and identityId (senderIdentityId); contactId is the recipient. Tells a hold for a request through a key exchange from one for an older private request."
        run={() =>
          keyExchangeRequestPending(managerId, walletId, identityId, contactId)
        }
      />

      <Action
        call="publicContactRequestUnconfirmed"
        note="Uses managerId, walletId and identityId (senderIdentityId); contactId is the recipient. The DashPay sync settles it."
        run={() =>
          publicContactRequestUnconfirmed(
            managerId,
            walletId,
            identityId,
            contactId,
          )
        }
      />
    </>
  );
}

/** Accept privately and ignore the sender: an incoming request's actions. */
function IncomingRequestActions({
  managerId,
  walletId,
  identityId,
  contactId,
  account,
  setAccount,
}: {
  managerId: string;
  walletId: string;
  identityId: string;
  contactId: string;
  account: string;
  setAccount: (value: string) => void;
}) {
  const pair = { managerId, walletId, identityId, contactId: contactId.trim() };
  const accept = useAcceptQuestion('acceptPrivateContactRequest-question');
  const acceptWritten = useAcceptQuestion(
    'acceptPrivateContactRequestWithWaitResult-question',
  );
  const address = useShieldedAddressChoice('acceptPrivateContactRequest');
  return (
    <>
      <AcceptRequest pair={pair} />
      <Action
        call="acceptPrivateContactRequest"
        pays
        note="Uses managerId, walletId and identityId (ourIdentityId); contactId is the sender. Replies privately, paid from the shielded account. Asks first."
        noteOf={olderAcceptNote}
        run={async () => {
          await accept.ask(pair, async () => true);
          return contactRequests.track({ kind: 'older', pair }, () =>
            acceptPrivateContactRequest(
              managerId,
              walletId,
              identityId,
              contactId,
              requiredNumberArg(account),
              address.arg,
            ),
          );
        }}
      >
        <TextField
          testID="acceptPrivateContactRequest-account-input"
          label="account (shielded)"
          value={account}
          onChangeText={setAccount}
        />
        {address.field}
      </Action>
      {accept.question}

      <Action
        call="acceptPrivateContactRequestWithWaitResult"
        pays
        note="The same private accept with the account and choice above, returning the result as value beside the evidence of its reply's wait: one step, dashpay_private_contact_request, holding a wait for a reply this call paid for. A public request a proved read of this call found on Platform has dashpay_contact_request absent with earlierResultAdopted, and a reply the wallet tracked already has no steps: nothing paid, which never says that no reply was sent. Asks first. Press one of the two. A maybeSent rejection may be on chain: start no other write for it, as a shielded sync that does not show it proves nothing."
        noteOf={(written: WalletWriteResult<AcceptedContactRequest> | undefined) => olderAcceptNote(written?.value)}
        run={async () => {
          await acceptWritten.ask(pair, async () => true);
          return contactRequests.track({ kind: 'older', pair }, () =>
            acceptPrivateContactRequestWithWaitResult(
              managerId,
              walletId,
              identityId,
              contactId,
              requiredNumberArg(account),
              address.arg,
            ),
          );
        }}
      />
      {acceptWritten.question}

      <Action
        call="ignoreContactSender"
        note="Uses managerId, walletId and identityId (ourIdentityId); contactId is the sender. Local only; undo on DashPay > Ignored senders."
        run={() =>
          contactRequests.unlessBusy(pair, () =>
            ignoreContactSender(managerId, walletId, identityId, contactId),
          )
        }
      />
    </>
  );
}
