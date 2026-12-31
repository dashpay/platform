/**
 * What the contact screens share about requests through a key exchange: a line
 * of text, a question asked in place, the lines about requests that run past
 * their screen, and the sync that settles a request. The testIDs are the
 * accessibility identifiers of SwiftExampleApp and the test tags of KotlinExampleApp.
 */
import React, {
  ReactNode,
  RefObject,
  useCallback,
  useEffect,
  useRef,
  useState,
} from 'react';
import { ActivityIndicator, StyleSheet, View } from 'react-native';
import { useInView } from '../../components/answers';
import type { Answers } from '../../components/answers';
import { Button, Section } from '../../components/fields';
import { IdText } from '../../components/identified';
import { useScoped } from '../../scoped';
import { useSession } from '../../session';
import { usePalette } from '../../theme';
import { requestLines, unsettledPairs } from './contactRequestNotices';
import type { Tone } from './contactRequestNotices';
import { contactRequestReads } from './contactRequestReads';
import {
  contactRequests,
  pairKey,
  readsOf,
  untilDeleted,
  useContactRequests,
} from './contactRequests';
import { askShown, useAsksWallet } from './contactRequestWatch';
import type { ContactPair } from './contactRequestRoutes';
import { idInText } from './contactRequestRuns';
import { unsettledRequest } from './contactStanding';
import { settleRequests } from './refresh';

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
 * What the contact waits for (`waitOf`): a request may be paid for, so it stands above
 * everything a read or a send leaves to say. The form scrolls to it when it is
 * opened or typed for such a contact, when it changes, and after a tap that left it.
 * Returns the view as well, which an answer is kept in view with.
 */
export function useWait(
  testID: string,
  text: string | null,
  answers: Answers,
): { wait: ReactNode; view: RefObject<View | null> } {
  const view = useInView(answers.isBusy ? null : text);
  return {
    view,
    wait:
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

/** Asks the wallet what became of a request that a line speaks of. */
function LineAsker({ pair }: { pair: ContactPair }) {
  const session = useSession();
  // The manager may have been opened again since, which gives it a new id.
  const isOfSession =
    session.walletId.toLowerCase() === pair.walletId.toLowerCase();
  useAsksWallet(
    isOfSession ? { ...pair, managerId: session.managerId } : pair,
  );
  return null;
}

/**
 * That a request of the identity runs, then how it ended, on the screens a user
 * comes back to. Each line stays until it is dismissed: every screen of this app
 * stays mounted, so none can tell when a line was seen.
 */
export function RequestLines({
  ours,
  except,
}: {
  /** Left out: the lines of every identity, each with whose request it is. */
  ours?: Pick<ContactPair, 'walletId' | 'identityId'>;
  /** The pair the screen tells of itself. */
  except?: string;
}) {
  const requests = useContactRequests();
  const lines = requestLines(requests, ours, except);
  return (
    <>
      {unsettledPairs(requests, ours, except).map(pair => (
        <LineAsker key={pairKey(pair)} pair={pair} />
      ))}
      {lines.map(line => (
        <View key={line.key} style={styles.line}>
          {line.isRunning ? (
            <ActivityIndicator testID="dashpay.privateRequest.busy" />
          ) : null}
          <View style={styles.lineText}>
            <Message testID="dashpay.privateRequest.notice" tone={line.tone}>
              {line.text}
            </Message>
            {ours === undefined ? (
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
 * Every sync that can settle what the contact waits for (`settleRequests`). It is over
 * once the wallet was asked after it, so what the screen says is of that answer.
 */
export function useRequestSync(pair: ContactPair): {
  isSyncing: boolean;
  /** What the last sync of this pair left, until the requests were read, or `null`. */
  failure: string | null;
  clearFailure: () => void;
  sync: () => void;
} {
  const key = pairKey(pair);
  const [syncing, setSyncing] = useState(0);
  const [failure, setFailure] = useUntilRead<string>(
    `${pair.managerId}\n${key}`,
    pair,
    () => true,
  );
  const isMounted = useIsMounted();
  const sync = async () => {
    setSyncing(count => count + 1);
    setFailure(null);
    const before = contactRequests.current().ended[key];
    const isSameWallet = untilDeleted(pair.walletId);
    const isPublic = (await unsettledRequest(pair)) === 'public';
    const left = await settleRequests(pair, isPublic);
    await askShown({ also: pair });
    // What was said before the tap. What became of a request stays.
    if (before !== undefined && before.end.kind !== 'settled') {
      contactRequests.forget(key, before);
    }
    await contactRequestReads
      .loadRows(pair.managerId, pair.walletId, pair.identityId)
      .catch(() => undefined);
    if (isMounted.current) {
      setSyncing(count => count - 1);
      setFailure(isSameWallet() ? left : null);
    }
  };
  return {
    isSyncing: syncing > 0,
    failure,
    clearFailure: () => setFailure(null),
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
