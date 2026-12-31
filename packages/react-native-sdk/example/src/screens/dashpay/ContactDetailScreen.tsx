/**
 * DashPay > Contact (pushed from Contacts and requests): the owner's private
 * alias, note and hidden flag for one established contact (hide and unhide
 * here), a new private address for the contact (`RotationSection`), the payment
 * history with them, and sending Dash to them, as the reference apps' contact
 * detail does.
 *
 * The session identity is ours. The contact's profile and its private
 * details are on DashPay > Profiles and DashPay sync (`getContactProfile`)
 * and DashPay > Contacts (`privateContact`); a shielded tip is on
 * Wallets > Shielded.
 */
import React, { useMemo, useState } from 'react';
import {
  contactPaymentSpendableBalance,
  dashPayPayments,
  receivedShieldedPayments,
  refreshDashPayPayments,
  sendDashPayPayment,
  setContactInfo,
  setContactInfoWithWaitResult,
} from '@dashevo/react-native-sdk';
import type {
  ReceivedShieldedPayments,
  SendDashPayPaymentArgs,
  SetContactInfoArgs,
  StoredDashPayPayment,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import {
  Button,
  ChoiceField,
  Section,
  TextField,
} from '../../components/fields';
import { optionalText, withoutOmitted } from '../../inputs';
import type { ScreenProps } from '../../navigation/types';
import { useScopedRead } from '../../scoped';
import { useSession } from '../../session';
import {
  creditsToDash,
  NEEDS_OTHERS_NOTE,
  NOT_KNOWN_YET_NOTE,
  paymentsOfContact,
  spentText,
} from '../shielded/receivedPayments';
import { StartSpv } from '../sync/StartSpv';
import { Flow } from '../wallet/parts';
import { RotationSection, useContactCheck } from './RotationSection';
import { Buttons, Message } from './ContactRequestParts';
import { Rows } from './Rows';
import { UnnamedPayments } from './UnnamedPayments';

const DIRECTIONS = ['sent', 'received'];
const STATUSES = ['pending', 'confirmed', 'failed'];

export function ContactDetailScreen({ params }: ScreenProps) {
  const { managerId, walletId, identityId } = useSession();
  const [contactId, setContactId] = useState(params.contactId ?? '');

  const [alias, setAlias] = useState(params.alias ?? '');
  const [note, setNote] = useState(params.note ?? '');
  const [hidden, setHidden] = useState<'false' | 'true'>(
    params.hidden === 'true' ? 'true' : 'false',
  );

  /** The contact info save's arguments, from the fields below. */
  const contactInfoArgs = () =>
    withoutOmitted<SetContactInfoArgs>({
      identityId,
      contactId,
      alias: optionalText(alias),
      note: optionalText(note),
      hidden: hidden === 'true',
    });

  // Null until they were read
  const [payments, setPayments] = useState<StoredDashPayPayment[] | null>(null);
  const withContact = useMemo(
    () =>
      (payments ?? []).filter(
        payment => payment.counterpartyIdentityId === contactId.toLowerCase(),
      ),
    [payments, contactId],
  );

  const [received, startRead] = useScopedRead<ReceivedShieldedPayments>(
    `${managerId}\n${walletId}\n${identityId}`,
  );
  const readReceived = async () => {
    const setReceived = startRead();
    setReceived(
      await receivedShieldedPayments(managerId, walletId, identityId),
    );
  };
  const receivedPrivately = useMemo(
    () => paymentsOfContact(received, contactId),
    [received, contactId],
  );

  const pair = { managerId, walletId, identityId, contactId: contactId.trim() };
  const { isChecking, check } = useContactCheck(pair);

  const [amountDuffs, setAmountDuffs] = useState('');
  const [memo, setMemo] = useState('');

  return (
    <>
      <Section
        title="Contact"
        note="The contact this screen is about. The session's identityId is ours. The page asks the wallet how your latest request to them went, as it opens and whenever a sync ended: where it went through a key exchange, Private address follows below. Check asks once more."
      >
        <TextField
          testID="contact-contactId-input"
          label="contactId"
          value={contactId}
          onChangeText={setContactId}
        />
        <Buttons>
          <Button
            testID="dashpay.detail.rotate.check"
            title="Check"
            disabled={isChecking}
            onPress={check}
          />
        </Buttons>
      </Section>

      <RotationSection pair={pair} />

      <Action
        call="setContactInfo"
        pays
        note="Uses managerId, walletId and identityId. Stored at once; published encrypted once the identity has two established contacts (DIP-15). Unhide: hidden false."
        run={() => setContactInfo(managerId, walletId, contactInfoArgs())}
      >
        <TextField
          testID="setContactInfo-alias-input"
          label="alias (empty: none)"
          value={alias}
          onChangeText={setAlias}
        />
        <TextField
          testID="setContactInfo-note-input"
          label="note (empty: none)"
          value={note}
          onChangeText={setNote}
        />
        <ChoiceField
          testID="setContactInfo-hidden"
          label="hidden"
          options={['false', 'true'] as const}
          value={hidden}
          onChange={setHidden}
        />
      </Action>

      <Action
        call="setContactInfoWithWaitResult"
        pays
        note="The same save with the fields above, returning the outcome as value beside the evidence of its wait: one step, dashpay_contact_info_create or dashpay_contact_info_replace, when it published; no steps when it published nothing (deferredUntilTwoContacts, skippedWatchOnly), and there nothing was sent. Press one of the two. A maybeSent rejection may have published it. The edit is stored locally either way, so matching details do not prove it was published: sync and read the contact before deciding to save again."
        run={() => setContactInfoWithWaitResult(managerId, walletId, contactInfoArgs())}
      />

      <Section
        title="Payments"
        note="The wallet stores a payment when it records or changes one. Refresh when rows may be missing, then read the stored rows."
      />

      <Action
        call="refreshDashPayPayments"
        note="Uses managerId, walletId and identityId. Stores the identity's payment history and returns it."
        run={() => refreshDashPayPayments(managerId, walletId, identityId)}
      />

      <Action
        call="dashPayPayments"
        note="Uses managerId and identityId (ownerIdentityId). The stored rows; those with this contact are listed."
        run={() => dashPayPayments(managerId, identityId)}
        onSuccess={value => setPayments(Array.isArray(value) ? value : [])}
      >
        <Rows
          testID="payments"
          title="Core payments with this contact"
          rows={withContact.map(payment => ({
            key: payment.txid,
            title: `${DIRECTIONS[payment.direction] ?? payment.direction} ${
              payment.amountDuffs
            } duffs, ${STATUSES[payment.status] ?? payment.status}`,
            detail: [payment.txid, payment.memo].filter(Boolean).join('\n'),
          }))}
          empty={
            payments === null ? null : 'No Core payments with this contact.'
          }
        />
      </Action>

      <Section
        title="Private payments"
        note="To the address this contact was given (receivedShieldedPayments, with managerId, walletId and identityId). That does not prove who paid. Those you sent are in the shielded activity only (Wallets > Shielded)."
      >
        <Flow
          name="dashpay.detail.privatePayments.read"
          title="Read"
          run={readReceived}
        />
        <Rows
          testID="dashpay.detail.privatePayments"
          title="Received privately"
          rows={receivedPrivately.map(payment => ({
            key: payment.noteCommitment,
            title: `received ${creditsToDash(payment.credits)}${spentText(
              payment,
            )}`,
            detail: [
              payment.firstSeenMs === null
                ? 'Date not known'
                : `Seen ${new Date(Number(payment.firstSeenMs)).toISOString()}`,
              payment.needsOthersToSpend && !payment.isSpent
                ? NEEDS_OTHERS_NOTE
                : null,
            ]
              .filter(Boolean)
              .join('\n'),
          }))}
          empty={
            received?.isEstablished && received.isEveryContactKnown
              ? 'No private payments to the address of this contact, as far as the shielded sync has read.'
              : null
          }
        />
        {received?.isEstablished === false ? (
          <Message testID="dashpay.detail.privatePayments.note" tone="waiting">
            {NOT_KNOWN_YET_NOTE}
          </Message>
        ) : null}
        {received?.isEstablished && !received.isEveryContactKnown ? (
          <UnnamedPayments
            name="dashpay.detail.privatePayments"
            onRead={readReceived}
          />
        ) : null}
      </Section>

      <Action
        call="contactPaymentSpendableBalance"
        note="Uses managerId and walletId. What a payment can be funded from, in duffs, before the fee."
        run={() => contactPaymentSpendableBalance(managerId, walletId)}
      />

      <StartSpv name="dashpay-contact" managerId={managerId} />

      <Action
        call="sendDashPayPayment"
        pays
        note="Uses managerId, walletId and identityId (fromIdentityId). On Core, from the wallet's funds. A rejection with delivery maybeSent, or a null result (Android), may have been sent: do not send again; refresh the payments above."
        run={() =>
          sendDashPayPayment(
            managerId,
            walletId,
            withoutOmitted<SendDashPayPaymentArgs>({
              fromIdentityId: identityId,
              toContactIdentityId: contactId,
              amountDuffs,
              memo: optionalText(memo),
            }),
          )
        }
      >
        <TextField
          testID="sendDashPayPayment-amountDuffs-input"
          label="amountDuffs (10^8 per DASH)"
          value={amountDuffs}
          onChangeText={setAmountDuffs}
        />
        <TextField
          testID="sendDashPayPayment-memo-input"
          label="memo (empty: left out)"
          value={memo}
          onChangeText={setMemo}
        />
      </Action>
    </>
  );
}
