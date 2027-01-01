/**
 * The wallet's pending operations, as the reference apps' screen shows them
 * (`PendingOperationsView.swift`, `PendingOperationsScreen.kt`): what was sent
 * with an outcome the wallet did not see, and what it closed lately, where they
 * are kept, and giving one up.
 *
 * The wallet looks for the outcomes by itself. Each button here makes its one
 * call: read the list again after giving one up and after a
 * `pendingOperationResolved` event, which the line at the top counts for this
 * wallet.
 *
 * Giving one up is no cancel, so its acknowledgement is for one operation:
 * another `operationId` takes it back. The wallet, not this screen, refuses a
 * call without it.
 *
 * testIDs: `walletPendingOperations-walletId-input`,
 * `walletPendingOperations-resolved`, and the rows `pendingOperations-row-<n>`,
 * each with `pendingOperations-row-<n>-use-button`.
 */
import React, { useRef, useState } from 'react';
import {
  abandonPendingOperation,
  pendingOperations,
  pendingOperationStoreStatus,
} from '@dashevo/react-native-sdk';
import type { PendingOperation } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { ChoiceField, Section, TextField } from '../../components/fields';
import type { ScreenProps } from '../../navigation/types';
import { useSession } from '../../session';
import { Rows } from '../shielded/Rows';
import { useManagerEvents } from '../sync/syncShared';
import { managerScope } from '../sync/trackedMasternodeLogic';
import { Line, rowsOf } from './parts';
import { pendingOperationLabel } from './walletLogic';

const ACKNOWLEDGEMENTS = ['true', 'false'] as const;
type Acknowledgement = (typeof ACKNOWLEDGEMENTS)[number];

/**
 * Starts over when the session names another manager: an operation read from one,
 * and the acknowledgement given for it, are not the next one's.
 */
export function PendingOperationsScreen(props: ScreenProps) {
  const { managerId, managerStoreNames } = useSession();
  return (
    <PendingOperationsForm
      key={managerScope(managerId, managerStoreNames)}
      {...props}
    />
  );
}

function PendingOperationsForm({ params }: ScreenProps) {
  const session = useSession();
  const { managerId } = session;
  const [walletId, setWalletId] = useState(params.walletId ?? session.walletId);
  const [rows, setRows] = useState<PendingOperation[]>([]);
  const [resolved, setResolved] = useState<{ count: number; last: string }>({
    count: 0,
    last: '',
  });
  const [operationId, setOperationId] = useState('');
  const [acknowledged, setAcknowledged] = useState<Acknowledgement>('false');
  // Bumped when walletId changes: what was read for the old wallet is not this
  // wallet's, a read still running for it included.
  const [clears, setClears] = useState(0);
  const clearEpoch = useRef(0);

  const chooseOperation = (id: string) => {
    setOperationId(id);
    setAcknowledged('false');
  };
  const changeWallet = (text: string) => {
    clearEpoch.current += 1;
    setClears(count => count + 1);
    setRows([]);
    setResolved({ count: 0, last: '' });
    chooseOperation('');
    setWalletId(text);
  };

  useManagerEvents(managerId, event => {
    if (
      event.type === 'pendingOperationResolved' &&
      event.operation.walletId === walletId.toLowerCase()
    ) {
      const last = pendingOperationLabel(event.operation);
      setResolved(({ count }) => ({ count: count + 1, last }));
    }
  });

  return (
    <>
      <Section
        title="Wallet"
        note="Read the list after a write that may have been sent, and after a restart once loadWallets ran."
      >
        <TextField
          testID="walletPendingOperations-walletId-input"
          label="walletId"
          value={walletId}
          onChangeText={changeWallet}
        />
        <Line
          testID="walletPendingOperations-resolved"
          label="Closed while this screen is open (pendingOperationResolved)"
          value={
            resolved.count === 0
              ? '0'
              : `${resolved.count}, last: ${resolved.last}`
          }
        />
      </Section>

      <Action
        call="pendingOperationStoreStatus"
        note="Uses managerId. database: kept on this device, a restart finds them again. inMemory: a restart forgets them."
        run={() => pendingOperationStoreStatus(managerId)}
      />

      <Action
        call="pendingOperations"
        note="Oldest first: the open ones and those closed lately. An open one holds what it spends from, so the same write is refused (code 101). The wallet looks for its outcome by itself. Tap a row for every field; 'use' fills the call below."
        clearKey={clears}
        clearEpoch={clearEpoch}
        run={() => pendingOperations(managerId, walletId)}
        onSuccess={value => setRows(rowsOf<PendingOperation>(value))}
      />
      <Rows
        list="pendingOperations"
        title="Pending operation"
        rows={rows}
        label={pendingOperationLabel}
        actions={[
          {
            name: 'use',
            title: 'use for giving up',
            onPress: operation => chooseOperation(operation.id),
          },
        ]}
      />

      <Action
        call="abandonPendingOperation"
        note="This is not a cancel. The operation may already have executed, and it may still execute later. Giving up only makes the wallet forget it and free what it held, so if you send the same again you may pay twice: check the balance first. The wallet refuses false, and an operation it says cannot be given up (code 104)."
        run={() =>
          abandonPendingOperation(managerId, walletId, {
            operationId,
            acknowledgePossibleExecution: acknowledged === 'true',
          })
        }
      >
        <TextField
          testID="abandonPendingOperation-operationId-input"
          label="operationId (hex)"
          value={operationId}
          onChangeText={chooseOperation}
        />
        <ChoiceField
          testID="abandonPendingOperation-acknowledgePossibleExecution"
          label="acknowledgePossibleExecution (the user accepts it may have executed, or may still)"
          options={ACKNOWLEDGEMENTS}
          value={acknowledged}
          onChange={setAcknowledged}
        />
      </Action>
    </>
  );
}
