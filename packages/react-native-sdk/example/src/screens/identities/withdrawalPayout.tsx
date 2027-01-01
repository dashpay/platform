/**
 * What a withdrawal to Core pays out, beside the amount of a withdrawal form:
 * the Core fee and what arrives at the address, in the words of the reference
 * apps (`WithdrawalPayoutText` in both). The amounts are the SDK's
 * (`withdrawalPayout`), at its default fee rate, which identity withdrawals
 * and masternode claims always pay.
 */
import React, { useEffect, useState } from 'react';
import { withdrawalPayout } from '@dashevo/react-native-sdk';
import type { WithdrawalPayout } from '@dashevo/react-native-sdk';
import { Field } from '../addresses/common';
import { creditsAsDash } from '../names/Rows';

export const CORE_FEE_NOTE = 'From protocol version 14 the Core fee comes out of the amount.';

/** `amount` (as typed) when it is a whole number of credits above zero, else `null`. */
function creditsOf(amount: string | null): string | null {
  return amount !== null && /^0*[1-9]\d*$/.test(amount) ? amount : null;
}

/** The SDK's payout of `amount` (credits), `null` when it cannot name one. */
async function payoutOf(managerId: string, amount: string | null): Promise<WithdrawalPayout | null> {
  const credits = creditsOf(amount);
  if (managerId === '' || credits === null) {
    return null;
  }
  try {
    return await withdrawalPayout(managerId, credits);
  } catch {
    // The withdrawal itself says what is wrong with its arguments.
    return null;
  }
}

/**
 * The payout of `amount` (credits, as typed), asked again when it or the
 * manager changes, and when `submitted`, the text of the last withdrawal, does:
 * a withdrawal can learn a newer protocol version. `null` without an amount
 * above zero, and until the SDK answered for it.
 */
export function useWithdrawalPayout(
  managerId: string,
  amount: string | null,
  submitted: string | null = null,
): WithdrawalPayout | null {
  const [answer, setAnswer] = useState<{
    managerId: string;
    amount: string | null;
    payout: WithdrawalPayout | null;
  } | null>(null);
  useEffect(() => {
    let current = true;
    payoutOf(managerId, amount).then(payout => {
      if (current) {
        setAnswer({ managerId, amount, payout });
      }
    });
    return () => {
      current = false;
    };
  }, [managerId, amount, submitted]);
  // Never the answer for another amount or another manager.
  return answer !== null && answer.managerId === managerId && answer.amount === amount ? answer.payout : null;
}

/**
 * The Core fee and what arrives (`<prefix>coreFee`, `<prefix>payout`), or that
 * `amount` is below the smallest withdrawal (`<prefix>payoutProblem`).
 */
export function WithdrawalPayoutRows({
  amount,
  payout,
  prefix,
}: {
  /** The credits `payout` is the answer for. */
  amount: string | null;
  payout: WithdrawalPayout | null;
  prefix: string;
}) {
  if (amount === null || payout === null) {
    return null;
  }
  const coreFee = creditsAsDash(payout.coreFee);
  return BigInt(amount) < BigInt(payout.minimum) ? (
    <Field
      testID={`${prefix}payoutProblem`}
      label="Too small"
      value={
        `The smallest withdrawal is ${creditsAsDash(payout.minimum)}.` +
        (payout.coreFee === '0' ? '' : ` It includes the Core fee of ${coreFee}.`)
      }
    />
  ) : (
    <>
      <Field testID={`${prefix}coreFee`} label="Core fee" value={coreFee} />
      <Field testID={`${prefix}payout`} label="Arrives at the address" value={creditsAsDash(payout.payout)} />
    </>
  );
}

/**
 * What a submitted withdrawal of `amount` (credits) comes to. Asked after it:
 * the withdrawal can learn a newer protocol version, with other rules for the
 * fee. Only the amount when the SDK cannot name a payout.
 */
export async function submittedText(managerId: string, amount: string): Promise<string> {
  const payout = await payoutOf(managerId, amount);
  const withdrawn = `Withdrawal submitted. Withdrawn: ${creditsAsDash(amount)}.`;
  return payout === null
    ? withdrawn
    : `${withdrawn} Core fee: ${creditsAsDash(payout.coreFee)}. Arrives at the address: ${creditsAsDash(payout.payout)}.`;
}
