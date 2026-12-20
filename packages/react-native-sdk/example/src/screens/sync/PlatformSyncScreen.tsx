/**
 * Platform address (balance) sync, as the Platform section of the reference
 * apps' Sync tab shows it: its state, the last pass and each wallet's
 * result, Sync now, the recurring sync, and Clear (the reset).
 *
 * The status card is fed by the `platformAddressSyncWalletResult` and
 * `platformAddressSyncCompleted` events and by the results of the reads
 * below. The Platform balance and active address count the reference apps
 * show here come from the Platform address calls, which are not part of the
 * sync area.
 */
import React, { useState } from 'react';
import {
  isPlatformAddressSyncing,
  isPlatformAddressSyncRunning,
  lastPlatformAddressSyncEvent,
  lastPlatformAddressSyncUnixSeconds,
  resetPlatformAddressSyncState,
  startPlatformAddressSync,
  stopPlatformAddressSync,
  syncPlatformAddressNow,
} from '@dashevo/react-native-sdk';
import type {
  PlatformAddressSyncEvent,
  PlatformAddressWalletSyncResult,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Section } from '../../components/fields';
import { useSession } from '../../session';
import { ago, shortId, StatusRow, useManagerEvents } from './syncShared';

/**
 * The state the reference apps show: syncing while a pass runs, an error
 * when a wallet of the last pass failed, synced after a pass, not synced
 * before one.
 */
export function platformSyncState(
  syncing: boolean | undefined,
  results: readonly PlatformAddressWalletSyncResult[],
  lastSeconds: string | undefined,
): string {
  if (syncing === true) {
    return 'Syncing…';
  }
  const failed = results.find(result => !result.success);
  if (failed !== undefined) {
    return `Error: ${failed.errorMessage ?? 'platform address sync failed'}`;
  }
  if (results.length > 0 || (lastSeconds !== undefined && lastSeconds !== '0')) {
    return 'Synced';
  }
  return lastSeconds === undefined ? '-' : 'Not synced yet';
}

export function PlatformSyncScreen() {
  const { managerId } = useSession();
  const [syncing, setSyncing] = useState<boolean | undefined>(undefined);
  const [running, setRunning] = useState<boolean | undefined>(undefined);
  const [lastSeconds, setLastSeconds] = useState<string | undefined>(undefined);
  const [results, setResults] = useState<Record<string, PlatformAddressWalletSyncResult>>({});

  useManagerEvents(managerId, event => {
    if (event.type === 'platformAddressSyncWalletResult') {
      const { walletId } = event;
      setResults(current => ({
        ...current,
        [walletId]: {
          walletId,
          success: event.success,
          foundCount: event.foundCount,
          absentCount: event.absentCount,
          checkpointHeight: event.checkpointHeight,
          newSyncHeight: event.newSyncHeight,
          newSyncTimestamp: event.newSyncTimestamp,
          lastKnownRecentBlock: event.lastKnownRecentBlock,
          errorMessage: event.errorMessage,
        },
      }));
    } else if (event.type === 'platformAddressSyncCompleted') {
      setLastSeconds(event.syncUnixSeconds);
      setSyncing(false);
    }
  });

  const showPass = (pass: PlatformAddressSyncEvent | null) => {
    setResults(Object.fromEntries((pass?.walletResults ?? []).map(result => [result.walletId, result])));
    setLastSeconds(pass?.syncUnixSeconds ?? '0');
  };

  const walletResults = Object.values(results);

  return (
    <>
      <Section
        title="Platform sync status"
        testID="syncPlatform-status"
        note="From the Platform address sync events of this manager and the reads below. Balances: the Platform address screens."
      >
        <StatusRow
          testID="syncPlatform-state"
          label="State"
          value={platformSyncState(syncing, walletResults, lastSeconds)}
        />
        <StatusRow testID="syncPlatform-lastSync" label="Last sync" value={ago(lastSeconds)} />
        <StatusRow
          testID="syncPlatform-running"
          label="Recurring sync"
          value={running === undefined ? '-' : running ? 'Running' : 'Stopped'}
        />
        {walletResults.map(result => (
          <StatusRow
            key={result.walletId}
            testID={`syncPlatform-wallet-${result.walletId}`}
            label={`Wallet ${shortId(result.walletId)}`}
            value={
              `height ${result.newSyncHeight}, checkpoint ${result.checkpointHeight}, ` +
              `last recent block ${result.lastKnownRecentBlock}, ` +
              `${result.foundCount} found, ${result.absentCount} absent` +
              (result.success ? '' : `, failed: ${result.errorMessage ?? ''}`)
            }
          />
        ))}
      </Section>

      <Action
        call="syncPlatformAddressNow"
        note="Uses managerId. One pass over every wallet; resolves when it ends."
        run={() => {
          setSyncing(true);
          return syncPlatformAddressNow(managerId).finally(() => setSyncing(false));
        }}
      />

      <Action
        call="resetPlatformAddressSyncState"
        note="Uses managerId. The reference apps' Clear: stops the recurring sync and drops what it holds in memory, so the next pass starts over. Stored balance rows are not changed."
        run={() => resetPlatformAddressSyncState(managerId)}
        onSuccess={() => {
          setResults({});
          setLastSeconds('0');
          setRunning(false);
        }}
      />

      <Action
        call="startPlatformAddressSync"
        note="Uses managerId. The recurring sync, with the SDK's interval; the reference apps start it at launch."
        run={() => startPlatformAddressSync(managerId)}
        onSuccess={() => setRunning(true)}
      />

      <Action
        call="stopPlatformAddressSync"
        note="Uses managerId."
        run={() => stopPlatformAddressSync(managerId)}
        onSuccess={() => setRunning(false)}
      />

      <Action
        call="isPlatformAddressSyncRunning"
        note="Uses managerId."
        run={() => isPlatformAddressSyncRunning(managerId)}
        onSuccess={setRunning}
      />

      <Action
        call="isPlatformAddressSyncing"
        note="Uses managerId."
        run={() => isPlatformAddressSyncing(managerId)}
        onSuccess={setSyncing}
      />

      <Action
        call="lastPlatformAddressSyncUnixSeconds"
        note="Uses managerId."
        run={() => lastPlatformAddressSyncUnixSeconds(managerId)}
        onSuccess={setLastSeconds}
      />

      <Action
        call="lastPlatformAddressSyncEvent"
        note="Uses managerId. iOS only: Android rejects it, as the Kotlin SDK keeps no last pass."
        run={() => lastPlatformAddressSyncEvent(managerId)}
        onSuccess={showPass}
      />
    </>
  );
}
