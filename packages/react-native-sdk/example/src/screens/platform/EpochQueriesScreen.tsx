/**
 * Platform queries > Epoch & evonodes: epochs and the blocks evonodes
 * proposed (the reference apps' "Epoch & Block" category; the blocks
 * themselves are on the Block explorer).
 */
import React, { useState } from 'react';
import { Platform } from 'react-native';
import {
  getCurrentEpoch,
  getEpochsInfo,
  getEvonodesProposedEpochBlocksByIds,
  getEvonodesProposedEpochBlocksByRange,
  getFinalizedEpochInfos,
} from '@dashevo/react-native-sdk';
import type {
  EpochsInfoArgs,
  EvonodesProposedEpochBlocksByRangeArgs,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { ChoiceField, TextField } from '../../components/fields';
import {
  numberArg,
  optionalText,
  requiredNumberArg,
  withoutOmitted,
} from '../../inputs';
import { useSession } from '../../session';

const BOOLEANS = ['true', 'false', 'omitted'] as const;
type BooleanChoice = (typeof BOOLEANS)[number];

/** `'omitted'` leaves the field out, so the native module's refusal of a missing one shows. */
function booleanArg(choice: BooleanChoice): boolean | undefined {
  return choice === 'omitted' ? undefined : choice === 'true';
}

/** Comma-separated text as a list of strings; empty text is passed as `undefined`. */
export function stringListArg(text: string): string[] {
  if (text === '') {
    return undefined as unknown as string[];
  }
  return text.split(',').map(part => part.trim());
}

function EpochsForm({
  call,
  run,
}: {
  call: 'getEpochsInfo' | 'getFinalizedEpochInfos';
  run: (args: EpochsInfoArgs) => Promise<unknown>;
}) {
  const [startEpoch, setStartEpoch] = useState('');
  const [count, setCount] = useState('1');
  const [ascending, setAscending] = useState<BooleanChoice>('true');
  return (
    <Action
      call={call}
      note={
        call === 'getFinalizedEpochInfos'
          ? 'Only epochs that have ended. An omitted start epoch starts at epoch 0 when ascending, and is refused otherwise.'
          : 'An omitted start epoch starts at epoch 0 when ascending.'
      }
      run={() =>
        run(
          withoutOmitted<EpochsInfoArgs>({
            startEpoch: numberArg(startEpoch),
            count: numberArg(count),
            ascending: booleanArg(ascending) as boolean,
          }),
        )
      }
    >
      <TextField
        testID={`${call}-startEpoch-input`}
        label="startEpoch (optional)"
        value={startEpoch}
        onChangeText={setStartEpoch}
      />
      <TextField
        testID={`${call}-count-input`}
        label="count (optional)"
        value={count}
        onChangeText={setCount}
      />
      <ChoiceField
        testID={`${call}-ascending`}
        label="ascending"
        options={BOOLEANS}
        value={ascending}
        onChange={setAscending}
      />
    </Action>
  );
}

export function EpochQueriesScreen() {
  const { managerId } = useSession();
  const [idsEpoch, setIdsEpoch] = useState('5');
  const [ids, setIds] = useState(
    '78adfbe419a528bb0f17e9a31b4ecc4f6b73ad1c97cdcef90f96bb6f0c432c87',
  );
  const [rangeEpoch, setRangeEpoch] = useState('100');
  const [limit, setLimit] = useState('5');
  const [startAfter, setStartAfter] = useState('');
  // The Swift method requires it and the Kotlin one refuses it.
  const [orderAscending, setOrderAscending] = useState<BooleanChoice>(
    Platform.OS === 'ios' ? 'true' : 'omitted',
  );
  const [startAt, setStartAt] = useState('');

  return (
    <>
      <EpochsForm
        call="getEpochsInfo"
        run={args => getEpochsInfo(managerId, args)}
      />
      <Action
        call="getCurrentEpoch"
        note="The newest started epoch, proved."
        run={() => getCurrentEpoch(managerId)}
      />
      <EpochsForm
        call="getFinalizedEpochInfos"
        run={args => getFinalizedEpochInfos(managerId, args)}
      />
      <Action
        call="getEvonodesProposedEpochBlocksByIds"
        note="Blocks proposed in an epoch by each evonode named."
        run={() =>
          getEvonodesProposedEpochBlocksByIds(
            managerId,
            requiredNumberArg(idsEpoch),
            stringListArg(ids),
          )
        }
      >
        <TextField
          testID="getEvonodesProposedEpochBlocksByIds-epoch-input"
          label="epoch"
          value={idsEpoch}
          onChangeText={setIdsEpoch}
        />
        <TextField
          testID="getEvonodesProposedEpochBlocksByIds-ids-input"
          label="ids (pro-tx-hashes, hex, comma-separated)"
          value={ids}
          onChangeText={setIds}
        />
      </Action>
      <Action
        call="getEvonodesProposedEpochBlocksByRange"
        note="A page of evonodes and their proposed blocks. orderAscending is iOS only (required there); startAt is Android only."
        run={() =>
          getEvonodesProposedEpochBlocksByRange(
            managerId,
            withoutOmitted<EvonodesProposedEpochBlocksByRangeArgs>({
              epoch: requiredNumberArg(rangeEpoch),
              limit: numberArg(limit),
              startAfter: optionalText(startAfter),
              orderAscending: booleanArg(orderAscending),
              startAt: optionalText(startAt),
            }),
          )
        }
      >
        <TextField
          testID="getEvonodesProposedEpochBlocksByRange-epoch-input"
          label="epoch"
          value={rangeEpoch}
          onChangeText={setRangeEpoch}
        />
        <TextField
          testID="getEvonodesProposedEpochBlocksByRange-limit-input"
          label="limit (optional)"
          value={limit}
          onChangeText={setLimit}
        />
        <TextField
          testID="getEvonodesProposedEpochBlocksByRange-startAfter-input"
          label="startAfter (pro-tx-hash, optional)"
          value={startAfter}
          onChangeText={setStartAfter}
        />
        <ChoiceField
          testID="getEvonodesProposedEpochBlocksByRange-orderAscending"
          label="orderAscending (iOS only)"
          options={BOOLEANS}
          value={orderAscending}
          onChange={setOrderAscending}
        />
        <TextField
          testID="getEvonodesProposedEpochBlocksByRange-startAt-input"
          label="startAt (pro-tx-hash, Android only, optional)"
          value={startAt}
          onChangeText={setStartAt}
        />
      </Action>
    </>
  );
}
