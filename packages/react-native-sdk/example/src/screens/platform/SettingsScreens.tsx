/**
 * Settings > Options, Diagnostics and About: the SDK's quorum source and
 * mode, its status and version (`OptionsView`; `SettingsScreen.kt`,
 * `AboutSheet.kt`), and sharing the events this app received through React
 * Native's `Share` (the Swift app shares its log files the same way).
 */
import React, { useEffect, useRef, useState } from 'react';
import { Platform, Share, StyleSheet, View } from 'react-native';
import {
  addListener,
  getSdkStatus,
  hasShielded,
  quorumSource,
  sdkVersion,
  setQuorumMode,
} from '@dashevo/react-native-sdk';
import type {
  DashSdkEvent,
  DashSdkSubscription,
  QuorumMode,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Button, ChoiceField, Section } from '../../components/fields';
import { failureText, toJsonText } from '../../format';
import { monospace, usePalette } from '../../theme';
import { useSession } from '../../session';
import { Fields } from './parts';
import { IdText } from '../../components/identified';

const QUORUM_MODES = ['auto', 'spv', 'trusted'] as const satisfies readonly QuorumMode[];

export function SdkOptionsScreen() {
  const { managerId } = useSession();
  const [mode, setMode] = useState<QuorumMode>('auto');

  return (
    <>
      <Action
        call="quorumSource"
        note="The quorum-key source proof verification asks first: trusted, spv or custom."
        run={() => quorumSource(managerId)}
      />
      <Action
        call="setQuorumMode"
        note="Applied live. auto: SPV once synced, the trusted service otherwise and for any key SPV cannot serve. spv: SPV only, proofs fail while it is not synced. trusted: the trusted service only. Only an adaptive SDK has a mode."
        run={() => setQuorumMode(managerId, mode)}
      >
        <ChoiceField
          testID="setQuorumMode-mode"
          label="mode"
          options={QUORUM_MODES}
          value={mode}
          onChange={setMode}
        />
      </Action>
      <Action
        call="getSdkStatus"
        note="The SDK's version, network, context provider and cached quorums. iOS only."
        run={() => getSdkStatus(managerId)}
      />
      <Action
        call="sdkVersion"
        note="The native SDK's version. Android only."
        run={() => sdkVersion()}
      />
      <Action
        call="hasShielded"
        note="Whether the native library has the shielded pool. Android only."
        run={() => hasShielded()}
      />
    </>
  );
}

export function AboutScreen() {
  const version = Platform.constants.reactNativeVersion;
  return (
    <Fields
      title="Dash SDK example"
      testID="about"
      values={[
        [
          'about',
          'The example app of @dashevo/react-native-sdk: one button per call of the package, laid out as the Swift and Kotlin example apps are.',
        ],
        ['platform', `${Platform.OS} ${String(Platform.Version)}`],
        [
          'reactNative',
          `${version.major}.${version.minor}.${version.patch}${
            version.prerelease === undefined || version.prerelease === null
              ? ''
              : `-${version.prerelease}`
          }`,
        ],
        ['sdkVersion', 'see Options: sdkVersion (Android), getSdkStatus (iOS)'],
      ]}
    />
  );
}

interface Recorded {
  receivedAt: string;
  event: DashSdkEvent;
}

/**
 * Records the events the package delivers while recording is on, and shares
 * them as JSON with the system share sheet. The events are the app's own
 * (sync progress, balances); no secret is among them.
 *
 * testIDs: `eventLogExport-record-button`, `eventLogExport-stop-button`,
 * `eventLogExport-share-button`, `eventLogExport-status` and
 * `eventLogExport-output` (the share's outcome).
 */
export function LogExportScreen() {
  const palette = usePalette();
  const subscription = useRef<DashSdkSubscription | null>(null);
  const [recorded, setRecorded] = useState<Recorded[]>([]);
  const [recording, setRecording] = useState(false);
  const [outcome, setOutcome] = useState('');

  useEffect(
    () => () => {
      subscription.current?.remove();
      subscription.current = null;
    },
    [],
  );

  const record = () => {
    if (subscription.current !== null) {
      return;
    }
    try {
      subscription.current = addListener(event => {
        setRecorded(entries => [
          ...entries,
          { receivedAt: new Date().toISOString(), event },
        ]);
      });
      setRecording(true);
    } catch (error) {
      setOutcome(failureText(1, error));
    }
  };

  const stop = () => {
    subscription.current?.remove();
    subscription.current = null;
    setRecording(false);
  };

  const share = () => {
    Share.share({
      title: 'Dash SDK example event log',
      message: toJsonText(recorded),
    }).then(
      result => setOutcome(toJsonText(result)),
      error => setOutcome(failureText(1, error)),
    );
  };

  return (
    <Section
      title="Export the event log"
      note="Records the events the package delivers from now on, then shares them as JSON through the system share sheet."
    >
      <View style={styles.row}>
        <Button
          testID="eventLogExport-record-button"
          title="record"
          onPress={record}
        />
        <View style={styles.gap} />
        <Button
          testID="eventLogExport-stop-button"
          title="stop"
          onPress={stop}
        />
        <View style={styles.gap} />
        <Button
          testID="eventLogExport-share-button"
          title="share"
          onPress={share}
        />
      </View>
      <IdText
        testID="eventLogExport-status"
        style={[styles.status, { color: palette.muted }]}
      >
        {`${recording ? 'recording' : 'stopped'}: ${recorded.length} events`}
      </IdText>
      <IdText
        testID="eventLogExport-output"
        selectable
        style={[styles.status, { color: palette.text }]}
      >
        {outcome}
      </IdText>
    </Section>
  );
}

const styles = StyleSheet.create({
  row: {
    flexDirection: 'row',
    alignItems: 'center',
    marginTop: 8,
  },
  gap: {
    width: 8,
  },
  status: {
    fontFamily: monospace,
    fontSize: 12,
    marginTop: 8,
  },
});
