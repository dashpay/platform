/**
 * Platform queries > Protocol & version: the protocol upgrade window and the
 * SDK's verified protocol version (the reference apps' "Protocol & Version"
 * category).
 */
import React, { useState } from 'react';
import {
  getProtocolVersionUpgradeState,
  getProtocolVersionUpgradeVoteStatus,
  protocolVersionInfo,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { TextField } from '../../components/fields';
import { numberArg, optionalText } from '../../inputs';
import { useSession } from '../../session';

export function ProtocolQueriesScreen() {
  const { managerId } = useSession();
  const [startProTxHash, setStartProTxHash] = useState('');
  const [count, setCount] = useState('');

  return (
    <>
      <Action
        call="getProtocolVersionUpgradeState"
        note="Per-version tallies of the current upgrade window."
        run={() => getProtocolVersionUpgradeState(managerId)}
      />
      <Action
        call="getProtocolVersionUpgradeVoteStatus"
        note="The version each evonode votes for. Empty fields are passed as null, for the SDK's defaults."
        run={() =>
          getProtocolVersionUpgradeVoteStatus(
            managerId,
            optionalText(startProTxHash) ?? null,
            numberArg(count) ?? null,
          )
        }
      >
        <TextField
          testID="getProtocolVersionUpgradeVoteStatus-startProTxHash-input"
          label="startProTxHash (hex, optional)"
          value={startProTxHash}
          onChangeText={setStartProTxHash}
        />
        <TextField
          testID="getProtocolVersionUpgradeVoteStatus-count-input"
          label="count (optional)"
          value={count}
          onChangeText={setCount}
          placeholder="5"
        />
      </Action>
      <Action
        call="protocolVersionInfo"
        note="The version the SDK verified and uses, from its cache. iOS only."
        run={() => protocolVersionInfo(managerId)}
      />
    </>
  );
}
