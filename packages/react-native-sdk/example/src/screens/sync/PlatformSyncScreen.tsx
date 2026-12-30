/**
 * Platform address (balance) sync, as the Platform section of the reference
 * apps' Sync tab shows it: its state, the last pass and each wallet's
 * result, Sync now, the recurring sync, and the reset.
 *
 * The status card is fed by the `platformAddressSyncWalletResult` and
 * `platformAddressSyncCompleted` events and by the results of the reads
 * below, for the session's manager only (it starts over when that manager
 * changes or is closed here). It lists the wallets of the last pass that
 * ended: a pass's wallet results are collected by its pass id while it runs
 * and replace the list when it completes, so a wallet missing from a later
 * pass (removed meanwhile) and its error are no longer shown.
 *
 * The Platform balance and the active address count, read by their own
 * button, are added up as the reference apps add them: over the stored
 * Platform addresses of every wallet loaded in the manager.
 */
import React, { useEffect, useRef } from 'react';
import {
  isPlatformAddressSyncing,
  isPlatformAddressSyncRunning,
  lastPlatformAddressSyncEvent,
  lastPlatformAddressSyncUnixSeconds,
  listWalletIdsAtomic,
  platformAddresses,
  resetPlatformAddressSyncState,
  startPlatformAddressSync,
  stopPlatformAddressSync,
  syncPlatformAddressNow,
} from '@dashevo/react-native-sdk';
import type {
  DashSdkEvent,
  PlatformAddressRow,
  PlatformAddressSyncEvent,
  PlatformAddressWalletSyncResult,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Section } from '../../components/fields';
import { useSession } from '../../session';
import { postQuantumSearches } from '../addresses/postQuantumSearches';
import { creditsAsDash } from '../names/Rows';
import { Flow, rowsOf } from '../wallet/parts';
import { PlatformAddressStreamingSection } from './PlatformAddressStreaming';
import {
  ago,
  shortId,
  StatusRow,
  useManagerEvents,
  useManagerState,
} from './syncShared';

type WalletResults = Readonly<Record<string, PlatformAddressWalletSyncResult>>;

/** The wallets of the last pass that ended (`shown`) and of each pass running, by pass id (`pending`). */
interface Passes {
  shown: WalletResults;
  pending: Readonly<Record<string, WalletResults>>;
}

/** The Platform address events this screen reads. */
type PlatformEvent = Extract<
  DashSdkEvent,
  { type: 'platformAddressSyncWalletResult' | 'platformAddressSyncCompleted' }
>;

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

/** What the stored Platform addresses hold: their credits, and how many hold any. */
export interface PlatformHoldings {
  credits: string;
  activeAddresses: number;
}

export function platformHoldings(
  rows: readonly PlatformAddressRow[],
): PlatformHoldings {
  return {
    credits: rows
      .reduce((sum, row) => sum + BigInt(row.balance), 0n)
      .toString(),
    activeAddresses: rows.filter(row => BigInt(row.balance) > 0n).length,
  };
}

export function PlatformSyncScreen() {
  const { managerId } = useSession();
  const [syncing, setSyncing] = useManagerState<boolean | undefined>(undefined);
  const [running, setRunning] = useManagerState<boolean | undefined>(undefined);
  const [lastSeconds, setLastSeconds] = useManagerState<string | undefined>(
    undefined,
  );
  const [passes, setPasses] = useManagerState<Passes>(NO_PASSES);
  const [holdings, setHoldings] = useManagerState<PlatformHoldings | null>(
    null,
  );
  // The reset stops the recurring sync, and every event of a pass that
  // began before it describes the state before the reset. The events carry
  // their pass's id, which Rust numbers from 1 in the order the passes start
  // and never reuses, and Sync now resolves its pass's id. So after a reset the
  // events are held until a Sync now asked for after it resolves its id N:
  // the held passes from N on are shown, the earlier ones dropped, as is
  // every later event below N. Starting the recurring sync instead ends the
  // wait at the highest id seen when it is pressed: an event already in
  // describes a pass that began before it.
  const dropBelow = useRef(0n);
  const held = useRef<PlatformEvent[] | null>(null);
  const highestSeen = useRef(0n);
  // Counts the Clears, so a Sync now pressed before one does not end the wait.
  const clears = useRef(0);
  useEffect(() => {
    dropBelow.current = 0n;
    held.current = null;
    highestSeen.current = 0n;
    clears.current += 1;
  }, [managerId]);

  const apply = (event: PlatformEvent) => {
    const { passId } = event;
    if (event.type === 'platformAddressSyncWalletResult') {
      const { walletId } = event;
      setPasses(current => ({
        shown: current.shown,
        pending: {
          ...current.pending,
          [passId]: {
            ...current.pending[passId],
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
        },
      }));
    } else {
      setPasses(current => {
        const { [passId]: done = {}, ...rest } = current.pending;
        return { shown: done, pending: rest };
      });
      setLastSeconds(event.syncUnixSeconds);
      setSyncing(false);
    }
  };

  /** From now on, show the passes from [boundary] on: the held ones and later ones. */
  const endWait = (boundary: bigint) => {
    dropBelow.current = boundary;
    const events = held.current ?? [];
    held.current = null;
    events.filter(event => BigInt(event.passId) >= boundary).forEach(apply);
  };

  useManagerEvents(managerId, event => {
    if (
      event.type !== 'platformAddressSyncWalletResult' &&
      event.type !== 'platformAddressSyncCompleted'
    ) {
      return;
    }
    const passId = BigInt(event.passId);
    if (passId > highestSeen.current) {
      highestSeen.current = passId;
    }
    if (held.current !== null) {
      held.current.push(event);
    } else if (passId >= dropBelow.current) {
      apply(event);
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
        note="From the Platform address sync events of this manager and the reads below. The balance and the active addresses are those of every loaded wallet as last stored, without post-quantum addresses (Wallets > Platform addresses); read them again after a pass."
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
        <StatusRow
          testID="syncPlatform-balance"
          label="Platform balance"
          value={
            holdings === null
              ? '-'
              : `${holdings.credits} credits (${creditsAsDash(
                  holdings.credits,
                )})`
          }
        />
        <StatusRow
          testID="syncPlatform-activeAddresses"
          label="Active addresses"
          value={holdings === null ? '-' : String(holdings.activeAddresses)}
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
        <Flow
          name="syncPlatform-holdings"
          title="Read the balance"
          run={async () => {
            const wallets = rowsOf<string>(
              await listWalletIdsAtomic(managerId),
            );
            const rows = await Promise.all(
              wallets.map(walletId => platformAddresses(managerId, walletId)),
            );
            const found = platformHoldings(
              rows.flatMap(list => rowsOf<PlatformAddressRow>(list)),
            );
            setHoldings(found);
            return found;
          }}
        />
      </Section>

      <Action
        call="syncPlatformAddressNow"
        note="Uses managerId. One pass over every wallet; resolves its pass id when it ends."
        run={() => {
          const clearsAtPress = clears.current;
          setSyncing(true);
          return syncPlatformAddressNow(managerId)
            .then(passId => {
              // "0": no pass ran (one was already in flight), so no boundary.
              if (
                passId !== '0' &&
                held.current !== null &&
                clearsAtPress === clears.current
              ) {
                endWait(BigInt(passId));
              }
              return passId;
            })
            .finally(() => setSyncing(false));
        }}
      />

      <Action
        call="resetPlatformAddressSyncState"
        note="Uses managerId. Stops the recurring sync and drops what it holds in memory, so the next pass starts over. Stored balance rows are not changed. Ends the searches for post-quantum addresses, also when the reset fails: search again afterwards."
        run={() => {
          postQuantumSearches.syncStateReset(managerId);
          return resetPlatformAddressSyncState(managerId);
        }}
        onSuccess={() => {
          clears.current += 1;
          held.current = [];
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
          if (held.current !== null) {
            endWait(highestSeen.current + 1n);
          }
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
        note="Uses managerId."
        run={() => lastPlatformAddressSyncEvent(managerId)}
        onSuccess={showPass}
      />

      <PlatformAddressStreamingSection />
    </>
  );
}
