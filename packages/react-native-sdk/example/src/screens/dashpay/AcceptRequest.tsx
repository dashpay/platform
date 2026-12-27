/**
 * Accepts an incoming request the way Rust says its sender is reached, on the
 * request's page. ← the incoming row of both reference apps' Requests screens.
 *
 * A reply through a key exchange is paid for, so the user is asked first, but
 * only after the requests were read and the request still waits: one answered
 * before is not paid for again. The reply runs in `contactRequests`, past this
 * screen. A request answered with one of the older kinds keeps its own button.
 */
import React, { useState } from 'react';
import { ActivityIndicator, View } from 'react-native';
import { AnswerInView, useAnswers } from '../../components/answers';
import { Button, Section } from '../../components/fields';
import { useScoped } from '../../scoped';
import {
  Buttons,
  HeldRequestRetry,
  Message,
  Question,
  RequestSyncButton,
  useHold,
  useIsMounted,
  useRequestSync,
  useUntilRead,
} from './ContactRequestParts';
import {
  answerTo,
  asksForSync,
  messageBesideHolds,
  pendingMessage,
  said,
  toneOf,
} from './contactRequestNotices';
import type { Said } from './contactRequestNotices';
import { errorText, nothingSent } from './contactRequestOutcomes';
import { isAwaitingOutcome, isPending } from './contactRequestHolds';
import {
  contactRequestReads,
  useContactRequestReads,
} from './contactRequestReads';
import {
  contactRequests,
  endMessage,
  holdsOf,
  isRefusedForAnother,
  isUnsettled,
  offersOf,
  pairKey,
  runningMessage,
  useContactRequests,
  untilDeleted,
} from './contactRequests';
import {
  isAskedBy,
  nextStep,
  OLDER_ACCEPT_NOTE,
  readContactRequestRoute,
  requestFrom,
} from './contactRequestRoutes';
import type { ContactPair } from './contactRequestRoutes';
import {
  askWalletAgain,
  contactNameInText,
  REQUEST_MISSING_MESSAGE,
  sendReply,
} from './contactRequestRuns';

export function AcceptRequest({ pair }: { pair: ContactPair }) {
  const key = pairKey(pair);
  const requests = useContactRequests();
  const reads = useContactRequestReads();
  const isMounted = useIsMounted();
  const requestSync = useRequestSync(pair);
  const scope = `${pair.managerId}\n${pair.walletId}\n${key}`;
  const [message, setMessage] = useUntilRead<Said & { isUnread?: boolean }>(
    scope,
    pair,
    ({ isUnread }) => isUnread === true,
  );
  const [isAsking, setIsAsking] = useScoped<boolean>(scope);
  const [isChecking, setIsChecking] = useState(false);

  const running = requests.running[key];
  const ended =
    requests.ended[key]?.request.kind === 'rotation'
      ? undefined
      : requests.ended[key];
  const holds = holdsOf(requests, key);
  const offers = offersOf(requests, key);
  const contactName = contactNameInText(reads, pair);
  const isDelivered =
    ended?.isTold === false &&
    (ended.end.kind === 'sent' || ended.end.kind === 'alreadySent');
  const isIdle = running === undefined && !isChecking && !requestSync.isSyncing;

  const answers = useAnswers(scope, !isIdle);

  // Finds out how the sender is reached and whether the request still waits.
  // Sends nothing: it ends with the question, or with why there is none.
  const accept = async () => {
    answers.tapped();
    setMessage(null);
    setIsAsking(null);
    requestSync.clearNotice();
    contactRequests.forget(key);
    setIsChecking(true);
    try {
      const isSameWallet = untilDeleted(pair.walletId);
      const route = await readContactRequestRoute(pair);
      const theirs =
        route.kind === 'failed' ? 'waiting' : await requestFrom(pair);
      await contactRequests.readHolds(pair, isAskedBy(route) && isSameWallet());
      if (!isMounted.current) {
        return;
      }
      if (theirs === 'answered') {
        setMessage({
          text: 'This request was answered before. Nothing new was sent, and nothing was paid.',
          tone: 'plain',
        });
        await contactRequestReads
          .loadRows(pair.managerId, pair.walletId, pair.identityId)
          .catch(() => undefined);
        return;
      }
      if (theirs === 'missing') {
        setMessage(said(nothingSent(REQUEST_MISSING_MESSAGE), 'error'));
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
        setMessage(said(OLDER_ACCEPT_NOTE, 'plain'));
      } else if (offersOf(contactRequests.current(), key).submit) {
        setIsAsking(true);
      }
    } catch (failure) {
      setMessage(said(nothingSent(errorText(failure)), 'error'));
    } finally {
      if (isMounted.current) {
        setIsChecking(false);
      }
    }
  };

  const pending = pendingMessage(requests, key);
  const answer =
    ended === undefined || running !== undefined
      ? null
      : said(messageBesideHolds(ended, holds), toneOf(ended));
  // What stands beside what the request waits for, which would not show it.
  const beside = answerTo(
    requests,
    key,
    said(requestSync.notice, 'waiting') ??
      (ended?.request.isRetry === true ? answer : null),
  );
  // That another request may be on its way, before what the sync left.
  const refusal = isRefusedForAnother(ended) ? answer : null;
  const shown =
    pending === null ? message ?? refusal ?? beside ?? answer : null;
  const isSentShown =
    running === undefined && ended !== undefined && isDelivered;
  const isShownBeside =
    running === undefined &&
    beside !== null &&
    beside.text !== (pending ?? shown?.text);
  const { hold, view: holdView } = useHold(
    'dashpay.request.message',
    running === undefined ? pending : null,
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
            // Before the holds were read, Accept is what reads them, but not
            // beside the text that a request may be in flight.
            disabled={
              !isIdle ||
              isDelivered ||
              isUnsettled(requests, key) ||
              isPending(holds) ||
              isAwaitingOutcome(holds) ||
              (holds.read !== 'notRead' && !offers.submit)
            }
            onPress={accept}
          />
        </Buttons>
      </View>
      {isChecking || running !== undefined ? (
        <ActivityIndicator testID="dashpay.request.busy" />
      ) : null}
      {running === undefined ? null : (
        <Message testID="dashpay.request.running" tone="muted">
          {runningMessage(running)}
        </Message>
      )}
      {hold}
      <AnswerInView
        to={hold === null ? answers : { ...answers, button: holdView }}
        text={
          [
            isSentShown ? endMessage(ended) : null,
            shown?.text,
            isShownBeside ? beside.text : null,
          ]
            .filter(Boolean)
            .join('\n') || null
        }
      >
        {isSentShown ? (
          <Message testID="dashpay.request.sent">{endMessage(ended)}</Message>
        ) : null}
        {shown === null || running !== undefined ? null : (
          <Message testID="dashpay.request.message" tone={shown.tone}>
            {shown.text}
          </Message>
        )}
        {isShownBeside ? (
          <Message
            testID={
              requestSync.notice === null
                ? 'dashpay.request.retryAnswer'
                : 'dashpay.request.syncNotice'
            }
            tone={beside.tone}
          >
            {beside.text}
          </Message>
        ) : null}
      </AnswerInView>
      {running === undefined &&
      !isDelivered &&
      asksForSync(ended, holds, isUnsettled(requests, key)) ? (
        <RequestSyncButton
          testID="dashpay.request.syncPrivate"
          isSyncing={requestSync.isSyncing}
          onPress={() => {
            answers.tapped();
            requestSync.sync();
          }}
        />
      ) : null}
      {isIdle && offers.retry ? (
        <HeldRequestRetry
          key={key}
          testID="dashpay.request.retryHeld"
          onConfirm={() => {
            answers.tapped();
            setMessage(null);
            askWalletAgain(pair);
          }}
        />
      ) : null}
      {isAsking === true && offers.submit ? (
        <Question
          title="Accept privately?"
          text={`You answer ${contactName} with a private request. It is paid from this wallet's shielded balance.`}
          answers={[
            {
              testID: 'dashpay.request.keyExchange.accept',
              title: 'Accept',
              onPress: () => {
                setIsAsking(null);
                sendReply(pair, contactName);
              },
            },
            {
              testID: 'dashpay.request.keyExchange.cancel',
              title: 'Cancel',
              onPress: () => setIsAsking(null),
            },
          ]}
        />
      ) : null}
    </Section>
  );
}
