/**
 * One stored transaction (the reference apps' transaction detail), from the
 * row the list pushes as its `row` param (JSON), as the list's wallet sees
 * it on iOS; on Android the note says whose values they are. No call: the
 * list read it, and for an asset lock what it locked (`lockedDuffs`).
 *
 * testIDs: `walletTransactionDetail-<field>` for each shown field.
 */
import React from 'react';
import { Platform } from 'react-native';
import type { StoredTransaction } from '@dashevo/react-native-sdk';
import { Section } from '../../components/fields';
import type { ScreenProps } from '../../navigation/types';
import { Line } from './parts';
import {
  contextName,
  directionName,
  duffsToDash,
  isAssetLock,
} from './walletLogic';

function rowOf(text: string | undefined): StoredTransaction | null {
  if (text === undefined) {
    return null;
  }
  try {
    return JSON.parse(text) as StoredTransaction;
  } catch {
    return null;
  }
}

export function TransactionDetailScreen({ params }: ScreenProps) {
  const row = rowOf(params.row);
  if (row === null) {
    return (
      <Section
        title="Transaction"
        note="Open a transaction from the wallet's transaction list."
      />
    );
  }
  const fields: [string, string, string][] = [
    ['txid', 'txid (as explorers show it)', row.txid],
    ['direction', 'direction', directionName(row.direction)],
    [
      'amount',
      'net amount (DASH)',
      row.netAmount === null ? 'unavailable' : duffsToDash(row.netAmount),
    ],
    ...(isAssetLock(row)
      ? ([
          [
            'locked',
            'locked for credits (DASH)',
            params.lockedDuffs === undefined
              ? 'unavailable'
              : duffsToDash(params.lockedDuffs),
          ],
        ] as [string, string, string][])
      : []),
    ['fee', 'fee (DASH)', row.fee === null ? 'unknown' : duffsToDash(row.fee)],
    ['status', 'status', contextName(row.context)],
    ['block', 'block height', String(row.blockHeight)],
    ['blockHash', 'block hash', row.blockHash ?? ''],
    ['type', 'type', `${row.transactionType} (${row.transactionTypeKind})`],
    ['label', 'label', row.label],
    ['firstSeen', 'first seen (Unix seconds)', row.firstSeen],
    ['raw', 'raw transaction', row.transactionData],
  ];
  return (
    <Section
      title="Transaction"
      note={
        Platform.OS === 'android'
          ? 'Direction, amount and fee are those of the wallet that stored this transaction last, which can be another wallet of this manager (issue 7352).'
          : undefined
      }
    >
      {fields.map(([key, label, value]) => (
        <Line
          key={key}
          testID={`walletTransactionDetail-${key}`}
          label={label}
          value={value}
        />
      ))}
    </Section>
  );
}
