/**
 * DashPay > Add contact: a first contact request, the way Rust says the contact
 * is reached (`contactRequestRoute`). ← KotlinExampleApp's `AddContactScreen`,
 * SwiftExampleApp's `AddContactView`.
 *
 * `Check` finds that out, as this app makes no call by itself: it reads the
 * requests through key exchanges, asks for the route, and reads what the wallet
 * holds for the contact. A request through a key exchange is then sent from
 * here. It runs in `contactRequests`, past this screen. One of the older kinds
 * is sent with its own button on Contacts.
 */
import React, { useEffect, useState } from 'react';
import { View } from 'react-native';
import { AnswerInView, useAnswers } from '../../components/answers';
import { Button, Section, TextField } from '../../components/fields';
import { optionalText } from '../../inputs';
import { useScoped } from '../../scoped';
import { useSession } from '../../session';
import { idAsHex } from '../contracts/model';
import {
  Buttons,
  HeldRequestRetry,
  Message,
  Question,
  RequestLines,
  RequestSyncButton,
  useHold,
  useIsMounted,
  useRequestSync,
  useUntilRead,
} from './ContactRequestParts';
import {
  answerTo,
  asksForSync,
  besideSync,
  finalNotice,
  messageBesideHolds,
  pendingMessage,
  said,
  toneOf,
} from './contactRequestNotices';
import { errorText } from './contactRequestOutcomes';
import { useContactRequestReads } from './contactRequestReads';
import {
  contactRequests,
  holdsOf,
  isUnsettled,
  offersOf,
  pairKey,
  readsOf,
  saysThatOneMayBeSent,
  runningMessage,
  useContactRequests,
  untilDeleted,
} from './contactRequests';
import {
  isAskedBy,
  missingKeysMessage,
  readContactRequestRoute,
  requestFrom,
  routeNote,
} from './contactRequestRoutes';
import type { ContactPair, RouteState } from './contactRequestRoutes';
import {
  askWalletAgain,
  contactNameInText,
  sendFirstRequest,
  sendReply,
} from './contactRequestRuns';

/** What Send was tapped for. What the user changes meanwhile changes nothing of it. */
interface Submission {
  pair: ContactPair;
  contactName: string;
  accountLabel: string | undefined;
}

export function AddContactScreen() {
  const { managerId, walletId, identityId } = useSession();
  const [recipientId, setRecipientId] = useState('');
  const [accountLabel, setAccountLabel] = useState('');
  const pair: ContactPair = {
    managerId,
    walletId,
    identityId,
    contactId: idAsHex(recipientId.trim()),
  };
  const key = pairKey(pair);

  const requests = useContactRequests();
  const reads = useContactRequestReads();
  const isMounted = useIsMounted();
  const requestSync = useRequestSync(pair);
  const scope = `${managerId}\n${walletId}\n${key}`;
  const [route, setRoute] = useUntilRead<RouteState>(
    scope,
    pair,
    read => read.kind === 'failed',
  );
  const [error, setError] = useUntilRead<string>(scope, pair, () => true);
  // Their request waits, and the user is asked what to do with it.
  const [collision, setCollision] = useScoped<Submission>(scope);
  // It is being looked at whether they sent one.
  const [isLooking, setIsLooking] = useState(false);

  const running = requests.running[key];
  const ended =
    requests.ended[key]?.request.kind === 'rotation'
      ? undefined
      : requests.ended[key];
  const holds = holdsOf(requests, key);
  const offers = offersOf(requests, key);
  const final = running === undefined ? finalNotice(ended) : null;
  const isThroughKeyExchange =
    route?.kind === 'loaded' && route.route === 'keyExchange';
  const isFree = final === null && !isLooking && !requestSync.isSyncing;
  const canAct = isThroughKeyExchange && isFree;
  // Also where the route could not be read, or was not: asking reads it first.
  const canAskAgain =
    isFree &&
    offers.retry &&
    (route === null || route.kind === 'failed' || isThroughKeyExchange);

  const answers = useAnswers(
    scope,
    running !== undefined || isLooking || requestSync.isSyncing,
  );

  // The route the read before a send gave, where that is what stopped it. One
  // that failed is that send's answer, and says nothing about the route.
  const stoppedBy = ended?.end.kind === 'notSent' ? ended.end.route : null;
  useEffect(() => {
    if (stoppedBy?.kind === 'loaded') {
      setRoute(stoppedBy);
    }
  }, [stoppedBy, setRoute]);

  const check = async () => {
    setError(null);
    setCollision(null);
    requestSync.clearNotice();
    const before = requests.ended[key];
    // What says that a request may be on its way stands until the wallet was asked.
    const saysInFlight = before !== undefined && saysThatOneMayBeSent(before);
    if (!saysInFlight) {
      contactRequests.forget(key);
    }
    setRoute({ kind: 'loading' });
    const isSameWallet = untilDeleted(walletId);
    const read = await readContactRequestRoute(pair);
    const isAsked = () => isAskedBy(read) && isSameWallet();
    const since = readsOf(contactRequests.current(), managerId, walletId);
    // After the route: the read before it may have ended a hold.
    await contactRequests.readHolds(pair, isAsked());
    if (before !== undefined && (isAsked() || !saysInFlight)) {
      // Unless that read found that it arrived, which is said now.
      contactRequests.forget(key, before);
    }
    if (isMounted.current) {
      setRoute(read, since);
    }
  };

  /**
   * Looks whether the contact sent a request that waits, then goes on. Nothing
   * goes out past that look: where it failed, or this screen was left, nothing
   * is sent.
   */
  const afterLook = async (goOn: (theirsWaits: boolean) => void) => {
    setError(null);
    setIsLooking(true);
    try {
      const theirs = await requestFrom(pair);
      if (isMounted.current) {
        goOn(theirs === 'waiting');
      }
    } catch (failure) {
      setError(
        'It could not be read whether this contact sent you a request, so nothing was sent. Try ' +
          `again. ${errorText(failure)}`,
      );
    } finally {
      if (isMounted.current) {
        setIsLooking(false);
      }
    }
  };

  const send = () => {
    answers.tapped();
    const submission: Submission = {
      pair,
      contactName: contactNameInText(reads, pair),
      accountLabel: optionalText(accountLabel.trim()),
    };
    afterLook(theirsWaits => {
      if (theirsWaits) {
        setCollision(submission);
      } else {
        sendFirstRequest(submission.pair, submission.contactName, submission);
      }
    });
  };

  const askAgain = () => {
    answers.tapped();
    setError(null);
    if (route?.kind === 'failed') {
      // Asking reads it again, and says itself how that went.
      setRoute(null);
    }
    askWalletAgain(pair);
  };

  const pending = pendingMessage(requests, key);
  const left = ended === undefined ? null : messageBesideHolds(ended, holds);
  const message = answerTo(
    requests,
    key,
    said(error, 'error') ??
      besideSync(
        ended,
        // Said once: what the contact waits for says it already.
        ended === undefined || left === pending
          ? null
          : said(left, toneOf(ended)),
        requestSync.notice,
      ),
  );
  const { hold, view: holdView } = useHold(
    'dashpay.addContact.pending',
    running === undefined && final === null ? pending : null,
    answers,
  );

  return (
    <>
      <RequestLines ours={pair} except={key} />
      <Section
        title="Add contact"
        note="The session's identityId is the sender. Check finds out how the contact is reached; a name's identity id is on Identities > DPNS names (resolveName)."
      >
        <TextField
          testID="dashpay.addContact.idInput"
          label="recipientId (hex or base58)"
          value={recipientId}
          onChangeText={setRecipientId}
        />
        <TextField
          testID="dashpay.addContact.accountLabel"
          label="account label (optional)"
          value={accountLabel}
          onChangeText={setAccountLabel}
        />
        <Buttons>
          <Button
            testID="dashpay.addContact.check"
            title="Check"
            disabled={
              running !== undefined || isLooking || route?.kind === 'loading'
            }
            onPress={check}
          />
        </Buttons>
        {hold}
        {route?.kind === 'loading' ? (
          <Message testID="dashpay.addContact.route.loading" tone="muted">
            Checking how to reach this contact…
          </Message>
        ) : null}
        {route?.kind === 'loaded' ? (
          <Message
            testID="dashpay.addContact.route.note"
            tone={missingKeysMessage(route.route) === null ? 'plain' : 'error'}
          >
            {routeNote(route.route)}
          </Message>
        ) : null}
        {route?.kind === 'failed' ? (
          <>
            <Message testID="dashpay.addContact.route.error" tone="error">
              {route.message}
            </Message>
            <Button
              testID="dashpay.addContact.route.retry"
              title="Retry"
              onPress={check}
            />
          </>
        ) : null}
        <View ref={answers.button} collapsable={false}>
          <Buttons>
            <Button
              testID="dashpay.addContact.send"
              title="Send Request"
              disabled={!canAct || !offers.submit || collision !== null}
              onPress={send}
            />
          </Buttons>
        </View>
        {running === undefined ? null : (
          <Message testID="dashpay.addContact.running" tone="muted">
            {runningMessage(running)}
          </Message>
        )}
        {running === undefined && final === null ? (
          <AnswerInView
            to={hold === null ? answers : { ...answers, button: holdView }}
            text={message?.text ?? null}
          >
            {message === null ? null : (
              <Message testID="dashpay.addContact.error" tone={message.tone}>
                {message.text}
              </Message>
            )}
          </AnswerInView>
        ) : null}
        {running === undefined &&
        final === null &&
        asksForSync(ended, holds, isUnsettled(requests, key)) ? (
          <RequestSyncButton
            testID="dashpay.addContact.syncPrivate"
            isSyncing={requestSync.isSyncing}
            onPress={() => {
              answers.tapped();
              requestSync.sync();
            }}
          />
        ) : null}
        {canAskAgain ? (
          <HeldRequestRetry
            key={key}
            testID="dashpay.addContact.retryHeld"
            onConfirm={askAgain}
          />
        ) : null}
      </Section>
      {final === null ? null : (
        <Question
          title={final.title}
          text={final.message}
          isAsked={answers.isAnswer}
          isUncertain={final.isUncertain}
          answers={[
            {
              testID: 'dashpay.addContact.submitted.done',
              title: 'Done',
              onPress: () => contactRequests.told(key),
            },
          ]}
        />
      )}
      {collision !== null && offers.submit ? (
        <Question
          title="Request already received"
          text="This person already sent you a request. Accept it with a private reply instead? The reply is paid from this wallet's shielded balance, and no public request names you as its sender."
          answers={[
            {
              testID: 'dashpay.addContact.collision.accept',
              title: 'Accept privately',
              onPress: () => {
                setCollision(null);
                sendReply(collision.pair, collision.contactName);
              },
            },
            {
              testID: 'dashpay.addContact.collision.continue',
              title: 'Continue anyway',
              onPress: () => {
                setCollision(null);
                sendFirstRequest(
                  collision.pair,
                  collision.contactName,
                  collision,
                );
              },
            },
            {
              testID: 'dashpay.addContact.collision.cancel',
              title: 'Cancel',
              onPress: () => setCollision(null),
            },
          ]}
        />
      ) : null}
    </>
  );
}
