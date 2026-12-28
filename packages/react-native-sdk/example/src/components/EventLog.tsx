/**
 * The native event stream: `addListener` per subscribe press, `remove()` of
 * the newest subscription per unsubscribe press. Every subscription logs what
 * it receives, so with two of them each event shows twice.
 *
 * testIDs: `events-subscribe-button`, `events-unsubscribe-button`,
 * `events-clear-button`, `events-status` (`subscriptions: <n>`),
 * `events-count` (`received: <n>`, since the last clear), `events-types` (how
 * many of each type since then, `types: <type> <n>, ...`) and `events-output`
 * (the newest entries as JSON, newest first).
 */
import React, { useEffect, useRef, useState } from 'react';
import { StyleSheet, View } from 'react-native';
import {
  addListener,
  DashSdkEvent,
  DashSdkSubscription,
} from '@dashevo/react-native-sdk';
import { failureText, toJsonText } from '../format';
import { monospace, usePalette } from '../theme';
import { Button, Section } from './fields';
import { IdText } from './identified';

/** How many entries the output shows. Display only: `events-count` counts every one. */
const SHOWN = 50;

interface Entry {
  received: number;
  subscription: number;
  event: DashSdkEvent;
}

export function EventLog() {
  const palette = usePalette();
  const subscriptions = useRef<
    { number: number; subscription: DashSdkSubscription }[]
  >([]);
  const nextSubscription = useRef(1);
  const received = useRef(0);
  const [subscriptionCount, setSubscriptionCount] = useState(0);
  const [receivedCount, setReceivedCount] = useState(0);
  const [typeCounts, setTypeCounts] = useState<Record<string, number>>({});
  const [entries, setEntries] = useState<Entry[]>([]);
  const [failure, setFailure] = useState<string | null>(null);

  // Subscriptions end with the app's JavaScript, not with a tab switch: the
  // screens stay mounted. This only runs on a reload or in tests.
  useEffect(
    () => () => {
      subscriptions.current.forEach(({ subscription }) =>
        subscription.remove(),
      );
      subscriptions.current = [];
    },
    [],
  );

  const subscribe = () => {
    const number = nextSubscription.current;
    nextSubscription.current += 1;
    try {
      const subscription = addListener(event => {
        received.current += 1;
        const entry = {
          received: received.current,
          subscription: number,
          event,
        };
        setReceivedCount(received.current);
        setTypeCounts(previous => ({
          ...previous,
          [event.type]: (previous[event.type] ?? 0) + 1,
        }));
        setEntries(previous => [entry, ...previous].slice(0, SHOWN));
      });
      subscriptions.current.push({ number, subscription });
      setSubscriptionCount(subscriptions.current.length);
      setFailure(null);
    } catch (error) {
      setFailure(failureText(number, error));
    }
  };

  const unsubscribe = () => {
    const newest = subscriptions.current.pop();
    newest?.subscription.remove();
    setSubscriptionCount(subscriptions.current.length);
  };

  const clear = () => {
    received.current = 0;
    setReceivedCount(0);
    setTypeCounts({});
    setEntries([]);
    setFailure(null);
  };

  return (
    <Section
      title="addListener"
      testID="events-section"
      note={`Events of every open manager. The output shows the newest ${SHOWN}.`}
    >
      <View style={styles.row}>
        <Button
          testID="events-subscribe-button"
          title="subscribe"
          onPress={subscribe}
        />
        <Button
          testID="events-unsubscribe-button"
          title="unsubscribe"
          onPress={unsubscribe}
        />
        <Button testID="events-clear-button" title="clear" onPress={clear} />
      </View>
      <View style={styles.row}>
        <IdText
          testID="events-status"
          style={[styles.counter, { color: palette.text }]}
        >
          {`subscriptions: ${subscriptionCount}`}
        </IdText>
        <IdText
          testID="events-count"
          style={[styles.counter, { color: palette.text }]}
        >
          {`received: ${receivedCount}`}
        </IdText>
      </View>
      <IdText
        testID="events-types"
        style={[styles.counter, styles.types, { color: palette.text }]}
      >
        {`types: ${Object.entries(typeCounts)
          .map(([eventType, count]) => `${eventType} ${count}`)
          .join(', ')}`}
      </IdText>
      <IdText
        testID="events-output"
        selectable
        style={[
          styles.output,
          { color: palette.text, backgroundColor: palette.code },
        ]}
      >
        {failure ?? (entries.length === 0 ? '' : toJsonText(entries))}
      </IdText>
    </Section>
  );
}

const styles = StyleSheet.create({
  row: {
    flexDirection: 'row',
    flexWrap: 'wrap',
    alignItems: 'center',
    gap: 8,
    marginTop: 8,
  },
  counter: {
    fontFamily: monospace,
    fontSize: 13,
    marginRight: 12,
  },
  types: {
    marginTop: 8,
  },
  output: {
    marginTop: 8,
    padding: 8,
    borderRadius: 6,
    fontFamily: monospace,
    fontSize: 12,
  },
});
