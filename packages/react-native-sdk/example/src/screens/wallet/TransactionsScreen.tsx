/**
 * The wallet's transactions (the reference apps' transaction list): the
 * stored transactions that created or spent the wallet's outputs, mempool
 * first, then the newest first. Finding the txids from the outputs is app
 * logic (`walletTxids`), as in both apps; `storedTransactions` reads them
 * for the same `walletId`. Tapping a row opens its detail. An asset lock
 * shows the amount it locked, from the wallet's stored asset locks
 * (`walletAssetLocks`), as both apps show it.
 *
 * On iOS the rows are that wallet's side (a payment to another wallet of the
 * manager is Outgoing here and Incoming there). On Android the direction,
 * amount and fee are those of whichever wallet stored the row last, so the
 * screen says so (https://github.com/dashpay/platform/issues/7352).
 * Changing `walletId` drops the txids, rows and output read for the
 * previous wallet, and a read still running for it is dropped when it ends.
 *
 * testIDs: `walletTransactions-walletId-input`, the flow
 * `walletTransactions-load` (reads the outputs and the asset locks,
 * and fills the txids),
 * `storedTransactions-txids-input` (comma separated), the rows
 * `walletTransactions-row-<n>`.
 */
import React, { useRef, useState } from 'react';
import { Platform } from 'react-native';
import {
  storedTransactions,
  walletAssetLocks,
  walletTxos,
} from '@dashevo/react-native-sdk';
import type {
  AssetLockRow,
  StoredTransaction,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Section, TextField } from '../../components/fields';
import { useNavigation } from '../../navigation/Navigator';
import type { ScreenProps } from '../../navigation/types';
import { useSession } from '../../session';
import { Flow, Row, rowsOf, short } from './parts';
import {
  contextName,
  lockedDuffsByTxid,
  sortTransactions,
  transactionTitle,
  walletTxids,
} from './walletLogic';

export function TransactionsScreen({ params }: ScreenProps) {
  const session = useSession();
  const { managerId } = session;
  const { push } = useNavigation();
  const [walletId, setWalletId] = useState(params.walletId ?? session.walletId);
  const [txids, setTxids] = useState('');
  const [rows, setRows] = useState<StoredTransaction[]>([]);
  const [locked, setLocked] = useState<Record<string, string>>({});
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
    setLocked({});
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
            const [txos, locks] = await Promise.all([
              walletTxos(managerId, walletId),
              walletAssetLocks(managerId, walletId),
            ]);
            const ids = walletTxids(txos);
            if (clearEpoch.current !== epoch) {
              throw new Error(
                'walletId changed while its outputs were read: read again',
              );
            }
            setTxids(ids.join(','));
            setLocked(lockedDuffsByTxid(rowsOf<AssetLockRow>(locks)));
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
            title={transactionTitle(row, locked[row.txid.toLowerCase()])}
            detail={`${contextName(row.context)}, ${short(row.txid)}`}
            onPress={() =>
              push('walletTransactionDetail', {
                row: JSON.stringify(row),
                lockedDuffs: locked[row.txid.toLowerCase()],
              })
            }
          />
        ))}
      </Action>
    </>
  );
}
