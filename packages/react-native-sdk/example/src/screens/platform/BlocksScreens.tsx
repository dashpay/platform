/**
 * Platform queries > Block explorer and a block's detail (`PlatformBlocksView`
 * and `PlatformBlockDetailView`; `PlatformBlocksScreen.kt`): consecutive
 * blocks with their state transitions, and an identity's transitions in one
 * block (protocol version 15).
 */
import React, { useState } from 'react';
import {
  getBlocks,
  getOwnerTransactionsInBlock,
} from '@dashevo/react-native-sdk';
import type {
  PlatformBlock,
  PlatformBlocks,
  PlatformBlockTransaction,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { TextField } from '../../components/fields';
import { useNavigation } from '../../navigation/Navigator';
import type { ScreenProps } from '../../navigation/types';
import { requiredNumberArg } from '../../inputs';
import { useSession } from '../../session';
import { Fields, isoTime, jsonParam, Rows } from './parts';

/** One state transition as a row: its type and result, then its hash. */
function transactionRow(
  prefix: string,
  transaction: PlatformBlockTransaction,
): { testID: string; title: string; subtitle: string } {
  const result = transaction.executed
    ? 'executed'
    : `failed, code ${transaction.code}`;
  return {
    testID: `${prefix}-${transaction.hash}`,
    title: `${transaction.type}: ${result}`,
    subtitle: `${transaction.hash}\nowner ${
      transaction.ownerId ?? 'none'
    }, gas used ${transaction.gasUsed}`,
  };
}

export function BlocksScreen() {
  const { managerId } = useSession();
  const navigation = useNavigation();
  const [startHeight, setStartHeight] = useState('1');
  const [count, setCount] = useState('10');
  const [answer, setAnswer] = useState<PlatformBlocks | null>(null);

  const rows = (answer?.blocks ?? []).map((block: PlatformBlock) => ({
    testID: `block-row-${block.height}`,
    title: `Block ${block.height}`,
    subtitle: `${block.transactions.length} state transition${
      block.transactions.length === 1 ? '' : 's'
    }, ${isoTime(block.timeMs)}`,
    onPress: () =>
      navigation.push('platformBlockDetail', {
        block: JSON.stringify(block),
        proved: String(answer?.proved ?? false),
      }),
  }));

  return (
    <>
      <Action
        call="getBlocks"
        note="Consecutive blocks from the start height. The node serves 1 to 10 and may return fewer; nothing proves a block left off the end does not exist."
        run={() =>
          getBlocks(managerId, startHeight, requiredNumberArg(count))
        }
        onSuccess={value => setAnswer(value ?? null)}
      >
        <TextField
          testID="getBlocks-startHeight-input"
          label="startHeight (from 1)"
          value={startHeight}
          onChangeText={setStartHeight}
        />
        <TextField
          testID="getBlocks-count-input"
          label="count (1 to 10)"
          value={count}
          onChangeText={setCount}
        />
      </Action>
      {answer === null ? null : (
        <Rows
          title={`Blocks (${answer.proved ? 'proved' : 'not proved'})`}
          rows={rows}
          empty="No blocks returned."
          testID="blocks-list"
        />
      )}
    </>
  );
}

export function BlockDetailScreen({ params }: ScreenProps) {
  const { managerId } = useSession();
  const block = jsonParam<PlatformBlock>(params.block);
  const [height, setHeight] = useState(block?.height ?? '');
  const [ownerId, setOwnerId] = useState('');
  const [ownerTransactions, setOwnerTransactions] = useState<
    PlatformBlockTransaction[] | null
  >(null);

  return (
    <>
      {block === undefined ? null : (
        <>
          <Fields
            title="Block"
            testID="block-detail"
            values={[
              ['height', block.height],
              ['proved', params.proved],
              ['hash', block.hash],
              ['time', isoTime(block.timeMs)],
              ['coreChainLockedHeight', block.coreChainLockedHeight],
              ['appHash', block.appHash],
              ['proposerProTxHash', block.proposerProTxHash],
            ]}
          />
          <Rows
            title={`State transitions (${block.transactions.length})`}
            rows={block.transactions.map(transaction =>
              transactionRow('block-transaction', transaction),
            )}
            empty="This block holds no state transitions."
            testID="block-transactions"
          />
        </>
      )}
      <Action
        call="getOwnerTransactionsInBlock"
        note="The transitions an identity owns in this block: each proved, the list not proved complete. A recipient is not an owner."
        run={() => getOwnerTransactionsInBlock(managerId, height, ownerId)}
        onSuccess={value => setOwnerTransactions(value?.transactions ?? [])}
      >
        <TextField
          testID="getOwnerTransactionsInBlock-height-input"
          label="height"
          value={height}
          onChangeText={setHeight}
        />
        <TextField
          testID="getOwnerTransactionsInBlock-ownerId-input"
          label="ownerId (base58 identity id)"
          value={ownerId}
          onChangeText={setOwnerId}
        />
      </Action>
      {ownerTransactions === null ? null : (
        <Rows
          title="The identity's transitions"
          rows={ownerTransactions.map(transaction =>
            transactionRow('owner-transaction', transaction),
          )}
          empty="The node returned no transitions of this identity in this block."
          testID="owner-transactions"
        />
      )}
    </>
  );
}
