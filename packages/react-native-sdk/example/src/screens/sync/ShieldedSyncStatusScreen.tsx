/**
 * Shielded sync status, as the Shielded section of the reference apps' Sync
 * tab shows it: whether a pass runs, the last sync, the notes downloaded and
 * the commitment tree progress of the running pass, and Clear. Binding, Sync
 * now, start and stop are the calls of the Wallets tab's Shielded pool
 * screen, which the link below opens here.
 *
 * The status card is fed by the shielded sync events (`shieldedSyncProgress`,
 * `shieldedTreeProgress`, `shieldedSyncCompleted`) and by the results of the
 * reads below, for the session's manager only (it starts over when that
 * manager changes or is closed here).
 */
import React from 'react';
import {
  clearShielded,
  isShieldedSyncing,
  isShieldedSyncRunning,
  lastShieldedSyncUnixSeconds,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Button, Section } from '../../components/fields';
import { useNavigation } from '../../navigation/Navigator';
import { useSession } from '../../session';
import { ago, StatusRow, useManagerEvents, useManagerState } from './syncShared';

interface PassProgress {
  scanned?: string;
  blockHeight?: string;
  committed?: string;
  total?: string;
}

/** `committed / total leaves`, `committed leaves` when the total is not known (`"0"`), `-` before any. */
export function treeProgress({ committed, total }: PassProgress): string {
  if (committed === undefined) {
    return '-';
  }
  return total === undefined || total === '0'
    ? `${committed} leaves`
    : `${committed} / ${total} leaves`;
}

export function ShieldedSyncStatusScreen() {
  const { managerId } = useSession();
  const { push } = useNavigation();
  const [syncing, setSyncing] = useManagerState<boolean | undefined>(undefined);
  const [running, setRunning] = useManagerState<boolean | undefined>(undefined);
  const [lastSeconds, setLastSeconds] = useManagerState<string | undefined>(undefined);
  const [pass, setPass] = useManagerState<PassProgress>({});

  useManagerEvents(managerId, event => {
    if (event.type === 'shieldedSyncProgress') {
      setSyncing(true);
      setPass(current => ({ ...current, scanned: event.scanned, blockHeight: event.blockHeight }));
    } else if (event.type === 'shieldedTreeProgress') {
      setSyncing(true);
      setPass(current => ({ ...current, committed: event.committed, total: event.total }));
    } else if (event.type === 'shieldedSyncCompleted') {
      setSyncing(false);
      setLastSeconds(event.syncUnixSeconds);
      setPass({});
    }
  });

  return (
    <>
      <Section
        title="Shielded sync status"
        testID="syncShielded-status"
        note="From the shielded sync events of this manager and the reads below."
      >
        <StatusRow
          testID="syncShielded-state"
          label="State"
          value={syncing === undefined ? '-' : syncing ? 'Syncing…' : 'Idle'}
        />
        <StatusRow testID="syncShielded-lastSync" label="Last sync" value={ago(lastSeconds)} />
        <StatusRow
          testID="syncShielded-running"
          label="Recurring sync"
          value={running === undefined ? '-' : running ? 'Running' : 'Stopped'}
        />
        <StatusRow
          testID="syncShielded-scanned"
          label="Notes downloaded"
          value={pass.scanned === undefined ? '-' : `${pass.scanned} (chain height ${pass.blockHeight ?? '-'})`}
        />
        <StatusRow testID="syncShielded-tree" label="Tree" value={treeProgress(pass)} />
        <Button
          testID="syncShielded-open-shielded-button"
          title="Bind, sync now, start, stop: open Shielded pool"
          onPress={() => push('shielded')}
        />
      </Section>

      <Action
        call="isShieldedSyncRunning"
        note="Uses managerId."
        run={() => isShieldedSyncRunning(managerId)}
        onSuccess={setRunning}
      />

      <Action
        call="isShieldedSyncing"
        note="Uses managerId."
        run={() => isShieldedSyncing(managerId)}
        onSuccess={setSyncing}
      />

      <Action
        call="lastShieldedSyncUnixSeconds"
        note="Uses managerId. iOS only: Android rejects it; the shieldedSyncCompleted event carries the same time."
        run={() => lastShieldedSyncUnixSeconds(managerId)}
        onSuccess={setLastSeconds}
      />

      <Action
        call="clearShielded"
        note="Uses managerId. The reference apps' Clear: resets every wallet's shielded state so bind and sync rebuild it. Refused while a shielded operation runs; on iOS stop the shielded sync first (Shielded pool screen), as SwiftExampleApp does. Stored rows are not removed."
        run={() => clearShielded(managerId)}
        onSuccess={() => {
          setPass({});
          setRunning(false);
        }}
      />
    </>
  );
}
