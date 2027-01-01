/**
 * Accepts an incoming request the way Rust says its sender is reached, on the
 * request's page. ← the incoming row of both reference apps' Requests screens.
 *
 * A reply through a key exchange is paid for, so the user is asked first, but
 * only after the requests were read and the request still waits: one answered
 * before is not paid for again. The reply runs in `contactRequests`, past this
 * screen. A request answered with one of the older kinds keeps its own button.
 *
 * Once the wallet has a request of ours to the sender, also one that an earlier
 * start of the app sent, the page says so and offers no accept.
 */
import React, { useState } from 'react';
import { ActivityIndicator, View } from 'react-native';
import { AnswerInView, useAnswers } from '../../components/answers';
import { Button, Section } from '../../components/fields';
import { useScoped } from '../../scoped';
import { AcceptQuestion } from './AcceptQuestion';
import {
  Buttons,
  Message,
  RequestSyncButton,
  useIsMounted,
  useRequestSync,
  useUntilRead,
  useWait,
} from './ContactRequestParts';
import { leftToSay, oursToSay, replyNotRead } from './contactRequestNotices';
import type { Said } from './contactRequestNotices';
import { errorText, nothingSent } from './contactRequestOutcomes';
import {
  contactRequestReads,
  useContactRequestReads,
} from './contactRequestReads';
import {
  contactRequests,
  endMessage,
  offersOf,
  pairKey,
  runningMessage,
  standingOf,
  untilDeleted,
  useContactRequests,
} from './contactRequests';
import { useAsksWallet } from './contactRequestWatch';
import {
  nextStep,
  OLDER_ACCEPT_NOTE,
  readContactRequestRoute,
  requestFrom,
} from './contactRequestRoutes';
import type { ContactPair } from './contactRequestRoutes';
import {
  contactNameInText,
  REQUEST_MISSING_MESSAGE,
  sendReply,
} from './contactRequestRuns';
import {
  hasOurRequest,
  speaksForEarlierRequest,
  waitOf,
} from './contactStanding';

export function AcceptRequest({ pair }: { pair: ContactPair }) {
  const key = pairKey(pair);
  const requests = useContactRequests();
  const reads = useContactRequestReads();
  const isMounted = useIsMounted();
  const requestSync = useRequestSync(pair);
  useAsksWallet(pair);
  const scope = `${pair.managerId}\n${pair.walletId}\n${key}`;
  // `isAnswered`: it says that the contact has a request of ours.
  const [message, setMessage] = useUntilRead<
    Said & { isUnread?: boolean; isAnswered?: boolean }
  >(scope, pair, ({ isUnread }) => isUnread === true);
  const [isAsking, setIsAsking] = useScoped<boolean>(scope);
  const [isChecking, setIsChecking] = useState(false);

  const running = requests.running[key];
  const ended =
    requests.ended[key]?.request.kind === 'rotation'
      ? undefined
      : requests.ended[key];
  const standing = standingOf(requests, key);
  const offers = offersOf(requests, key);
  const contactName = contactNameInText(reads, pair);
  const isDelivered =
    ended?.isTold === false &&
    (ended.end.kind === 'sent' || ended.end.kind === 'alreadySent');
  const isWorking = running !== undefined || isChecking;

  const answers = useAnswers(scope, isWorking || requestSync.isSyncing);

  // Finds out how the sender is reached and whether the request still waits.
  // Sends nothing: it ends with the question, or with why there is none.
  const accept = async () => {
    answers.tapped();
    setMessage(null);
    setIsAsking(null);
    requestSync.clearFailure();
    contactRequests.forget(key);
    setIsChecking(true);
    const isSameWallet = untilDeleted(pair.walletId);
    try {
      const route = await readContactRequestRoute(pair);
      const theirs =
        route.kind === 'failed' ? 'waiting' : await requestFrom(pair);
      await contactRequests.ask(pair);
      // What a deleted wallet was asked says nothing of one restored in its place.
      if (!isMounted.current || !isSameWallet()) {
        return;
      }
      if (theirs === 'answered') {
        setMessage({
          text: 'This request was answered before. Nothing new was sent, and nothing was paid.',
          tone: 'plain',
          isAnswered: true,
        });
        await contactRequestReads
          .loadRows(pair.managerId, pair.walletId, pair.identityId)
          .catch(() => undefined);
        return;
      }
      if (theirs === 'missing') {
        setMessage({
          text: nothingSent(REQUEST_MISSING_MESSAGE),
          tone: 'error',
        });
        return;
      }
      const step = nextStep(route, null);
      if (step.kind === 'stop') {
        setMessage({
          text: nothingSent(step.message),
          tone: 'error',
          isUnread: route.kind === 'failed',
        });
      } else if (step.kind === 'go') {
        setMessage({ text: OLDER_ACCEPT_NOTE, tone: 'plain' });
      } else if (offersOf(contactRequests.current(), key).accept) {
        setIsAsking(true);
      }
    } catch (failure) {
      if (!isSameWallet()) {
        return;
      }
      setMessage({ text: nothingSent(errorText(failure)), tone: 'error' });
    } finally {
      if (isMounted.current) {
        setIsChecking(false);
      }
    }
  };

  const wait = isWorking ? null : waitOf(standing);
  const isSentShown = running === undefined && isDelivered;
  const hasOurs = hasOurRequest(standing);
  const left = hasOurs
    ? oursToSay(ended, requestSync.failure, isSentShown)
    : leftToSay(ended, standing, requestSync.failure) ??
      (isSentShown ? null : replyNotRead(standing));
  // What the contact waits for says enough beside an accept that sent nothing.
  const answer = speaksForEarlierRequest(standing)
    ? left?.offersSync === true
      ? left
      : null
    : hasOurs && message?.isAnswered !== true
    ? left
    : message ?? left;
  const shown = isWorking ? null : answer;
  const offersSync =
    wait?.offersSync === true || (!isWorking && left?.offersSync === true);
  const { wait: waitText, view: waitView } = useWait(
    'dashpay.request.message',
    wait?.text ?? null,
    answers,
  );

  return (
    <Section
      title="Accept"
      note="Uses managerId, walletId and identityId; contactId is the sender. Finds out how the sender is reached first, and asks before a reply that is paid for."
    >
      <View ref={answers.button} collapsable={false}>
        <Buttons>
          <Button
            testID="dashpay.request.accept"
            title="Accept"
            disabled={isChecking || !offers.accept}
            onPress={accept}
          />
        </Buttons>
      </View>
      {isWorking || wait?.offersSync === false ? (
        <ActivityIndicator testID="dashpay.request.busy" />
      ) : null}
      {running === undefined ? null : (
        <Message testID="dashpay.request.running" tone="muted">
          {runningMessage(running)}
        </Message>
      )}
      {waitText}
      <AnswerInView
        to={waitText === null ? answers : { ...answers, button: waitView }}
        text={
          [isSentShown ? endMessage(ended) : null, shown?.text]
            .filter(Boolean)
            .join('\n') || null
        }
      >
        {isSentShown ? (
          <Message testID="dashpay.request.sent">{endMessage(ended)}</Message>
        ) : null}
        {shown === null ? null : (
          <Message
            testID={`dashpay.request.${wait === null ? 'message' : 'answer'}`}
            tone={shown.tone}
          >
            {shown.text}
          </Message>
        )}
      </AnswerInView>
      {offersSync ? (
        <RequestSyncButton
          testID="dashpay.request.syncPrivate"
          isSyncing={requestSync.isSyncing}
          onPress={() => {
            answers.tapped();
            setMessage(null);
            requestSync.sync();
          }}
        />
      ) : null}
      {isAsking === true && offers.accept ? (
        <AcceptQuestion
          testID="dashpay.request.keyExchange"
          contactName={contactName}
          onAccept={() => {
            setIsAsking(null);
            sendReply(pair, contactName);
          }}
          onCancel={() => setIsAsking(null)}
        />
      ) : null}
    </Section>
  );
}
