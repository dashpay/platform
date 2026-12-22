/**
 * The wallet's transactions (the reference apps' transaction list): the
 * stored transactions that created or spent the wallet's outputs, mempool
 * first, then the newest first. Finding the txids from the outputs is app
 * logic (`walletTxids`), as in both apps; `storedTransactions` reads them
 * for the same `walletId`. Tapping a row opens its detail.
 *
 * On iOS the rows are that wallet's side (a payment to another wallet of the
 * manager is Outgoing here and Incoming there). On Android the direction,
 * amount and fee are those of whichever wallet stored the row last, so the
 * screen says so (https://github.com/dashpay/platform/issues/7352).
 * Changing `walletId` drops the txids, rows and output read for the
 * previous wallet, and a read still running for it is dropped when it ends.
 *
 * testIDs: `walletTransactions-walletId-input`, the flow
 * `walletTransactions-load` (reads the outputs and fills the txids),
 * `storedTransactions-txids-input` (comma separated), the rows
 * `walletTransactions-row-<n>`.
 */
import React, { useRef, useState } from 'react';
import { Platform } from 'react-native';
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
  netAmountText,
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
  // Bumped when walletId changes: the txids and rows read for the old
  // wallet are not this wallet's, and a read still running for it must not
  // refill them.
  const [clears, setClears] = useState(0);
  const clearEpoch = useRef(0);
  const changeWallet = (text: string) => {
    clearEpoch.current += 1;
    setClears(count => count + 1);
    setTxids('');
    setRows([]);
    setWalletId(text);
  };

  return (
    <>
      <Section title="Wallet">
        <TextField
          testID="walletTransactions-walletId-input"
          label="walletId"
          value={walletId}
          onChangeText={changeWallet}
        />
        <Flow
          name="walletTransactions-load"
          title="Find the wallet's txids"
          clearKey={clears}
          run={async () => {
            const epoch = clearEpoch.current;
            const ids = walletTxids(await walletTxos(managerId, walletId));
            if (clearEpoch.current !== epoch) {
              throw new Error(
                'walletId changed while its outputs were read: read again',
              );
            }
            setTxids(ids.join(','));
            return ids.length;
          }}
        />
      </Section>
      <Action
        call="storedTransactions"
        note={
          Platform.OS === 'android'
            ? 'The stored rows of these txids (as explorers show them). On Android the direction, amount and fee are those of the wallet that stored the row last, which can be another wallet of this manager (issue 7352). Tap one to open it.'
            : 'The stored rows of these txids (as explorers show them), as the wallet above sees them. Tap one to open it.'
        }
        clearKey={clears}
        clearEpoch={clearEpoch}
        run={() =>
          storedTransactions(
            managerId,
            walletId,
            txids === '' ? [] : txids.split(','),
          )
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
            title={`${directionName(row.direction)} ${netAmountText(
              row.netAmount,
            )}`}
            detail={`${contextName(row.context)}, ${short(row.txid)}`}
            onPress={() =>
              push('walletTransactionDetail', { row: JSON.stringify(row) })
            }
          />
        ))}
      </Action>
    </>
  );
}
