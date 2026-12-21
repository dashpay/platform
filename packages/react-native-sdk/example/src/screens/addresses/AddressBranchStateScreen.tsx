/**
 * One branch of the address tree under a leaf boundary: the depth Rust
 * picks for the boundary's estimated size, then the branch query. Its own
 * leaf boundaries open a deeper branch query.
 */
import React, { useState } from 'react';
import { addressBranchQueryDepth, getAddressBranchState } from '@dashevo/react-native-sdk';
import type { AddressBranchState } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Section, TextField } from '../../components/fields';
import { requiredNumberArg } from '../../inputs';
import { useNavigation } from '../../navigation/Navigator';
import type { ScreenProps } from '../../navigation/types';
import { useSession } from '../../session';
import { Rows } from './common';

export function AddressBranchStateScreen({ params }: ScreenProps) {
  const { managerId } = useSession();
  const navigation = useNavigation();
  const [key, setKey] = useState(params.key ?? '');
  const [expectedHash, setExpectedHash] = useState(params.expectedHash ?? '');
  const [checkpointHeight, setCheckpointHeight] = useState(params.checkpointHeight ?? '');
  const [estimatedCount, setEstimatedCount] = useState(params.estimatedCount ?? '0');
  const [depth, setDepth] = useState('');
  const [branch, setBranch] = useState<AddressBranchState | null>(null);

  return (
    <>
      <Section title="Leaf boundary" testID="addressBranchState-form">
        <TextField testID="getAddressBranchState-key-input" label="key (hex)" value={key} onChangeText={setKey} />
        <TextField
          testID="getAddressBranchState-expectedHash-input"
          label="expectedHash (32 bytes, hex)"
          value={expectedHash}
          onChangeText={setExpectedHash}
        />
        <TextField
          testID="getAddressBranchState-checkpointHeight-input"
          label="checkpointHeight (the trunk's)"
          value={checkpointHeight}
          onChangeText={setCheckpointHeight}
        />
      </Section>

      <Action
        call="addressBranchQueryDepth"
        note="Uses managerId. Fills depth."
        run={() => addressBranchQueryDepth(managerId, estimatedCount)}
        onSuccess={value => setDepth(String(value))}
      >
        <TextField
          testID="addressBranchQueryDepth-estimatedCount-input"
          label="estimatedCount (0 when unknown)"
          value={estimatedCount}
          onChangeText={setEstimatedCount}
        />
      </Action>

      <Action
        call="getAddressBranchState"
        note="Uses managerId. Tap a leaf boundary for a deeper branch."
        run={() =>
          getAddressBranchState(managerId, {
            key,
            depth: requiredNumberArg(depth),
            expectedHash,
            checkpointHeight,
          })
        }
        onSuccess={setBranch}
      >
        <TextField testID="getAddressBranchState-depth-input" label="depth" value={depth} onChangeText={setDepth} />
        <Rows
          testID="getAddressBranchState-leaves"
          rows={(branch?.leafBoundaries ?? []).map(leaf => ({
            key: leaf.key,
            title: leaf.key,
            detail: `about ${leaf.estimatedCount} elements`,
            onPress: () =>
              navigation.push('addressBranchState', {
                key: leaf.key,
                expectedHash: leaf.hash,
                estimatedCount: leaf.estimatedCount,
                checkpointHeight,
              }),
          }))}
        />
      </Action>
    </>
  );
}
