/**
 * Stream platform addresses: the app's choice of whether its managers
 * stream the wallets' platform addresses (`setStreamPlatformAddresses`), and
 * what the session manager's state transition watch reports, as the
 * reference apps show it under Platform sync (`PlatformAddressStreamingSection.swift`,
 * the Kotlin app's Sync status screen). Rust decides what the watch streams
 * and when it runs.
 *
 * The choice is this app's setting, off by default. Like the app's other
 * settings it is kept in memory for the app's lifetime (the app stores
 * nothing on the device), so a relaunch or a JavaScript reload starts with
 * it off, as Rust starts every manager. While it is on,
 * {@link StreamPlatformAddressesApplier} sets it on each manager
 * `openManager` opens, as the reference apps set it on each manager they
 * create; `setStreamPlatformAddresses-button` sets it on the session's
 * manager now. Nothing is sent while it is off.
 *
 * testIDs: the four calls' (`setStreamPlatformAddresses-enabled-<false|true>`
 * is the choice), `syncPlatform-watchRunning`, `syncPlatform-watchStreaming`,
 * `syncPlatform-streamsPlatformAddresses` and `syncPlatform-streamAtOpen`.
 */
import React, { useEffect, useRef, useSyncExternalStore } from 'react';
import {
  isStateTransitionWatchRunning,
  isStateTransitionWatchStreaming,
  setStreamPlatformAddresses,
  streamsPlatformAddresses,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { ChoiceField, Section } from '../../components/fields';
import { errorToJson, toJsonText } from '../../format';
import { useSession } from '../../session';
import { shortId, StatusRow, useManagerState } from './syncShared';

/** The privacy note of `setStreamPlatformAddresses`, shown with the choice, as the reference apps show it. */
export const STREAM_PRIVACY_NOTE =
  'Off by default. When on, the wallet names every platform address it has derived, used or not, in one request to each node it streams from, for as long as the stream runs, so those nodes learn which addresses belong together. Platform address sync on its own reads balances in chunks of the address tree that hide each address among others, and names an address only when it spends from it. A failed transition is never streamed, though it can still change a balance; the backstop sync shows it later. Turn this on only where faster balance updates are worth that.';

type Listener = () => void;

interface StreamState {
  /** The app's choice. */
  enabled: boolean;
  /** What setting it on the last manager opened gave, or `null` before any. */
  atOpen: string | null;
}

let state: StreamState = { enabled: false, atOpen: null };
const listeners = new Set<Listener>();

function publish(next: StreamState): void {
  state = next;
  listeners.forEach(listener => listener());
}

function subscribe(listener: Listener): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

function useStreamState(): StreamState {
  return useSyncExternalStore(subscribe, () => state);
}

/** Sets the app's choice; it is set on managers opened from now on. */
export function setStreamPreference(enabled: boolean): void {
  publish({ ...state, enabled });
}

/** Back to off, with nothing set at an open: what a relaunch does. For tests. */
export function resetStreamPreference(): void {
  publish({ enabled: false, atOpen: null });
}

/**
 * Sets the choice on each manager the session records as opened, once,
 * while the choice is on. Mounted once, beside the app's other always-shown
 * parts; renders nothing.
 */
export function StreamPlatformAddressesApplier(): null {
  const { managerNetworks } = useSession();
  const { enabled } = useStreamState();
  const seen = useRef(new Set<string>());
  useEffect(() => {
    for (const managerId of Object.keys(managerNetworks)) {
      if (seen.current.has(managerId)) {
        continue;
      }
      seen.current.add(managerId);
      if (!enabled) {
        continue;
      }
      setStreamPlatformAddresses(managerId, true).then(
        () => publish({ ...state, atOpen: `on for ${shortId(managerId)}` }),
        failure =>
          publish({
            ...state,
            atOpen: `failed for ${shortId(managerId)}: ${toJsonText(
              errorToJson(failure),
            )}`,
          }),
      );
    }
  }, [managerNetworks, enabled]);
  return null;
}

function yesNo(value: boolean | undefined): string {
  if (value === undefined) {
    return '-';
  }
  return value ? 'Yes' : 'No';
}

/** The section on the Platform sync screen. */
export function PlatformAddressStreamingSection() {
  const { managerId } = useSession();
  const { enabled, atOpen } = useStreamState();
  const [running, setRunning] = useManagerState<boolean | undefined>(undefined);
  const [streaming, setStreaming] = useManagerState<boolean | undefined>(
    undefined,
  );
  const [streams, setStreams] = useManagerState<boolean | undefined>(undefined);

  return (
    <>
      <Section
        title="Platform address streaming"
        testID="syncPlatform-streaming"
        note="The session manager's state transition watch: the event subscription that wakes the Platform address and DashPay syncs, whose timers are then only a backstop. From the reads below."
      >
        <StatusRow
          testID="syncPlatform-watchRunning"
          label="Watch running"
          value={yesNo(running)}
        />
        <StatusRow
          testID="syncPlatform-watchStreaming"
          label="Streaming"
          value={yesNo(streaming)}
        />
        <StatusRow
          testID="syncPlatform-streamsPlatformAddresses"
          label="Streams addresses"
          value={yesNo(streams)}
        />
        <StatusRow
          testID="syncPlatform-streamAtOpen"
          label="Set at open"
          value={atOpen ?? '-'}
        />
      </Section>

      <Action
        call="setStreamPlatformAddresses"
        note={`Uses managerId. The choice below is this app's setting, set on each manager openManager opens while it is on; this button sets it on the session's manager now. ${STREAM_PRIVACY_NOTE}`}
        run={() => setStreamPlatformAddresses(managerId, enabled)}
        onSuccess={() => setStreams(enabled)}
      >
        <ChoiceField
          testID="setStreamPlatformAddresses-enabled"
          label="Stream platform addresses"
          options={['false', 'true'] as const}
          value={enabled ? 'true' : 'false'}
          onChange={option => setStreamPreference(option === 'true')}
        />
      </Action>

      <Action
        call="streamsPlatformAddresses"
        note="Uses managerId. Whether the manager streams the wallets' platform addresses."
        run={() => streamsPlatformAddresses(managerId)}
        onSuccess={setStreams}
      />

      <Action
        call="isStateTransitionWatchRunning"
        note="Uses managerId. Whether the watch's thread runs: the Platform address and DashPay syncs start it with their loops."
        run={() => isStateTransitionWatchRunning(managerId)}
        onSuccess={setRunning}
      />

      <Action
        call="isStateTransitionWatchStreaming"
        note="Uses managerId. Whether a working stream covers at least one running sync. Stays No below protocol version 16."
        run={() => isStateTransitionWatchStreaming(managerId)}
        onSuccess={setStreaming}
      />
    </>
  );
}
