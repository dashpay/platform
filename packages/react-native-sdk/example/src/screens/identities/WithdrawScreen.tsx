/**
 * Withdraw an identity's credits to a Core address, and list its
 * withdrawals, as the reference apps' withdraw and withdrawals screens.
 * Neither app offers a fee rate for an identity withdrawal. The Core fee and
 * what arrives show under the amount and follow it.
 */
import React, { useState } from 'react';
import {
  identityWithdrawals,
  withdrawCredits,
  withdrawCreditsWithWaitResult,
} from '@dashevo/react-native-sdk';
import type { IdentityWithdrawal } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Section, TextField } from '../../components/fields';
import type { ScreenProps } from '../../navigation/types';
import { useSession } from '../../session';
import { shortId } from './format';
import { RowList } from './rows';
import { CORE_FEE_NOTE, submittedText, useWithdrawalPayout, WithdrawalPayoutRows } from './withdrawalPayout';

export function WithdrawScreen({ params }: ScreenProps) {
  const session = useSession();
  const managerId = params.managerId ?? session.managerId;
  const walletId = params.walletId ?? session.walletId;
  const [identityId, setIdentityId] = useState(params.identityId ?? session.identityId);
  const [amount, setAmount] = useState('');
  const [toAddress, setToAddress] = useState('');
  const [rows, setRows] = useState<IdentityWithdrawal[]>([]);
  const payout = useWithdrawalPayout(managerId, amount);

  return (
    <>
      <Section title="Identity">
        <TextField testID="identity-withdraw-identityId-input" label="identityId" value={identityId} onChangeText={setIdentityId} />
      </Section>

      <Action
        call="withdrawCredits"
        note={`Uses managerId, walletId and identityId. ${CORE_FEE_NOTE}`}
        run={() => withdrawCredits(managerId, walletId, { identityId, amount, toAddress })}
        noteOf={() => (payout === null ? null : submittedText(amount, payout))}
      >
        <TextField testID="withdrawCredits-amount-input" label="amount (credits)" value={amount} onChangeText={setAmount} />
        <WithdrawalPayoutRows payout={payout} prefix="withdrawCredits-" />
        <TextField testID="withdrawCredits-toAddress-input" label="toAddress (Core)" value={toAddress} onChangeText={setToAddress} />
      </Action>

      <Action
        call="withdrawCreditsWithWaitResult"
        note="The same withdrawal with the fields above, returning the evidence of its wait alone (the withdrawal returns nothing). It is a withdrawal of its own: press one of the two."
        run={() => withdrawCreditsWithWaitResult(managerId, walletId, { identityId, amount, toAddress })}
        noteOf={() => (payout === null ? null : submittedText(amount, payout))}
      />

      <Action
        call="identityWithdrawals"
        note="Uses managerId, walletId and identityId. Read from Platform with proof, newest first."
        run={() => identityWithdrawals(managerId, walletId, identityId)}
        onSuccess={list => setRows(Array.isArray(list) ? list : [])}
      />
      <RowList
        list="withdrawals"
        title="Withdrawals"
        empty="None read yet."
        rows={rows.map(row => ({
          title: `${row.amountCredits} credits: ${row.statusLabel}${row.isFinal ? '' : ' (pending)'}`,
          detail: `${row.destination ?? 'no address'} · ${shortId(row.id)}`,
        }))}
      />
    </>
  );
}
