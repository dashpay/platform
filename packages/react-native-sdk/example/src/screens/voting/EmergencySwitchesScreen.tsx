/**
 * Emergency switches (protocol version 16), read only as in both reference
 * apps (SwiftExampleApp `EmergencySwitchesView`, KotlinExampleApp
 * `EmergencySwitchesScreen`): the block that answered, a summary, and each
 * switch's state. Every value is the SDK's; `paused` and `off` are decided in
 * Rust at the block's time, so the app only words them.
 */
import React, { useState } from 'react';
import { fetchEmergencySwitches } from '@dashevo/react-native-sdk';
import type { EmergencySwitchSnapshot } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Section } from '../../components/fields';
import { useSession } from '../../session';
import { Rows } from './Rows';
import { dateText, flipShareText, switchTitle } from './support';

/** "All clear" or how many switches are off and paused, as both apps word it. */
function summaryText(snapshot: EmergencySwitchSnapshot): string {
  const total =
    snapshot.switches.length === 1
      ? '1 switch listed'
      : `${snapshot.switches.length} switches listed`;
  const off = snapshot.switches.filter(status => status.off).length;
  const paused = snapshot.switches.filter(status => status.paused).length;
  if (off === 0 && paused === 0) {
    return `All clear: none of the ${total} is paused or off`;
  }
  const parts = [
    off > 0 ? `${off} off` : null,
    paused > 0 ? `${paused} paused` : null,
  ].filter(Boolean);
  return `${parts.join(', ')} of ${total}`;
}

export function EmergencySwitchesScreen() {
  const { managerId } = useSession();
  const [snapshot, setSnapshot] = useState<EmergencySwitchSnapshot | null>(
    null,
  );

  return (
    <>
      <Action
        call="fetchEmergencySwitches"
        note="Uses managerId. A network below protocol version 16 refuses the read."
        run={() => fetchEmergencySwitches(managerId)}
        onSuccess={setSnapshot}
      />
      {snapshot === null ? null : (
        <Section
          title={summaryText(snapshot)}
          note={`As of block ${snapshot.blockHeight} · ${dateText(
            snapshot.blockTimeMs,
          )} · protocol version ${snapshot.protocolVersion}`}
          testID="emergencySwitches-summary"
        >
          <Rows
            testID="emergencySwitches"
            rows={snapshot.switches.map(status => {
              let state = 'Not paused';
              if (status.off) {
                state =
                  status.offSinceMs === null
                    ? 'Off'
                    : `Off since ${dateText(status.offSinceMs)}`;
              } else if (status.paused) {
                state =
                  status.pausedUntilMs === null
                    ? 'Paused'
                    : `Paused until ${dateText(status.pausedUntilMs)}`;
              } else if (status.pausedUntilMs !== null) {
                state = `Not paused; last pause ended ${dateText(
                  status.pausedUntilMs,
                )}`;
              }
              return {
                title: `${switchTitle(status.emergencySwitch)}: ${state}`,
                detail: `${flipShareText(
                  status.flippedEvonodes,
                  status.totalEvonodes,
                )} · pause tiers spent: ${status.pauseTiersFired}`,
              };
            })}
          />
        </Section>
      )}
    </>
  );
}
