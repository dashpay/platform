/**
 * The global sync indicator, as both reference apps show it over every tab:
 * while the session manager's SPV sync is connecting or syncing, the phase
 * and a thin bar of its overall progress. Fed by the `spvProgress` events
 * alone; it calls nothing, and shows nothing until SPV sends progress (see
 * `sync.ts` for when a manager's events start). What it shows belongs to the
 * session's manager: it goes when that manager changes or is closed here.
 *
 * testIDs: `sync-indicator` (shown only while syncing), `sync-indicator-title`
 * and `sync-indicator-percent`.
 */
import React from 'react';
import { StyleSheet, View } from 'react-native';
import type { SpvSyncState } from '@dashevo/react-native-sdk';
import { useSession } from '../../session';
import { usePalette } from '../../theme';
import { percent, useManagerEvents, useManagerState } from './syncShared';
import { IdText } from '../../components/identified';

/** The phase title SwiftExampleApp shows. */
export function phaseTitle(state: SpvSyncState): string {
  switch (state) {
    case 'waitingForConnections':
      return 'Waiting for connection';
    case 'waitForEvents':
      return 'Waiting for events';
    case 'syncing':
      return 'Syncing';
    case 'synced':
      return 'Synced';
    default:
      return 'Error during sync';
  }
}

/** Whether the indicator shows: while connecting or syncing, as in both reference apps. */
export function indicatorShown(state: SpvSyncState | null): boolean {
  return state === 'syncing' || state === 'waitingForConnections';
}

export function SyncIndicator() {
  const { managerId } = useSession();
  const palette = usePalette();
  const [progress, setProgress] = useManagerState<{ state: SpvSyncState; fraction: number } | null>(null);

  useManagerEvents(managerId, event => {
    if (event.type === 'spvProgress') {
      setProgress({ state: event.overallState, fraction: event.overallPercentage });
    }
  });

  if (progress === null || !indicatorShown(progress.state)) {
    return null;
  }
  const { state, fraction } = progress;
  const width = `${Math.min(Math.max(fraction, 0), 1) * 100}%` as const;
  return (
    <View testID="sync-indicator" style={[styles.bar, { backgroundColor: palette.surface, borderColor: palette.border }]}>
      <View style={styles.row}>
        <IdText testID="sync-indicator-title" style={[styles.title, { color: palette.text }]}>
          {phaseTitle(state)}
        </IdText>
        <IdText testID="sync-indicator-percent" style={{ color: palette.muted }}>
          {percent(fraction)}
        </IdText>
      </View>
      <View style={[styles.track, { backgroundColor: palette.code }]}>
        <View style={[styles.fill, { width, backgroundColor: palette.accent }]} />
      </View>
    </View>
  );
}

const styles = StyleSheet.create({
  bar: {
    borderBottomWidth: StyleSheet.hairlineWidth,
    paddingHorizontal: 12,
    paddingTop: 4,
  },
  row: {
    flexDirection: 'row',
    justifyContent: 'space-between',
  },
  title: {
    fontSize: 12,
  },
  track: {
    height: 2,
    marginTop: 4,
  },
  fill: {
    height: 2,
  },
});
