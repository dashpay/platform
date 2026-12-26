/**
 * Gives a contact a new shielded address to pay this identity at: another
 * contact request through a key exchange, on the contact's page.
 * ← `KeyExchangeRotationSection` of both reference apps.
 *
 * Offered only where the wallet says that one can follow our latest request
 * (`Check` asks it), with the reason beside the button where it does not. Every one can be paid for, so it is sent only from the
 * confirmation here, never repeated by the app, and never offered as a retry. It
 * runs in `contactRequests`, past this screen. All that is said stands above the
 * button, as another tap pays again, and the page scrolls to an answer.
 */
import React, { useState } from 'react';
import { ActivityIndicator, Keyboard, View } from 'react-native';
import { AnswerInView, useAnswers } from '../../components/answers';
import { Button, Section } from '../../components/fields';
import {
  Buttons,
  Message,
  Question,
  RequestSyncButton,
  useIsMounted,
  useRequestSync,
} from './ContactRequestParts';
import { rotationNotice, rotationReason } from './contactRequestNotices';
import { hasNoRequestOfOurs, hasOurRequest } from './contactRequestHolds';
import {
  contactRequestReads,
  useContactRequestReads,
} from './contactRequestReads';
import {
  contactRequests,
  holdsOf,
  offersOf,
  pairKey,
  useContactRequests,
} from './contactRequests';
import type { ContactPair } from './contactRequestRoutes';
import {
  contactNameInText,
  rowsOfPair,
  sendRotation,
} from './contactRequestRuns';

/** A stored time in milliseconds in the device's format, or `null` where none is stored. */
function deviceTime(ms: string | undefined): string | null {
  const time = Number(ms ?? 0);
  return Number.isFinite(time) && time > 0
    ? new Date(time).toLocaleString()
    : null;
}

export function RotationSection({ pair }: { pair: ContactPair }) {
  const key = pairKey(pair);
  const requests = useContactRequests();
  const reads = useContactRequestReads();
  const isMounted = useIsMounted();
  const requestSync = useRequestSync(pair);
  const [isChecking, setIsChecking] = useState(false);
  // The pair the question was asked for: it is over for any other one.
  const [askedFor, setAskedFor] = useState<string | null>(null);

  const holds = holdsOf(requests, key);
  const wentThroughKeyExchange = hasOurRequest(holds);
  const canSend =
    offersOf(requests, key).rotation && !isChecking && !requestSync.isSyncing;
  const notice = rotationNotice(requests, key, requestSync.notice);
  const isRunning = notice.kind === 'running';
  const reason = wentThroughKeyExchange
    ? rotationReason(requests, key, notice)
    : null;
  const answers = useAnswers(key, isRunning || requestSync.isSyncing);
  const contactName = contactNameInText(reads, pair);
  const lastSent = deviceTime(
    rowsOfPair(reads, pair).find(row => row.isOutgoing)?.createdAtMillis,
  );

  const check = async () => {
    setIsChecking(true);
    await contactRequests.readHolds(pair);
    await contactRequestReads
      .loadRows(pair.managerId, pair.walletId, pair.identityId)
      .catch(() => undefined);
    if (isMounted.current) {
      setIsChecking(false);
    }
  };

  return (
    <>
      <Section
        title="Private address"
        note="This contact pays you at a shielded address made for them. You can give them a new one. Only for a contact your latest request went to through a key exchange; Check asks the wallet."
      >
        <Buttons>
          <Button
            testID="dashpay.detail.rotate.check"
            title="Check"
            disabled={isChecking}
            onPress={check}
          />
        </Buttons>
        {hasNoRequestOfOurs(holds) ? (
          <Message testID="dashpay.detail.rotate.notOffered" tone="muted">
            Your latest request to this contact did not go through a key
            exchange, so there is no private address to replace.
          </Message>
        ) : null}
        {wentThroughKeyExchange && lastSent !== null ? (
          <Message testID="dashpay.detail.rotate.lastSent" tone="muted">
            {`Last private address sent to this contact: ${lastSent}.`}
          </Message>
        ) : null}
        {isRunning ? (
          <ActivityIndicator testID="dashpay.detail.rotate.busy" />
        ) : null}
        <AnswerInView to={answers} text={notice.text}>
          {notice.text === null ? null : (
            <Message
              testID={`dashpay.detail.rotate.${notice.kind}`}
              tone={notice.tone}
            >
              {notice.text}
            </Message>
          )}
        </AnswerInView>
        {reason === null ? null : (
          <Message testID="dashpay.detail.rotate.reason" tone="waiting">
            {reason.text}
          </Message>
        )}
        {notice.offersSync || reason?.offersSync === true ? (
          <RequestSyncButton
            testID="dashpay.detail.rotate.sync"
            isSyncing={requestSync.isSyncing}
            onPress={() => {
              answers.tapped();
              requestSync.sync();
            }}
          />
        ) : null}
        {wentThroughKeyExchange ? (
          <View ref={answers.button} collapsable={false}>
            <Buttons>
              <Button
                testID="dashpay.detail.rotate"
                title="Send a new private address"
                disabled={!canSend}
                onPress={() => {
                  Keyboard.dismiss();
                  setAskedFor(key);
                }}
              />
            </Buttons>
          </View>
        ) : null}
      </Section>
      {askedFor === key && canSend ? (
        <Question
          title="Send a new private address?"
          text={`${contactName} gets another private request, with a new shielded address to pay you at. It is paid from this wallet's shielded balance, and paid again each time you send one. Only a limited number can be sent to a contact.`}
          answers={[
            {
              testID: 'dashpay.detail.rotate.confirm',
              title: 'Send and pay',
              onPress: () => {
                setAskedFor(null);
                answers.tapped();
                requestSync.clearNotice();
                sendRotation(pair, contactName);
              },
            },
            {
              testID: 'dashpay.detail.rotate.cancel',
              title: 'Cancel',
              onPress: () => setAskedFor(null),
            },
          ]}
        />
      ) : null}
    </>
  );
}
