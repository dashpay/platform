/**
 * The manager's background DPNS sync: the recurring marketplace sync of
 * every loaded wallet that the reference apps start once their wallets are
 * loaded (SwiftExampleApp at launch, KotlinExampleApp's AppContainer), its
 * state, one pass now, and the last completed pass. This app starts nothing
 * by itself: press start.
 */
import React, { useState } from 'react';
import {
  dpnsLastSyncUnixSeconds,
  dpnsSyncNow,
  isDpnsSyncing,
  isDpnsSyncRunning,
  setDpnsSyncInterval,
  startDpnsSync,
  stopDpnsSync,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { TextField } from '../../components/fields';
import { useSession } from '../../session';
import { usePalette } from '../../theme';
import { IdText } from '../../components/identified';

function unixSecondsText(seconds: string): string {
  if (!/^\d+$/.test(seconds) || seconds === '0') {
    return 'Not synced yet';
  }
  return `Last synced ${new Date(Number(seconds) * 1000).toISOString()}`;
}

export function DpnsSyncScreen() {
  const palette = usePalette();
  const { managerId } = useSession();
  const [seconds, setSeconds] = useState('');
  const [lastSync, setLastSync] = useState<string>();

  return (
    <>
      <Action
        call="startDpnsSync"
        note="Uses managerId. With the SDK's interval; starting twice is a no-op."
        run={() => startDpnsSync(managerId)}
      />
      <Action call="stopDpnsSync" note="Uses managerId." run={() => stopDpnsSync(managerId)} />
      <Action call="isDpnsSyncRunning" note="Uses managerId." run={() => isDpnsSyncRunning(managerId)} />
      <Action call="isDpnsSyncing" note="Uses managerId: whether a pass is in flight now." run={() => isDpnsSyncing(managerId)} />
      <Action
        call="setDpnsSyncInterval"
        note="Uses managerId. From the next pass on."
        run={() => setDpnsSyncInterval(managerId, seconds)}
      >
        <TextField
          testID="setDpnsSyncInterval-seconds-input"
          label="seconds (decimal string)"
          value={seconds}
          onChangeText={setSeconds}
        />
      </Action>
      <Action
        call="dpnsSyncNow"
        note="Uses managerId. When a pass was already running, every field is zero."
        run={() => dpnsSyncNow(managerId)}
      />
      <Action
        call="dpnsLastSyncUnixSeconds"
        note="Uses managerId."
        run={() => dpnsLastSyncUnixSeconds(managerId)}
        onSuccess={value => setLastSync(typeof value === 'string' ? value : undefined)}
      >
        {lastSync === undefined ? null : (
          <IdText testID="dpnsSync-last-sync" style={{ color: palette.text }}>
            {unixSecondsText(lastSync)}
          </IdText>
        )}
      </Action>
    </>
  );
}
