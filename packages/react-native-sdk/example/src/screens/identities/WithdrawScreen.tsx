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
import type { IdentityWithdrawal, WithdrawCreditsArgs } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Section, TextField } from '../../components/fields';
import type { ScreenProps } from '../../navigation/types';
import { useScoped } from '../../scoped';
import { useSession } from '../../session';
import { Field } from '../addresses/common';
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
  // What the last withdrawal that went through comes to. It names its own
  // amount, so it reads right whichever press is still running.
  const [submitted, setSubmitted] = useScoped<string>(`${managerId}|${identityId}`);

  const payout = useWithdrawalPayout(managerId, amount, submitted);

  const withdraw = async <T,>(send: (args: WithdrawCreditsArgs) => Promise<T>): Promise<T> => {
    const result = await send({ identityId, amount, toAddress });
    submittedText(managerId, amount).then(setSubmitted);
    return result;
  };

  return (
    <>
      <Section title="Identity">
        <TextField testID="identity-withdraw-identityId-input" label="identityId" value={identityId} onChangeText={setIdentityId} />
      </Section>

      <Action
        call="withdrawCredits"
        note={`Uses managerId, walletId and identityId. ${CORE_FEE_NOTE}`}
        run={() => withdraw(args => withdrawCredits(managerId, walletId, args))}
      >
        <TextField testID="withdrawCredits-amount-input" label="amount (credits)" value={amount} onChangeText={setAmount} />
        <WithdrawalPayoutRows amount={amount} payout={payout} prefix="withdrawCredits-" />
        {submitted === null ? null : (
          <Field testID="withdrawCredits-submitted" label="Last withdrawal" value={submitted} />
        )}
        <TextField testID="withdrawCredits-toAddress-input" label="toAddress (Core)" value={toAddress} onChangeText={setToAddress} />
      </Action>

      <Action
        call="withdrawCreditsWithWaitResult"
        note="The same withdrawal with the fields above, returning the evidence of its wait alone (the withdrawal returns nothing). It is a withdrawal of its own: press one of the two."
        run={() => withdraw(args => withdrawCreditsWithWaitResult(managerId, walletId, args))}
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
