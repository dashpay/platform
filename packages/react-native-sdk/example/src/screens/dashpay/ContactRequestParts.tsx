/**
 * What the contact screens share about requests through a key exchange: a line
 * of text, a question asked in place, the lines about requests that run past
 * their screen, asking the wallet again, and the sync that ends a hold. The
 * testIDs are the accessibility identifiers of SwiftExampleApp and the test tags
 * of KotlinExampleApp.
 */
import React, {
  ReactNode,
  RefObject,
  useCallback,
  useEffect,
  useRef,
  useState,
} from 'react';
import { ActivityIndicator, Keyboard, StyleSheet, View } from 'react-native';
import { dashPaySyncNow } from '@dashevo/react-native-sdk';
import { useInView } from '../../components/answers';
import type { Answers } from '../../components/answers';
import { Button, Section } from '../../components/fields';
import { IdText } from '../../components/identified';
import { useScoped } from '../../scoped';
import { usePalette } from '../../theme';
import { isAwaitingOutcome } from './contactRequestHolds';
import { requestLines } from './contactRequestNotices';
import type { Tone } from './contactRequestNotices';
import { contactRequestReads } from './contactRequestReads';
import {
  contactRequests,
  holdsOf,
  pairKey,
  readsOf,
  useContactRequests,
} from './contactRequests';
import type { ContactPair } from './contactRequestRoutes';
import { idInText } from './contactRequestRuns';
import { syncPrivateRequests } from './refresh';

export function Message({
  testID,
  tone = 'plain',
  children,
}: {
  testID: string;
  tone?: Tone | 'muted';
  children: string;
}) {
  const palette = usePalette();
  const color = {
    plain: palette.text,
    muted: palette.muted,
    waiting: palette.running,
    error: palette.error,
  }[tone];
  return (
    <IdText testID={testID} style={[styles.message, { color }]}>
      {children}
    </IdText>
  );
}

/**
 * What a request to the contact waits for: one may be paid for, so it stands above
 * everything a read or a send leaves to say. The form scrolls to it when it is
 * opened or typed for such a contact, when it changes, and after a tap that left it.
 * Returns the view as well, which an answer is kept in view with.
 */
export function useHold(
  testID: string,
  text: string | null,
  answers: Answers,
): { hold: ReactNode; view: RefObject<View | null> } {
  const view = useInView(answers.isBusy ? null : text);
  return {
    view,
    hold:
      text === null ? null : (
        <View ref={view} collapsable={false}>
          <Message testID={testID} tone="waiting">
            {text}
          </Message>
        </View>
      ),
  };
}

/** The buttons of a section, one below the other. */
export function Buttons({ children }: { children: ReactNode }) {
  return <View style={styles.buttons}>{children}</View>;
}

export interface Answer {
  testID: string;
  title: string;
  onPress: () => void;
}

/**
 * A question asked in place, before something that is paid for. The screen
 * scrolls to it, unless it is one that no tap here asked for (`isAsked`).
 * `isUncertain`: it says that something may have been paid for.
 */
export function Question({
  title,
  text,
  answers,
  isAsked = true,
  isUncertain = false,
}: {
  title: string;
  text: string;
  answers: readonly Answer[];
  isAsked?: boolean;
  isUncertain?: boolean;
}) {
  const palette = usePalette();
  const view = useInView(isAsked ? text : null);
  return (
    <View ref={view} collapsable={false}>
      <Section
        title={title}
        note={text}
        noteColor={isUncertain ? palette.running : undefined}
      >
        <Buttons>
          {answers.map(answer => (
            <Button
              key={answer.testID}
              testID={answer.testID}
              title={answer.title}
              onPress={answer.onPress}
            />
          ))}
        </Buttons>
      </Section>
    </View>
  );
}

const HELD_REQUEST_RETRY_EXPLANATION =
  'The wallet checks the earlier request again. If it arrived, nothing is sent. While its payment ' +
  'may still go through, the wallet sends nothing either. Only if it cannot go through any more ' +
  'does the wallet send the request and pay for it now. It never pays twice for one request.';

/**
 * Lets the user have the wallet look again at a first request, or a reply, that
 * may have been paid for. `onConfirm` makes the same first send, or the same
 * accept, and Rust decides. Never for a rotation, which is paid for again when
 * it is repeated.
 */
export function HeldRequestRetry({
  testID,
  onConfirm,
}: {
  testID: string;
  onConfirm: () => void;
}) {
  const [isAsking, setIsAsking] = useState(false);
  return isAsking ? (
    <Question
      title="Ask the wallet again?"
      text={HELD_REQUEST_RETRY_EXPLANATION}
      answers={[
        {
          testID: `${testID}.confirm`,
          title: 'Check, and send if needed',
          onPress: () => {
            setIsAsking(false);
            onConfirm();
          },
        },
        {
          testID: `${testID}.cancel`,
          title: 'Cancel',
          onPress: () => setIsAsking(false),
        },
      ]}
    />
  ) : (
    <Buttons>
      <Button
        testID={testID}
        title="Ask the wallet again"
        onPress={() => {
          Keyboard.dismiss();
          setIsAsking(true);
        }}
      />
    </Buttons>
  );
}

/**
 * That a request of the identity runs, then how it ended, on the screens a user
 * comes back to. Each line stays until it is dismissed: every screen of this app
 * stays mounted, so none can tell when a line was seen.
 */
export function RequestLines({
  identityId,
  except,
}: {
  /** Left out: the lines of every identity, each with whose request it is. */
  identityId?: string;
  /** The pair the screen tells of itself. */
  except?: string;
}) {
  const lines = requestLines(useContactRequests(), identityId, except);
  return (
    <>
      {lines.map(line => (
        <View key={line.key} style={styles.line}>
          {line.isRunning ? (
            <ActivityIndicator testID="dashpay.privateRequest.busy" />
          ) : null}
          <View style={styles.lineText}>
            <Message testID="dashpay.privateRequest.notice" tone={line.tone}>
              {line.text}
            </Message>
            {identityId === undefined ? (
              <Message testID="dashpay.privateRequest.from" tone="muted">
                {`From your identity ${idInText(line.identityId)}`}
              </Message>
            ) : null}
          </View>
          {line.isRunning ? null : (
            <Button
              testID="dashpay.privateRequest.dismiss"
              title="Dismiss"
              onPress={() => contactRequests.told(line.key)}
            />
          )}
        </View>
      ))}
    </>
  );
}

/**
 * A value of `scope`, as `useScoped` keeps it, that is over once the wallet's
 * requests were read, or one arrived, if it says that they could not be read
 * (`isUnread`). `since`: the count (`readsOf`) of when that was found.
 */
export function useUntilRead<T>(
  scope: string,
  { managerId, walletId }: ContactPair,
  isUnread: (value: T) => boolean,
): [T | null, (value: T | null, since?: number) => void] {
  const now = readsOf(useContactRequests(), managerId, walletId);
  const [kept, setKept] = useScoped<{ value: T; since: number }>(scope);
  const set = useCallback(
    (
      value: T | null,
      since = readsOf(contactRequests.current(), managerId, walletId),
    ) => setKept(value === null ? null : { value, since }),
    [setKept, managerId, walletId],
  );
  const isOver = kept !== null && isUnread(kept.value) && kept.since !== now;
  return [kept === null || isOver ? null : kept.value, set];
}

/** Whether the component is still mounted, for what an answer that arrives late may do. */
export function useIsMounted(): { readonly current: boolean } {
  const isMounted = useRef(true);
  useEffect(() => {
    isMounted.current = true;
    return () => {
      isMounted.current = false;
    };
  }, []);
  return isMounted;
}

/**
 * The sync that ends what the wallet holds for the pair, or says that it does
 * not: a DashPay sync for a public request awaiting its outcome, else both
 * private stores. What an earlier refusal said is over once they were read.
 */
export function useRequestSync(pair: ContactPair): {
  isSyncing: boolean;
  /** What the last sync of this pair left, or `null`. */
  notice: string | null;
  clearNotice: () => void;
  sync: () => void;
} {
  const key = pairKey(pair);
  const [syncing, setSyncing] = useState(0);
  const [last, setLast] = useState<{ key: string; notice: string } | null>(
    null,
  );
  const isMounted = useIsMounted();
  const sync = async () => {
    setSyncing(count => count + 1);
    setLast(null);
    const before = contactRequests.current().ended[key];
    if (isAwaitingOutcome(holdsOf(contactRequests.current(), key))) {
      await dashPaySyncNow(pair.managerId).catch(() => undefined);
    }
    const notice = await syncPrivateRequests(pair.managerId, pair.walletId);
    // First what the wallet holds: it may have the request by now.
    await contactRequests.readHolds(pair);
    if (notice === null && before !== undefined) {
      contactRequests.forget(key, before);
    }
    await contactRequestReads
      .loadRows(pair.managerId, pair.walletId, pair.identityId)
      .catch(() => undefined);
    if (isMounted.current) {
      setSyncing(count => count - 1);
      setLast(notice === null ? null : { key, notice });
    }
  };
  return {
    isSyncing: syncing > 0,
    notice: last?.key === key ? last.notice : null,
    clearNotice: () => setLast(null),
    sync: () => {
      sync();
    },
  };
}

/** The button of {@link useRequestSync}. */
export function RequestSyncButton({
  testID,
  isSyncing,
  onPress,
}: {
  testID: string;
  isSyncing: boolean;
  onPress: () => void;
}) {
  return (
    <Buttons>
      <Button
        testID={testID}
        title={
          isSyncing ? 'Syncing private requests…' : 'Sync private requests'
        }
        disabled={isSyncing}
        onPress={onPress}
      />
    </Buttons>
  );
}

const styles = StyleSheet.create({
  message: {
    fontSize: 13,
    marginTop: 8,
  },
  buttons: {
    marginTop: 10,
    gap: 8,
  },
  line: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 8,
    marginBottom: 8,
  },
  lineText: {
    flex: 1,
  },
});
