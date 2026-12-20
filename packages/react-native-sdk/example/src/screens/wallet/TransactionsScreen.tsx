/**
 * The wallet's transactions (the reference apps' transaction list): the
 * stored transactions that created or spent the wallet's outputs, mempool
 * first, then the newest first. Finding the txids from the outputs is app
 * logic (`walletTxids`), as in both apps; tapping a row opens its detail.
 *
 * testIDs: the flow `walletTransactions-load` (reads the outputs and fills
 * the txids), `storedTransactions-txids-input` (comma separated), the rows
 * `walletTransactions-row-<n>`.
 */
import React, { useState } from 'react';
import { storedTransactions, walletTxos } from '@dashevo/react-native-sdk';
import type { StoredTransaction } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Section, TextField } from '../../components/fields';
import { useNavigation } from '../../navigation/Navigator';
import type { ScreenProps } from '../../navigation/types';
import { useSession } from '../../session';
import { Flow, Row, rowsOf, short } from './parts';
import {
  contextName,
  directionName,
  displayTxid,
  duffsToDash,
  sortTransactions,
  walletTxids,
} from './walletLogic';

export function TransactionsScreen({ params }: ScreenProps) {
  const session = useSession();
  const { managerId } = session;
  const { push } = useNavigation();
  const [walletId, setWalletId] = useState(params.walletId ?? session.walletId);
  const [txids, setTxids] = useState('');
  const [rows, setRows] = useState<StoredTransaction[]>([]);

  return (
    <>
      <Section title="Wallet">
        <TextField
          testID="walletTransactions-walletId-input"
          label="walletId"
          value={walletId}
          onChangeText={setWalletId}
        />
        <Flow
          name="walletTransactions-load"
          title="Find the wallet's txids"
          run={async () => {
            const ids = walletTxids(await walletTxos(managerId, walletId));
            setTxids(ids.join(','));
            return ids.length;
          }}
        />
      </Section>
      <Action
        call="storedTransactions"
        note="The stored rows of these txids (wire order, as stored). Tap one to open it."
        run={() =>
          storedTransactions(managerId, txids === '' ? [] : txids.split(','))
        }
        onSuccess={value =>
          setRows(sortTransactions(rowsOf<StoredTransaction>(value)))
        }
      >
        <TextField
          testID="storedTransactions-txids-input"
          label="txids"
          value={txids}
          onChangeText={setTxids}
        />
        {rows.map((row, index) => (
          <Row
            key={row.txid}
            testID={`walletTransactions-row-${index}`}
            title={`${directionName(row.direction)} ${duffsToDash(
              row.netAmount,
            )} DASH`}
            detail={`${contextName(row.context)}, ${short(
              displayTxid(row.txid),
            )}`}
            onPress={() =>
              push('walletTransactionDetail', { row: JSON.stringify(row) })
            }
          />
        ))}
      </Action>
    </>
  );
}
