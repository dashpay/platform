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

/** The SDK's payout of `amount` (credits), `null` when it cannot name one. */
async function payoutOf(managerId: string, amount: string): Promise<WithdrawalPayout | null> {
  try {
    return await withdrawalPayout(managerId, amount);
  } catch {
    // The withdrawal itself says what is wrong with its arguments.
    return null;
  }
}

/**
 * The payout of `amount` (credits, as typed), asked again when it changes;
 * `null` without an amount above zero, and until the SDK answered for it.
 */
export function useWithdrawalPayout(managerId: string, amount: string | null): WithdrawalPayout | null {
  const [answer, setAnswer] = useState<{ amount: string; payout: WithdrawalPayout | null } | null>(null);
  const asked = managerId !== '' && amount !== null && /^0*[1-9]\d*$/.test(amount) ? amount : null;
  useEffect(() => {
    if (asked === null) {
      return;
    }
    let current = true;
    payoutOf(managerId, asked).then(payout => {
      if (current) {
        setAnswer({ amount: asked, payout });
      }
    });
    return () => {
      current = false;
    };
  }, [managerId, asked]);
  // Never the answer for another amount.
  return answer !== null && answer.amount === asked ? answer.payout : null;
}

/**
 * The Core fee and what arrives (`<prefix>coreFee`, `<prefix>payout`), or
 * that the amount does not cover the fee (`<prefix>payoutProblem`).
 */
export function WithdrawalPayoutRows({ payout, prefix }: { payout: WithdrawalPayout | null; prefix: string }) {
  if (payout === null) {
    return null;
  }
  const coreFee = creditsAsDash(payout.coreFee);
  return payout.payout === '0' ? (
    <Field
      testID={`${prefix}payoutProblem`}
      label="Too small"
      value={`The amount does not cover the Core fee of ${coreFee}.`}
    />
  ) : (
    <>
      <Field testID={`${prefix}coreFee`} label="Core fee" value={coreFee} />
      <Field testID={`${prefix}payout`} label="Arrives at the address" value={creditsAsDash(payout.payout)} />
    </>
  );
}

/** What a submitted withdrawal of `amount` (credits) comes to: only the amount without a payout. */
export function submittedText(amount: string, payout: WithdrawalPayout | null): string {
  const withdrawn = `Withdrawal submitted. Withdrawn: ${creditsAsDash(amount)}.`;
  return payout === null
    ? withdrawn
    : `${withdrawn} Core fee: ${creditsAsDash(payout.coreFee)}. Arrives at the address: ${creditsAsDash(payout.payout)}.`;
}
