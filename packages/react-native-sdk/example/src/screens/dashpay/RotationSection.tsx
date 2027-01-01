/**
 * Gives a contact a new shielded address to pay this identity at: another
 * contact request through a key exchange, on the contact's page.
 * ← `KeyExchangeRotationSection` of both reference apps.
 *
 * Offered only where the wallet says that one can follow our latest request, with the
 * reason above the button where it does not, and no section where there is none to
 * follow. The page asks it as it is shown and whenever a sync ended
 * (`contactRequestWatch.ts`). Every one can be paid for, so it is sent only from the
 * confirmation here, and never repeated by the app. It runs in `contactRequests`, past
 * this screen. All that is said stands above the button, as another tap pays again, and
 * the page scrolls to an answer.
 */
import React, { useEffect, useState } from 'react';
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
import { rotationNotice, showsRotation } from './contactRequestNotices';
import {
  contactRequestReads,
  useContactRequestReads,
} from './contactRequestReads';
import {
  contactRequests,
  lastKnownOf,
  offersOf,
  pairKey,
  useContactRequests,
} from './contactRequests';
import { useAsksWallet } from './contactRequestWatch';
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

/** **Check** of the contact's page: asks the wallet once more, as the page itself does whenever a sync ends. */
export function useContactCheck(pair: ContactPair): {
  isChecking: boolean;
  check: () => void;
} {
  const isMounted = useIsMounted();
  const [isChecking, setIsChecking] = useState(false);
  const check = async () => {
    setIsChecking(true);
    await contactRequests.ask(pair);
    if (isMounted.current) {
      setIsChecking(false);
    }
  };
  return {
    isChecking,
    check: () => {
      check();
    },
  };
}

export function RotationSection({ pair }: { pair: ContactPair }) {
  const { managerId, walletId, identityId } = pair;
  const key = pairKey(pair);
  const requests = useContactRequests();
  const reads = useContactRequestReads();
  const requestSync = useRequestSync(pair);
  // The pair the question was asked for: it is over for any other one.
  const [askedFor, setAskedFor] = useState<string | null>(null);
  useAsksWallet(pair);

  // What changed the wallet's answer can have stored a request too.
  const answer = requests.answers[key];
  useEffect(() => {
    if (answer?.isCurrent) {
      contactRequestReads
        .loadRowsAlone(managerId, walletId, identityId)
        .catch(() => undefined);
    }
  }, [answer, managerId, walletId, identityId]);

  const wentThroughKeyExchange =
    lastKnownOf(requests, key)?.sent === 'keyExchange';
  const canSend = offersOf(requests, key).rotation;
  const notice = rotationNotice(requests, key, requestSync.failure);
  const isRunning = notice.kind === 'running';
  const answers = useAnswers(key, isRunning || requestSync.isSyncing);
  const contactName = contactNameInText(reads, pair);
  const ourRequest = rowsOfPair(reads, pair).find(row => row.isOutgoing);
  const lastSent = deviceTime(ourRequest?.createdAtMillis);

  if (!showsRotation(requests, key, ourRequest !== undefined)) {
    return null;
  }
  return (
    <>
      <Section
        title="Private address"
        note={
          wentThroughKeyExchange
            ? 'This contact pays you at a shielded address made for them. You can give them a new one.'
            : undefined
        }
      >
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
        {notice.offersSync ? (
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
                requestSync.clearFailure();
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
