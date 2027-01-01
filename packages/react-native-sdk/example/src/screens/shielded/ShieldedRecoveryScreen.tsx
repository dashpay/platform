/**
 * Recovery of identity debits for shields a version of the app from before the
 * wallet's pending operations sent and that did not finish (a shield sent now
 * is on `PendingOperationsScreen`): the records the wallet keeps of them, and abandoning the automatic
 * retry of one after the user acknowledged that the original may still
 * execute. The reference apps show this inside the activity screen
 * (`ShieldedIdentityDebitRecoveryView.swift`,
 * `IdentityShieldRecoverySection.kt`).
 *
 * Below it the calls of the wallet's hold after a shielded transfer of unknown
 * outcome, one button each. The screens that send one show the hold
 * (`ShieldedTransferHoldNotice.tsx`).
 */
import React, { useState } from 'react';
import {
  abandonShieldedIdentityDebit,
  releaseShieldedTransferHold,
  releaseUnreadableShieldedTransferHold,
  shieldedIdentityDebitRecoveryRecords,
  shieldedTransferHold,
} from '@dashevo/react-native-sdk';
import type {
  ShieldedIdentityDebitRecoveryRecord,
  ShieldedTransferHold,
  UnresolvedShieldedTransfer,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { ChoiceField, Section, TextField } from '../../components/fields';
import { requiredNumberArg } from '../../inputs';
import { useSession } from '../../session';
import { Rows, rowsOf, short } from './Rows';

const ACKNOWLEDGEMENTS = ['true', 'false'] as const;

function recordLabel(record: ShieldedIdentityDebitRecoveryRecord): string {
  return `${record.status}: #${record.account} ${short(record.activityId)}, identity ${short(record.identityId)}, ${record.amount ?? '?'} credits`;
}

function transferLabel(transfer: UnresolvedShieldedTransfer): string {
  return `#${transfer.account} ${short(transfer.activityId)}, ${
    transfer.amount ?? '?'
  } credits to ${
    transfer.recipient === null ? '?' : short(transfer.recipient)
  }`;
}

export function ShieldedRecoveryScreen() {
  const { managerId, walletId } = useSession();
  const [records, setRecords] = useState<ShieldedIdentityDebitRecoveryRecord[]>([]);
  const [account, setAccount] = useState('0');
  const [activityId, setActivityId] = useState('');
  const [acknowledged, setAcknowledged] =
    useState<(typeof ACKNOWLEDGEMENTS)[number]>('false');
  const [transfers, setTransfers] = useState<UnresolvedShieldedTransfer[]>([]);
  const [heldAccount, setHeldAccount] = useState('0');
  const [heldActivityId, setHeldActivityId] = useState('');
  const [heldAcknowledged, setHeldAcknowledged] =
    useState<(typeof ACKNOWLEDGEMENTS)[number]>('false');
  const [unreadableAcknowledged, setUnreadableAcknowledged] =
    useState<(typeof ACKNOWLEDGEMENTS)[number]>('false');

  return (
    <>
      <Section
        title="Identity debits to recover"
        note="Only shields from an identity that an older version of the app sent. One sent now is under Wallets > Pending operations. retrying: the wallet retries it; parked: it waits; unknown: its retry was abandoned and it may still execute. 'use' fills the abandon below."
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

      <Section
        title="Shielded transfers that hold the wallet"
        note="While one is listed, or unreadable is true, the wallet refuses another shielded transfer (code 133). A shielded sync settles a listed one. 'use' fills the release below."
      />
      <Action
        call="shieldedTransferHold"
        note="Uses managerId and walletId. Read from the wallet's own records."
        run={() => shieldedTransferHold(managerId, walletId)}
        onSuccess={(hold: ShieldedTransferHold | null) =>
          setTransfers(hold?.transfers ?? [])
        }
      />
      <Rows
        list="shieldedTransferHold"
        title="Shielded transfer"
        rows={transfers}
        label={transferLabel}
        actions={[
          {
            name: 'use',
            title: 'use for release',
            onPress: transfer => {
              setHeldAccount(String(transfer.account));
              setHeldActivityId(transfer.activityId);
            },
          },
        ]}
      />
      <Action
        call="releaseShieldedTransferHold"
        note="Uses managerId and walletId. Run a shielded sync first. It cancels nothing: the transfer may have executed, or may still, so a new payment may pay twice. Rust refuses false."
        run={() =>
          releaseShieldedTransferHold(managerId, {
            walletId,
            account: requiredNumberArg(heldAccount),
            activityId: heldActivityId,
            acknowledgePossibleExecution: heldAcknowledged === 'true',
          })
        }
      >
        <TextField
          testID="releaseShieldedTransferHold-account-input"
          label="account"
          value={heldAccount}
          onChangeText={setHeldAccount}
        />
        <TextField
          testID="releaseShieldedTransferHold-activityId-input"
          label="activityId (hex)"
          value={heldActivityId}
          onChangeText={setHeldActivityId}
        />
        <ChoiceField
          testID="releaseShieldedTransferHold-acknowledgePossibleExecution"
          label="acknowledgePossibleExecution (the user accepts the transfer may have executed, or may still)"
          options={ACKNOWLEDGEMENTS}
          value={heldAcknowledged}
          onChange={setHeldAcknowledged}
        />
      </Action>
      <Action
        call="releaseUnreadableShieldedTransferHold"
        note="Uses managerId and walletId. For unreadable: saved spends the wallet cannot read, which no sync settles. It covers those of now. A new payment may pay twice. Rust refuses false."
        run={() =>
          releaseUnreadableShieldedTransferHold(managerId, {
            walletId,
            acknowledgePossibleExecution: unreadableAcknowledged === 'true',
          })
        }
      >
        <ChoiceField
          testID="releaseUnreadableShieldedTransferHold-acknowledgePossibleExecution"
          label="acknowledgePossibleExecution (the user accepts what cannot be read may have executed, or may still)"
          options={ACKNOWLEDGEMENTS}
          value={unreadableAcknowledged}
          onChange={setUnreadableAcknowledged}
        />
      </Action>
    </>
  );
}
