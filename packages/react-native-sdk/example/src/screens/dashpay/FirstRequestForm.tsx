/**
 * A first contact request to one identity, the way Rust says it is reached
 * (`contactRequestRoute`), for the screens that add a contact: by its id, or from
 * its contact code. ← KotlinExampleApp's `AddContactScreen`, SwiftExampleApp's
 * `AddContactView`.
 *
 * `Check` finds that out: it reads the requests through key exchanges and asks for the
 * route. A request through a key exchange is then sent from here, where the wallet's
 * answer about the contact allows one (`offersOf`). It runs in `contactRequests`, past
 * this screen. One of the older kinds is sent with its own button.
 */
import React, { ReactNode, useEffect, useRef, useState } from 'react';
import { View } from 'react-native';
import { AnswerInView, useAnswers } from '../../components/answers';
import { Button, Section } from '../../components/fields';
import { useScoped } from '../../scoped';
import {
  Buttons,
  Message,
  Question,
  RequestLines,
  RequestSyncButton,
  useIsMounted,
  useRequestSync,
  useUntilRead,
  useWait,
} from './ContactRequestParts';
import {
  answerBeside,
  finalNotice,
  leftToSay,
} from './contactRequestNotices';
import type { Notice } from './contactRequestNotices';
import {
  CODE_OWNER_CHANGED_MESSAGE,
  errorText,
  HAS_OUR_REQUEST_MESSAGE,
  nothingSent,
} from './contactRequestOutcomes';
import { useContactRequestReads } from './contactRequestReads';
import {
  contactRequests,
  offersOf,
  pairKey,
  readsOf,
  runningMessage,
  saysThatCodeIsOver,
  standingOf,
  untilDeleted,
  useContactRequests,
} from './contactRequests';
import { useAsksWallet } from './contactRequestWatch';
import {
  missingKeysMessage,
  readContactRequestRoute,
  requestFrom,
  routeNote,
} from './contactRequestRoutes';
import type { ContactPair, RouteState } from './contactRequestRoutes';
import {
  contactNameInText,
  idInText,
  sendFirstRequest,
  sendReply,
} from './contactRequestRuns';
import { hasOurRequest, waitOf } from './contactStanding';

/** What Send was tapped for. What the user changes meanwhile changes nothing of it. */
interface Submission {
  pair: ContactPair;
  contactName: string;
  accountLabel?: string;
  code?: string;
}

/** A contact code, and the username it names. */
export interface ContactCode {
  text: string;
  username: string;
}

export function FirstRequestForm({
  testID,
  title,
  note,
  pair,
  accountLabel,
  code,
  children,
}: {
  /** What the testIDs of its parts start with. */
  testID: string;
  title: string;
  note: string;
  pair: ContactPair;
  /** The sender's name for the account, which goes out with the request. */
  accountLabel?: string;
  /**
   * The code the contact was found by: the request is sent from it. It was tapped
   * for, so the check follows as the form opens.
   */
  code?: ContactCode;
  /** The fields above the check. */
  children?: ReactNode;
}) {
  const { managerId, walletId } = pair;
  const key = pairKey(pair);

  const requests = useContactRequests();
  const reads = useContactRequestReads();
  const isMounted = useIsMounted();
  const requestSync = useRequestSync(pair);
  useAsksWallet(pair);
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
  const standing = standingOf(requests, key);
  const offers = offersOf(requests, key);
  const final = running === undefined ? finalNotice(ended, standing) : null;
  const isThroughKeyExchange =
    route?.kind === 'loaded' && route.route === 'keyExchange';
  // Its username belongs to somebody else by now. Only reading it again helps, which
  // opens another form, so this one keeps it: a check elsewhere forgets how it ended.
  const [endedAtOpen] = useState(ended);
  const [isCodeOver, setIsCodeOver] = useState(false);
  if (
    code !== undefined &&
    !isCodeOver &&
    ended !== endedAtOpen &&
    saysThatCodeIsOver(ended)
  ) {
    setIsCodeOver(true);
  }
  const canAct = isThroughKeyExchange && !isLooking && !isCodeOver;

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
    requestSync.clearFailure();
    if (ended?.end.kind !== 'settled') {
      contactRequests.forget(key);
    }
    setRoute({ kind: 'loading' });
    const isSameWallet = untilDeleted(walletId);
    // The wallet is asked again after the read that comes first.
    const read = await readContactRequestRoute(pair);
    const since = readsOf(contactRequests.current(), managerId, walletId);
    if (isMounted.current) {
      setRoute(isSameWallet() ? read : null, since);
    }
  };

  const checkOfCode = useRef(
    code === undefined || running !== undefined ? null : check,
  );
  useEffect(() => {
    checkOfCode.current?.();
  }, []);

  /**
   * Looks whether the contact sent a request that waits, then goes on. Nothing
   * goes out past that look: where it failed, this screen was left, or the wallet was
   * deleted meanwhile, nothing is sent.
   */
  const afterLook = async (goOn: (theirsWaits: boolean) => void) => {
    setError(null);
    setIsLooking(true);
    const isSameWallet = untilDeleted(walletId);
    try {
      const theirs = await requestFrom(pair);
      if (isMounted.current && isSameWallet()) {
        goOn(theirs === 'waiting');
      }
    } catch (failure) {
      if (!isSameWallet()) {
        return;
      }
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
      contactName: code?.username ?? contactNameInText(reads, pair),
      accountLabel,
      code: code?.text,
    };
    afterLook(theirsWaits => {
      if (theirsWaits) {
        setCollision(submission);
      } else {
        sendFirstRequest(submission.pair, submission.contactName, submission);
      }
    });
  };

  const wait = waitOf(standing);
  const refused: Notice | null =
    error === null ? null : { text: error, tone: 'error', offersSync: false };
  const codeIsOver: Notice | null = isCodeOver
    ? {
        text: nothingSent(CODE_OWNER_CHANGED_MESSAGE),
        tone: 'error',
        offersSync: false,
      }
    : null;
  const hasOurs: Notice | null = hasOurRequest(standing)
    ? { text: HAS_OUR_REQUEST_MESSAGE, tone: 'plain', offersSync: false }
    : null;
  const message = answerBeside(
    standing,
    refused ??
      leftToSay(ended, standing, requestSync.failure) ??
      codeIsOver ??
      hasOurs,
  );
  const isIdle = running === undefined && final === null;
  const { wait: waitText, view: waitView } = useWait(
    `${testID}.pending`,
    isIdle ? wait?.text ?? null : null,
    answers,
  );

  return (
    <>
      <RequestLines ours={pair} except={key} />
      <Section title={title} note={note}>
        {children}
        <Buttons>
          <Button
            testID={`${testID}.check`}
            title="Check"
            disabled={
              running !== undefined ||
              isLooking ||
              isCodeOver ||
              route?.kind === 'loading'
            }
            onPress={check}
          />
        </Buttons>
        {waitText}
        {route?.kind === 'loading' ? (
          <Message testID={`${testID}.route.loading`} tone="muted">
            Checking how to reach this contact…
          </Message>
        ) : null}
        {route?.kind === 'loaded' ? (
          <Message
            testID={`${testID}.route.note`}
            tone={missingKeysMessage(route.route) === null ? 'plain' : 'error'}
          >
            {routeNote(
              route.route,
              code && `${code.username} (identity ${idInText(pair.contactId)})`,
            )}
          </Message>
        ) : null}
        {route?.kind === 'failed' ? (
          <>
            <Message testID={`${testID}.route.error`} tone="error">
              {route.message}
            </Message>
            <Button
              testID={`${testID}.route.retry`}
              title="Retry"
              onPress={check}
            />
          </>
        ) : null}
        <View ref={answers.button} collapsable={false}>
          <Buttons>
            <Button
              testID={`${testID}.send`}
              title="Send Request"
              disabled={!canAct || !offers.submit || collision !== null}
              onPress={send}
            />
          </Buttons>
        </View>
        {running === undefined ? null : (
          <Message testID={`${testID}.running`} tone="muted">
            {runningMessage(running)}
          </Message>
        )}
        {isIdle ? (
          <AnswerInView
            to={waitText === null ? answers : { ...answers, button: waitView }}
            text={message?.text ?? null}
          >
            {message === null ? null : (
              <Message
                testID={`${testID}.${
                  message.tone === 'plain' ? 'arrived' : 'error'
                }`}
                tone={message.tone}
              >
                {message.text}
              </Message>
            )}
          </AnswerInView>
        ) : null}
        {isIdle && (wait?.offersSync || message?.offersSync) ? (
          <RequestSyncButton
            testID={`${testID}.syncPrivate`}
            isSyncing={requestSync.isSyncing}
            onPress={() => {
              answers.tapped();
              requestSync.sync();
            }}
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
              testID: `${testID}.submitted.done`,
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
              testID: `${testID}.collision.accept`,
              title: 'Accept privately',
              onPress: () => {
                setCollision(null);
                sendReply(collision.pair, collision.contactName);
              },
            },
            {
              testID: `${testID}.collision.continue`,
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
              testID: `${testID}.collision.cancel`,
              title: 'Cancel',
              onPress: () => setCollision(null),
            },
          ]}
        />
      ) : null}
    </>
  );
}
