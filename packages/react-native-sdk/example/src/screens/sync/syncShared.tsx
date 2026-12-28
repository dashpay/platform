/**
 * What the sync screens share: the event subscription each status card is
 * fed from, the state that belongs to the session's manager, the formatting
 * of heights, fractions and times, and a labelled status row. Display only:
 * nothing here calls the SDK.
 */
import React, { useCallback, useEffect, useRef, useState } from 'react';
import { StyleSheet, Text, View } from 'react-native';
import { addListener } from '@dashevo/react-native-sdk';
import type {
  DashSdkEvent,
  SpvSubProgress,
} from '@dashevo/react-native-sdk';
import { useSession } from '../../session';
import { monospace, usePalette } from '../../theme';
import { IdText } from '../../components/identified';

/**
 * Calls `handle` with every event of the manager `managerId` while the
 * screen is mounted. Subscribing is not an SDK call: the events of the sync
 * area start once a call of that area names the manager (see `sync.ts`).
 */
export function useManagerEvents(
  managerId: string,
  handle: (event: DashSdkEvent) => void,
): void {
  const latest = useRef(handle);
  useEffect(() => {
    latest.current = handle;
  });
  useEffect(() => {
    const subscription = addListener(event => {
      if (event.managerId === managerId) {
        latest.current(event);
      }
    });
    return () => subscription.remove();
  }, [managerId]);
}

/** A new value, or a function of the current one. `T` itself is never a function here. */
export type ManagerStateUpdate<T> = T | ((current: T) => T);

/**
 * State that describes the session's manager, as a status card shows it. It
 * starts over at `initial` when the session's `managerId` changes, and when
 * that manager is opened or closed here (`session.tsx` records or forgets
 * its network), so a card never shows another manager's sync or one that
 * was closed. A value set for an earlier manager, by a read or an event that
 * ends after the change, is dropped.
 */
export function useManagerState<T>(
  initial: T,
): [T, (next: ManagerStateUpdate<T>) => void] {
  const { managerId, managerStoreNames } = useSession();
  const scope = `${managerId}\n${managerStoreNames[managerId] ?? ''}`;
  const [start] = useState(initial);
  const [state, setState] = useState({ scope, value: start });
  if (state.scope !== scope) {
    // Adjusted while rendering, so no frame shows the earlier manager's value.
    setState({ scope, value: start });
  }
  const set = useCallback(
    (next: ManagerStateUpdate<T>) =>
      setState(current =>
        current.scope !== scope
          ? current
          : {
              scope,
              value:
                typeof next === 'function'
                  ? (next as (value: T) => T)(current.value)
                  : next,
            },
      ),
    [scope],
  );
  return [state.scope === scope ? state.value : start, set];
}

/** A fraction from 0 to 1 as a percentage with one decimal. */
export function percent(fraction: number): string {
  return `${(fraction * 100).toFixed(1)}%`;
}

/** `current/target (percent)` of one part of the SPV sync, or `-` before it reports. */
export function heights(progress: SpvSubProgress | null | undefined): string {
  if (progress === null || progress === undefined) {
    return '-';
  }
  return `${progress.currentHeight.toLocaleString('en-US')}/${progress.targetHeight.toLocaleString('en-US')} (${percent(progress.percentage)}, ${progress.state})`;
}

/**
 * Seconds since the Unix epoch, as a decimal string, relative to now: `never`
 * for `"0"` (no pass yet), `-` when not known.
 */
export function ago(
  unixSeconds: string | null | undefined,
  nowMs: number = Date.now(),
): string {
  if (unixSeconds === undefined || unixSeconds === null) {
    return '-';
  }
  if (unixSeconds === '0') {
    return 'never';
  }
  const seconds = Math.max(0, Math.round(nowMs / 1000 - Number(unixSeconds)));
  if (seconds < 60) {
    return `${seconds} s ago`;
  }
  if (seconds < 3600) {
    return `${Math.floor(seconds / 60)} min ago`;
  }
  if (seconds < 86400) {
    return `${Math.floor(seconds / 3600)} h ago`;
  }
  return `${Math.floor(seconds / 86400)} d ago`;
}

/**
 * The bytes of `hex` in the other order: a proTxHash in the wire order the
 * package gives it becomes the display (explorer) order, which is also a
 * masternode's identity id. Txids already come in display order.
 */
export function reversedHex(hex: string): string {
  return (hex.match(/../g) ?? []).reverse().join('');
}

/** The first 8 hex characters of an id, for compact rows. */
export function shortId(hex: string): string {
  return hex.length > 8 ? `${hex.slice(0, 8)}…` : hex;
}

/** One `label: value` line of a status card; `testID` on the value. */
export function StatusRow({
  testID,
  label,
  value,
}: {
  testID: string;
  label: string;
  value: string;
}) {
  const palette = usePalette();
  return (
    <View style={styles.row}>
      <Text style={[styles.label, { color: palette.muted }]}>{label}</Text>
      <IdText testID={testID} style={[styles.value, { color: palette.text }]}>
        {value}
      </IdText>
    </View>
  );
}

const styles = StyleSheet.create({
  row: {
    flexDirection: 'row',
    marginTop: 4,
  },
  label: {
    width: 130,
    fontSize: 13,
  },
  value: {
    flex: 1,
    fontFamily: monospace,
    fontSize: 13,
  },
});
