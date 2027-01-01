/**
 * Withdraw Platform address credits to a Core address: the default fee rate
 * and the Fibonacci rates Platform accepts (app logic, as in the reference
 * apps), the wallet's own next Core receive address as the destination,
 * the preflight, and the withdrawal of the whole balance or of an amount.
 *
 * Each button makes one call. SwiftExampleApp also runs the preflight again
 * right before it withdraws and refuses when the figures moved; here the
 * last preflight stays on screen next to the withdraw buttons instead.
 */
import React, { useState } from 'react';
import {
  defaultWithdrawalCoreFeePerByte,
  nextCoreReceiveAddress,
  preflightPlatformWithdrawal,
  preflightPlatformWithdrawalAmount,
  preflightPlatformWithdrawalReason,
  withdrawPlatformCredits,
  withdrawPlatformCreditsAmount,
  withdrawalPayout,
} from '@dashevo/react-native-sdk';
import type { PlatformWithdrawalPreflight } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { ChoiceField, Section, TextField } from '../../components/fields';
import { numberArg, requiredNumberArg } from '../../inputs';
import type { ScreenProps } from '../../navigation/types';
import { useSession } from '../../session';
import { fibonacciFeeRates, Field, MAX_FEE_PER_BYTE } from './common';

const RATES = fibonacciFeeRates(MAX_FEE_PER_BYTE).map(String);

/** The last preflight, as one line. */
export function preflightSummary(preflight: PlatformWithdrawalPreflight | null): string {
  if (preflight === null) {
    return 'no preflight yet';
  }
  if (!preflight.canWithdraw) {
    return `cannot withdraw${preflight.reason === null ? '' : `: ${preflight.reason}`}`;
  }
  return `can withdraw ${preflight.netWithdrawable} credits, fee ${preflight.estimatedFee}`;
}

export function WithdrawScreen({ params }: ScreenProps) {
  const { managerId, walletId } = useSession();
  const [accountIndex, setAccountIndex] = useState(params.accountIndex ?? '0');
  const [feePerByte, setFeePerByte] = useState('');
  const [coreAddress, setCoreAddress] = useState('');
  const [coreAccount, setCoreAccount] = useState('0');
  const [amount, setAmount] = useState('');
  const [preflight, setPreflight] = useState<PlatformWithdrawalPreflight | null>(null);

  const account = () => requiredNumberArg(accountIndex);
  const fee = () => requiredNumberArg(feePerByte);

  return (
    <>
      <Section title="Source and fee" testID="withdrawPlatform-form">
        <TextField
          testID="withdrawPlatform-accountIndex-input"
          label="accountIndex (the source Platform payment account)"
          value={accountIndex}
          onChangeText={setAccountIndex}
        />
        <TextField
          testID="withdrawPlatform-coreFeePerByte-input"
          label="coreFeePerByte (duffs per byte; Platform accepts non-zero Fibonacci rates)"
          value={feePerByte}
          onChangeText={setFeePerByte}
        />
        <ChoiceField
          testID="withdrawPlatform-feeRate"
          label="Fibonacci rates up to 10,000"
          options={RATES}
          value={feePerByte}
          onChange={setFeePerByte}
        />
        <TextField
          testID="withdrawPlatform-amount-input"
          label="amount in credits (for the amount calls)"
          value={amount}
          onChangeText={setAmount}
        />
        <TextField
          testID="withdrawPlatform-coreAddress-input"
          label="coreAddress (base58 Core address)"
          value={coreAddress}
          onChangeText={setCoreAddress}
        />
        <Field label="last preflight" value={preflightSummary(preflight)} testID="withdrawPlatform-preflight" />
      </Section>

      <Action
        call="defaultWithdrawalCoreFeePerByte"
        note="Fills coreFeePerByte with the SDK's default rate."
        run={() => defaultWithdrawalCoreFeePerByte()}
        onSuccess={value => setFeePerByte(String(value))}
      />

      <Action
        call="nextCoreReceiveAddress"
        note="Uses managerId and walletId. Fills coreAddress with the wallet's own next Core address; each call can advance it."
        run={() => nextCoreReceiveAddress(managerId, walletId, requiredNumberArg(coreAccount))}
        onSuccess={setCoreAddress}
      >
        <TextField
          testID="nextCoreReceiveAddress-accountIndex-input"
          label="accountIndex (BIP-44 Core account)"
          value={coreAccount}
          onChangeText={setCoreAccount}
        />
      </Action>

      <Action
        call="preflightPlatformWithdrawal"
        note="The whole withdrawable balance, at coreFeePerByte, post-quantum addresses included."
        run={() => preflightPlatformWithdrawal(managerId, walletId, account(), fee())}
        onSuccess={setPreflight}
      />

      <Action
        call="preflightPlatformWithdrawalAmount"
        note="Exactly amount, at coreFeePerByte."
        run={() => preflightPlatformWithdrawalAmount(managerId, walletId, account(), amount, fee())}
        onSuccess={setPreflight}
      />

      <Action
        call="preflightPlatformWithdrawalReason"
        note="Why the account cannot withdraw at coreFeePerByte. Android only; iOS returns it with the preflight."
        run={() => preflightPlatformWithdrawalReason(managerId, walletId, account(), fee())}
      />

      <Action
        call="withdrawalPayout"
        note="Uses managerId. What a withdrawal of amount at coreFeePerByte pays out on Core: the Core fee, which comes out of the amount from protocol version 14, and what arrives at the address. Empty coreFeePerByte: the SDK's default."
        run={() => withdrawalPayout(managerId, amount, numberArg(feePerByte))}
      />

      <Action
        call="withdrawPlatformCredits"
        note="Withdraws the whole withdrawable balance to coreAddress at coreFeePerByte."
        run={() => withdrawPlatformCredits(managerId, walletId, account(), coreAddress, fee())}
      />

      <Action
        call="withdrawPlatformCreditsAmount"
        note="Withdraws exactly amount to coreAddress at coreFeePerByte."
        run={() =>
          withdrawPlatformCreditsAmount(managerId, walletId, {
            accountIndex: account(),
            coreAddress,
            amount,
            coreFeePerByte: fee(),
          })
        }
      />
    </>
  );
}
