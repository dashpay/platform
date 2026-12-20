/**
 * Platform address (balance) sync, as the Platform section of the reference
 * apps' Sync tab shows it: its state, the last pass and each wallet's
 * result, Sync now, the recurring sync, and Clear (the reset).
 *
 * The status card is fed by the `platformAddressSyncWalletResult` and
 * `platformAddressSyncCompleted` events and by the results of the reads
 * below, for the session's manager only (it starts over when that manager
 * changes or is closed here). It lists the wallets of the last pass that
 * ended: a pass's wallet results are collected while it runs and replace the
 * list when it completes, so a wallet missing from a later pass (removed
 * meanwhile) and its error are no longer shown. The Platform balance and
 * active address count the reference apps show here come from the Platform
 * address calls, which are not part of the sync area.
 */
import React, { useEffect, useRef } from 'react';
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
import {
  ago,
  shortId,
  StatusRow,
  useManagerEvents,
  useManagerState,
} from './syncShared';

type WalletResults = Readonly<Record<string, PlatformAddressWalletSyncResult>>;

/** The wallets of the last pass that ended (`shown`) and of the one running (`pending`). */
interface Passes {
  shown: WalletResults;
  pending: WalletResults;
}

const NO_PASSES: Passes = { shown: {}, pending: {} };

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
  if (
    results.length > 0 ||
    (lastSeconds !== undefined && lastSeconds !== '0')
  ) {
    return 'Synced';
  }
  return lastSeconds === undefined ? '-' : 'Not synced yet';
}

export function PlatformSyncScreen() {
  const { managerId } = useSession();
  const [syncing, setSyncing] = useManagerState<boolean | undefined>(undefined);
  const [running, setRunning] = useManagerState<boolean | undefined>(undefined);
  const [lastSeconds, setLastSeconds] = useManagerState<string | undefined>(
    undefined,
  );
  const [passes, setPasses] = useManagerState<Passes>(NO_PASSES);
  // Set by Clear, which stops the recurring sync: a pass that ends after it
  // started before it, so its wallet results and completion describe the
  // state before the reset and are dropped, with its completion time.
  // - `untilCompletion`: a pass was known to run at Clear (a Sync now of
  //   this screen in flight, or results of it already in): dropped up to its
  //   completion, even when a new pass is asked for before it ends.
  // - `untilNewPass`: none was known (a recurring pass that sent nothing yet
  //   may still run): dropped until a new pass is asked for here.
  // Events carry no pass id, so a recurring pass that had sent nothing at
  // Clear and ends after an immediate Sync now is not told apart.
  const dropRunningPass = useRef<'none' | 'untilCompletion' | 'untilNewPass'>(
    'none',
  );
  useEffect(() => {
    dropRunningPass.current = 'none';
  }, [managerId]);
  const newPassAsked = () => {
    if (dropRunningPass.current === 'untilNewPass') {
      dropRunningPass.current = 'none';
    }
  };

  useManagerEvents(managerId, event => {
    if (event.type === 'platformAddressSyncWalletResult') {
      if (dropRunningPass.current !== 'none') {
        return;
      }
      const { walletId } = event;
      setPasses(current => ({
        shown: current.shown,
        pending: {
          ...current.pending,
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
        },
      }));
    } else if (event.type === 'platformAddressSyncCompleted') {
      if (dropRunningPass.current !== 'none') {
        if (dropRunningPass.current === 'untilCompletion') {
          dropRunningPass.current = 'none';
        }
        setPasses(current => ({ shown: current.shown, pending: {} }));
        return;
      }
      setPasses(current => ({ shown: current.pending, pending: {} }));
      setLastSeconds(event.syncUnixSeconds);
      setSyncing(false);
    }
  });

  const showPass = (pass: PlatformAddressSyncEvent | null) => {
    setPasses(current => ({
      shown: Object.fromEntries(
        (pass?.walletResults ?? []).map(result => [result.walletId, result]),
      ),
      pending: current.pending,
    }));
    setLastSeconds(pass?.syncUnixSeconds ?? '0');
  };

  const walletResults = Object.values(passes.shown);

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
        <StatusRow
          testID="syncPlatform-lastSync"
          label="Last sync"
          value={ago(lastSeconds)}
        />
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
          newPassAsked();
          setSyncing(true);
          return syncPlatformAddressNow(managerId).finally(() =>
            setSyncing(false),
          );
        }}
      />

      <Action
        call="resetPlatformAddressSyncState"
        note="Uses managerId. The reference apps' Clear: stops the recurring sync and drops what it holds in memory, so the next pass starts over. Stored balance rows are not changed."
        run={() => resetPlatformAddressSyncState(managerId)}
        onSuccess={() => {
          dropRunningPass.current =
            syncing === true || Object.keys(passes.pending).length > 0
              ? 'untilCompletion'
              : 'untilNewPass';
          setSyncing(false);
          setPasses(NO_PASSES);
          setLastSeconds('0');
          setRunning(false);
        }}
      />

      <Action
        call="startPlatformAddressSync"
        note="Uses managerId. The recurring sync, with the SDK's interval; the reference apps start it at launch."
        run={() => {
          newPassAsked();
          return startPlatformAddressSync(managerId);
        }}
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
