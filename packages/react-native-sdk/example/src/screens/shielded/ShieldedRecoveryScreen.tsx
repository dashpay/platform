/**
 * Recovery of identity debits for shields that did not finish: the records
 * of identity-funded shields the wallet keeps, and abandoning the automatic
 * retry of one after the user acknowledged that the original may still
 * execute. The reference apps show this inside the activity screen
 * (`ShieldedIdentityDebitRecoveryView.swift`,
 * `IdentityShieldRecoverySection.kt`).
 */
import React, { useState } from 'react';
import {
  abandonShieldedIdentityDebit,
  shieldedIdentityDebitRecoveryRecords,
} from '@dashevo/react-native-sdk';
import type { ShieldedIdentityDebitRecoveryRecord } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { ChoiceField, Section, TextField } from '../../components/fields';
import { requiredNumberArg } from '../../inputs';
import { useSession } from '../../session';
import { Rows, rowsOf, short } from './Rows';

const ACKNOWLEDGEMENTS = ['true', 'false'] as const;

function recordLabel(record: ShieldedIdentityDebitRecoveryRecord): string {
  return `${record.status}: #${record.account} ${short(record.activityId)}, identity ${short(record.identityId)}, ${record.amount ?? '?'} credits`;
}

export function ShieldedRecoveryScreen() {
  const { managerId, walletId } = useSession();
  const [records, setRecords] = useState<ShieldedIdentityDebitRecoveryRecord[]>([]);
  const [account, setAccount] = useState('0');
  const [activityId, setActivityId] = useState('');
  const [acknowledged, setAcknowledged] =
    useState<(typeof ACKNOWLEDGEMENTS)[number]>('false');

  return (
    <>
      <Section
        title="Identity debits to recover"
        note="retrying: the wallet retries it; parked: it waits; unknown: its retry was abandoned and it may still execute. 'use' fills the abandon below."
      />
      <Action
        call="shieldedIdentityDebitRecoveryRecords"
        note="Uses managerId and walletId. No keys or signed bytes."
        run={() => shieldedIdentityDebitRecoveryRecords(managerId, walletId)}
        onSuccess={value =>
          setRecords(rowsOf<ShieldedIdentityDebitRecoveryRecord>(value))
        }
      />
      <Rows
        list="shieldedIdentityDebitRecoveryRecords"
        title="Debit record"
        rows={records}
        label={recordLabel}
        actions={[
          {
            name: 'use',
            title: 'use for abandon',
            onPress: record => {
              setAccount(String(record.account));
              setActivityId(record.activityId);
            },
          },
        ]}
      />
      <Action
        call="abandonShieldedIdentityDebit"
        note="Uses managerId and walletId. Stops the retry; it does not cancel a payment already relayed, and a new shield may debit the identity again. Rust refuses false."
        run={() =>
          abandonShieldedIdentityDebit(managerId, {
            walletId,
            account: requiredNumberArg(account),
            activityId,
            acknowledgePossibleExecution: acknowledged === 'true',
          })
        }
      >
        <TextField
          testID="abandonShieldedIdentityDebit-account-input"
          label="account"
          value={account}
          onChangeText={setAccount}
        />
        <TextField
          testID="abandonShieldedIdentityDebit-activityId-input"
          label="activityId (hex)"
          value={activityId}
          onChangeText={setActivityId}
        />
        <ChoiceField
          testID="abandonShieldedIdentityDebit-acknowledgePossibleExecution"
          label="acknowledgePossibleExecution (the user accepts the original may still execute)"
          options={ACKNOWLEDGEMENTS}
          value={acknowledged}
          onChange={setAcknowledged}
        />
      </Action>
    </>
  );
}
