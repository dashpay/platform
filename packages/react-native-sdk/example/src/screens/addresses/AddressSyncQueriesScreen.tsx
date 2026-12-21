/**
 * The address sync queries of Settings > Platform queries: the address
 * tree's trunk (each leaf boundary opens its branch query), and the recent
 * and compacted balance changes of every address from a height.
 */
import React, { useState } from 'react';
import {
  getAddressTrunkState,
  getCompactedAddressBalanceChanges,
  getRecentAddressBalanceChanges,
} from '@dashevo/react-native-sdk';
import type { AddressTrunkState } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { TextField } from '../../components/fields';
import { useNavigation } from '../../navigation/Navigator';
import { useSession } from '../../session';
import { Rows } from './common';

export function AddressSyncQueriesScreen() {
  const { managerId } = useSession();
  const navigation = useNavigation();
  const [trunk, setTrunk] = useState<AddressTrunkState | null>(null);
  const [startHeight, setStartHeight] = useState('0');
  const [startBlockHeight, setStartBlockHeight] = useState('0');

  return (
    <>
      <Action
        call="getAddressTrunkState"
        note="Uses managerId. Tap a leaf boundary for its branch query."
        run={() => getAddressTrunkState(managerId)}
        onSuccess={setTrunk}
      >
        <Rows
          testID="getAddressTrunkState-leaves"
          rows={(trunk?.leafBoundaries ?? []).map(leaf => ({
            key: leaf.key,
            title: leaf.key,
            detail: `about ${leaf.estimatedCount} elements`,
            onPress: () =>
              navigation.push('addressBranchState', {
                key: leaf.key,
                expectedHash: leaf.hash,
                estimatedCount: leaf.estimatedCount,
                checkpointHeight: trunk?.checkpointHeight,
              }),
          }))}
        />
      </Action>

      <Action
        call="getRecentAddressBalanceChanges"
        note="Uses managerId. One server page."
        run={() => getRecentAddressBalanceChanges(managerId, startHeight)}
      >
        <TextField
          testID="getRecentAddressBalanceChanges-startHeight-input"
          label="startHeight"
          value={startHeight}
          onChangeText={setStartHeight}
        />
      </Action>

      <Action
        call="getCompactedAddressBalanceChanges"
        note="Uses managerId. At most one server page."
        run={() => getCompactedAddressBalanceChanges(managerId, startBlockHeight)}
      >
        <TextField
          testID="getCompactedAddressBalanceChanges-startBlockHeight-input"
          label="startBlockHeight"
          value={startBlockHeight}
          onChangeText={setStartBlockHeight}
        />
      </Action>
    </>
  );
}
