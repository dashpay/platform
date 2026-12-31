/**
 * Core (SPV) sync, as the Core section of the reference apps' Sync tab
 * shows it: the progress of headers, filter headers, masternodes and
 * filters, the tip's block time, start and stop, clearing the SPV store, and
 * the compact-filter rescan.
 *
 * The status card is fed by the `spvProgress` and `spvTip` events and by the
 * results of the reads below; nothing is read by itself on opening. "Poll
 * running" reads `isSpvRunning` once a second, as KotlinExampleApp does,
 * until it is switched off. The card shows the session's manager only: it
 * starts over when that manager changes or is closed here.
 *
 * The masternodes row is hidden for an SDK built with the trusted quorum
 * source, which does not use the masternode list, as SwiftExampleApp hides
 * it. Only the Swift SDK says how it was built (`getSdkStatus`), so the check
 * is there on iOS alone; KotlinExampleApp always shows the row.
 */
import React, { useEffect, useState } from 'react';
import { Platform } from 'react-native';
import {
  clearSpvStorage,
  getSdkStatus,
  isSpvRunning,
  rescanSpvFilters,
  spvSyncProgress,
  spvTipUnixSeconds,
  startSpv,
  stopSpv,
} from '@dashevo/react-native-sdk';
import type { Network, SpvSyncProgress } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Button, ChoiceField, Section, TextField } from '../../components/fields';
import { numberArg, optionalText, requiredNumberArg, withoutOmitted } from '../../inputs';
import { NETWORKS, storeName } from '../../networks';
import { useSession } from '../../session';
import { Flow } from '../wallet/parts';
import { ago, heights, percent, StatusRow, useManagerEvents, useManagerState } from './syncShared';

const RESTRICT = ['auto', 'true', 'false'] as const;
const POLL = ['off', 'on'] as const;

/**
 * `<files folder>/SPV/<network>`, as SwiftExampleApp stores it, with a devnet's
 * name in it (`storeName`); empty without a files folder.
 */
export function suggestedSpvDataDir(filesDirectory: string, store: string): string {
  return filesDirectory === '' ? '' : `${filesDirectory}/SPV/${store}`;
}

/**
 * The comma-separated peers field as a list: empty text is no peer, each
 * part is trimmed, empty parts are dropped (as both reference apps read
 * their peers setting).
 */
export function peerList(text: string): string[] {
  return text
    .split(',')
    .map(peer => peer.trim())
    .filter(peer => peer !== '');
}

/**
 * The height the "last N blocks" rescans count back from, as
 * SwiftExampleApp picks it from the progress: the filters' height, else the
 * filter headers', else the headers'. `null` while none is known, as when SPV
 * is stopped: not a height of 0, which would make them a full rescan.
 */
export function rescanReferenceTip(
  progress: SpvSyncProgress | null,
): number | null {
  const known = [progress?.filters, progress?.filterHeaders, progress?.headers]
    .map(part => part?.currentHeight ?? 0)
    .find(height => height > 0);
  return known ?? null;
}

export function CoreSyncScreen() {
  const { managerId, walletId, filesDirectory, managerStoreNames } = useSession();
  const [progress, setProgress] = useManagerState<SpvSyncProgress | null>(null);
  const [tip, setTip] = useManagerState<string | null | undefined>(undefined);
  const [running, setRunning] = useManagerState<boolean | undefined>(undefined);
  const [sdkMode, setSdkMode] = useManagerState<string | null>(null);
  const [poll, setPoll] = useState<(typeof POLL)[number]>('off');

  const [network, setNetwork] = useState<Network>('testnet');
  const [editedDataDir, setEditedDataDir] = useState<string | null>(null);
  const [peers, setPeers] = useState('');
  const [restrict, setRestrict] = useState<(typeof RESTRICT)[number]>('auto');
  const [userAgent, setUserAgent] = useState('');
  const [startFromHeight, setStartFromHeight] = useState('');
  const [fromHeight, setFromHeight] = useState('');

  // Follows the open manager's network, else the network chosen below,
  // until edited.
  const dataDir =
    editedDataDir ?? suggestedSpvDataDir(filesDirectory, managerStoreNames[managerId] ?? storeName(network));

  useManagerEvents(managerId, event => {
    if (event.type === 'spvProgress') {
      setProgress({
        overallState: event.overallState,
        overallPercentage: event.overallPercentage,
        headers: event.headers,
        filterHeaders: event.filterHeaders,
        filters: event.filters,
        masternodes: event.masternodes,
      });
    } else if (event.type === 'spvTip') {
      setTip(event.unixSeconds);
    }
  });

  useEffect(() => {
    if (poll === 'off') {
      return undefined;
    }
    const timer = setInterval(() => {
      isSpvRunning(managerId).then(setRunning, () => setRunning(undefined));
    }, 1000);
    return () => clearInterval(timer);
  }, [poll, managerId, setRunning]);

  const peerValues = peerList(peers);
  const restrictToConfiguredPeers =
    restrict === 'auto' ? peerValues.length > 0 : restrict === 'true';
  const tipHeight = rescanReferenceTip(progress);
  const fillLastBlocks = (blocks: number) => {
    if (tipHeight !== null) {
      setFromHeight(String(Math.max(0, tipHeight - blocks)));
    }
  };

  return (
    <>
      <Section
        title="Core sync status"
        testID="syncCore-status"
        note="From the spvProgress and spvTip events of this manager and the reads below."
      >
        <StatusRow
          testID="syncCore-running"
          label="State"
          value={running === undefined ? '-' : running ? 'Running' : 'Stopped'}
        />
        <StatusRow
          testID="syncCore-overall"
          label="Overall"
          value={progress === null ? '-' : `${progress.overallState} ${percent(progress.overallPercentage)}`}
        />
        <StatusRow testID="syncCore-headers" label="Headers" value={heights(progress?.headers)} />
        <StatusRow testID="syncCore-filterHeaders" label="Filter headers" value={heights(progress?.filterHeaders)} />
        {sdkMode === 'trusted' ? null : (
          <StatusRow testID="syncCore-masternodes" label="Masternodes" value={heights(progress?.masternodes)} />
        )}
        <StatusRow testID="syncCore-filters" label="Filters" value={heights(progress?.filters)} />
        <StatusRow testID="syncCore-tip" label="Block time" value={tip === null ? 'none' : ago(tip)} />
        <ChoiceField
          testID="syncCore-poll"
          label="Poll isSpvRunning every second"
          options={POLL}
          value={poll}
          onChange={setPoll}
        />
        {Platform.OS === 'ios' ? (
          <Flow
            name="syncCore-sdkMode"
            title="Read the SDK's mode"
            run={async () => {
              const mode = (await getSdkStatus(managerId))?.mode ?? null;
              setSdkMode(mode);
              return mode;
            }}
          />
        ) : null}
      </Section>

      <Action
        call="startSpv"
        note="Uses managerId; the manager's network is used. Resolves once the SPV client is built."
        run={() =>
          startSpv(
            managerId,
            withoutOmitted({
              dataDir,
              peers: peerValues,
              restrictToConfiguredPeers,
              userAgent: optionalText(userAgent),
              startFromHeight: numberArg(startFromHeight),
            }),
          )
        }
        onSuccess={() => setRunning(true)}
      >
        <ChoiceField
          testID="startSpv-network"
          label="network of the suggested dataDir, when no manager was opened here"
          options={NETWORKS}
          value={network}
          onChange={setNetwork}
        />
        <TextField
          testID="startSpv-dataDir-input"
          label="dataDir"
          value={dataDir}
          onChangeText={setEditedDataDir}
        />
        <TextField
          testID="startSpv-peers-input"
          label="peers (host:port, separated by commas; empty: the network's seeds, on a devnet the masternodes its quorum service lists)"
          value={peers}
          onChangeText={setPeers}
        />
        <ChoiceField
          testID="startSpv-restrictToConfiguredPeers"
          label="restrictToConfiguredPeers (auto: true when peers are set, as the reference apps pass it)"
          options={RESTRICT}
          value={restrict}
          onChange={setRestrict}
        />
        <TextField
          testID="startSpv-userAgent-input"
          label="userAgent (optional)"
          value={userAgent}
          onChangeText={setUserAgent}
        />
        <TextField
          testID="startSpv-startFromHeight-input"
          label="startFromHeight (optional)"
          value={startFromHeight}
          onChangeText={setStartFromHeight}
        />
      </Action>

      <Action
        call="stopSpv"
        note="Uses managerId. Can take about half a minute."
        run={() => stopSpv(managerId)}
        onSuccess={() => {
          setRunning(false);
          // Android sends no spvTip event when SPV stops (the Kotlin SDK
          // keeps its last tip), so the time shown is dropped until read.
          setTip(undefined);
        }}
      />

      <Action
        call="isSpvRunning"
        note="Uses managerId."
        run={() => isSpvRunning(managerId)}
        onSuccess={setRunning}
      />

      <Action
        call="spvSyncProgress"
        note="Uses managerId."
        run={() => spvSyncProgress(managerId)}
        onSuccess={setProgress}
      />

      <Action
        call="spvTipUnixSeconds"
        note="Uses managerId."
        run={() => spvTipUnixSeconds(managerId)}
        onSuccess={setTip}
      />

      <Action
        call="clearSpvStorage"
        note="Uses managerId. Deletes the SPV store; stop SPV first, as the reference apps require."
        run={() => clearSpvStorage(managerId)}
      />

      <Action
        call="rescanSpvFilters"
        note="Uses managerId and walletId. Rewinds the filter scan; a running client acts on it at its next step, a stopped one when it starts."
        run={() =>
          rescanSpvFilters(managerId, walletId, requiredNumberArg(fromHeight))
        }
      >
        <TextField
          testID="rescanSpvFilters-fromHeight-input"
          label="fromHeight"
          value={fromHeight}
          onChangeText={setFromHeight}
        />
        <Section
          title="Fill fromHeight"
          note={
            tipHeight === null
              ? "The last blocks are counted back from the sync progress, which is not known: start SPV, or enter a height."
              : `Counted back from height ${tipHeight.toLocaleString('en-US')}: the filters', else the filter headers', else the headers' height.`
          }
        >
          <Button
            testID="rescanSpvFilters-last1000-button"
            title="Last 1,000 blocks"
            disabled={tipHeight === null}
            onPress={() => fillLastBlocks(1000)}
          />
          <Button
            testID="rescanSpvFilters-last10000-button"
            title="Last 10,000 blocks"
            disabled={tipHeight === null}
            onPress={() => fillLastBlocks(10000)}
          />
          <Button
            testID="rescanSpvFilters-everything-button"
            title="Everything (from 0)"
            onPress={() => setFromHeight('0')}
          />
        </Section>
      </Action>
    </>
  );
}
