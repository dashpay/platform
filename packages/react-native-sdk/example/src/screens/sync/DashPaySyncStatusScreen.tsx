/**
 * DashPay sync status, as the DashPay section of the reference apps' Sync
 * tab shows it: whether a pass runs, the last sync and whether the recurring
 * sync runs. Sync now, start, stop and the interval are the calls of the
 * DashPay tab's Profiles screen, which the link below opens here.
 *
 * The status card is fed by the `dashPaySyncing` events and by the results of
 * the reads below, for the session's manager only (it starts over when that
 * manager changes or is closed here).
 */
import React from 'react';
import {
  dashPayLastSyncUnixSeconds,
  isDashPaySyncing,
  isDashPaySyncRunning,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Button, Section } from '../../components/fields';
import { useNavigation } from '../../navigation/Navigator';
import { useSession } from '../../session';
import { ago, StatusRow, useManagerEvents, useManagerState } from './syncShared';

export function DashPaySyncStatusScreen() {
  const { managerId } = useSession();
  const { push } = useNavigation();
  const [syncing, setSyncing] = useManagerState<boolean | undefined>(undefined);
  const [running, setRunning] = useManagerState<boolean | undefined>(undefined);
  const [lastSeconds, setLastSeconds] = useManagerState<string | undefined>(undefined);

  useManagerEvents(managerId, event => {
    if (event.type === 'dashPaySyncing') {
      setSyncing(event.syncing);
    }
  });

  return (
    <>
      <Section
        title="DashPay sync status"
        testID="syncDashPay-status"
        note="From the dashPaySyncing events of this manager and the reads below."
      >
        <StatusRow
          testID="syncDashPay-state"
          label="State"
          value={syncing === undefined ? '-' : syncing ? 'Syncing…' : 'Idle'}
        />
        <StatusRow testID="syncDashPay-lastSync" label="Last sync" value={ago(lastSeconds)} />
        <StatusRow
          testID="syncDashPay-running"
          label="Recurring sync"
          value={running === undefined ? '-' : running ? 'Recurring' : 'Stopped'}
        />
        <Button
          testID="syncDashPay-open-profiles-button"
          title="Sync now, start, stop: open Profiles and DashPay sync"
          onPress={() => push('profiles')}
        />
      </Section>

      <Action
        call="isDashPaySyncRunning"
        note="Uses managerId."
        run={() => isDashPaySyncRunning(managerId)}
        onSuccess={setRunning}
      />

      <Action
        call="isDashPaySyncing"
        note="Uses managerId."
        run={() => isDashPaySyncing(managerId)}
        onSuccess={setSyncing}
      />

      <Action
        call="dashPayLastSyncUnixSeconds"
        note="Uses managerId."
        run={() => dashPayLastSyncUnixSeconds(managerId)}
        onSuccess={setLastSeconds}
      />
    </>
  );
}
