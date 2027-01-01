/**
 * Spending from the shielded pool out of it, as the reference apps' send
 * screen does for its "shielded to Platform" and "shielded to Core" flows
 * (`SendViewModel.swift`, `SendTransactionScreen.kt`): unshield to a Platform
 * address and withdraw to a Core address. Transfers within the pool and
 * shielding into it are on the Shielded pool screen; their fees on the
 * Prover and fees screen.
 */
import React, { useState } from 'react';
import {
  shieldedUnshield,
  shieldedUnshieldWithWaitResult,
  shieldedWithdraw,
  shieldedWithdrawWithWaitResult,
} from '@dashevo/react-native-sdk';
import type { ShieldedWithdrawArgs } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Section, TextField } from '../../components/fields';
import { numberArg, requiredNumberArg, withoutOmitted } from '../../inputs';
import { useSession } from '../../session';

export function ShieldedSpendScreen() {
  const { managerId, walletId } = useSession();

  const [unshieldAccount, setUnshieldAccount] = useState('0');
  const [unshieldAddress, setUnshieldAddress] = useState('');
  const [unshieldAmount, setUnshieldAmount] = useState('');

  const [withdrawAccount, setWithdrawAccount] = useState('0');
  const [withdrawAddress, setWithdrawAddress] = useState('');
  const [withdrawAmount, setWithdrawAmount] = useState('');
  const [withdrawFeeRate, setWithdrawFeeRate] = useState('');

  return (
    <>
      <Section
        title="Out of the pool"
        note="Both read the stored mnemonic and prove for about 30 seconds. A maybeSent rejection may still execute: do not send it again; the notes stay reserved until a sync settles them."
      />
      <Action
        call="shieldedUnshield"
        note="Uses managerId and walletId. The fee is spent from the notes on top of the amount."
        run={() =>
          shieldedUnshield(managerId, {
            walletId,
            account: requiredNumberArg(unshieldAccount),
            toPlatformAddress: unshieldAddress,
            amount: unshieldAmount,
          })
        }
      >
        <TextField
          testID="shieldedUnshield-account-input"
          label="account (shielded)"
          value={unshieldAccount}
          onChangeText={setUnshieldAccount}
        />
        <TextField
          testID="shieldedUnshield-toPlatformAddress-input"
          label="toPlatformAddress (bech32m, tdash1... on testnet)"
          value={unshieldAddress}
          onChangeText={setUnshieldAddress}
        />
        <TextField
          testID="shieldedUnshield-amount-input"
          label="amount (credits, a decimal string)"
          value={unshieldAmount}
          onChangeText={setUnshieldAmount}
        />
      </Action>

      <Action
        call="shieldedUnshieldWithWaitResult"
        note="The same unshield with the fields above, returning the evidence of its wait (one step, unshield). It spends notes again: press one of the two. A maybeSent rejection may still execute and keeps its notes reserved until a shielded sync settles them."
        run={() =>
          shieldedUnshieldWithWaitResult(managerId, {
            walletId,
            account: requiredNumberArg(unshieldAccount),
            toPlatformAddress: unshieldAddress,
            amount: unshieldAmount,
          })
        }
      />
      <Action
        call="shieldedWithdraw"
        note="Uses managerId and walletId. The Core fee is taken from the amount (withdrawalPayout on Withdraw to Core says how much)."
        run={() =>
          shieldedWithdraw(
            managerId,
            withoutOmitted<ShieldedWithdrawArgs>({
              walletId,
              account: requiredNumberArg(withdrawAccount),
              toCoreAddress: withdrawAddress,
              amount: withdrawAmount,
              coreFeePerByte: numberArg(withdrawFeeRate),
            }),
          )
        }
      >
        <TextField
          testID="shieldedWithdraw-account-input"
          label="account (shielded)"
          value={withdrawAccount}
          onChangeText={setWithdrawAccount}
        />
        <TextField
          testID="shieldedWithdraw-toCoreAddress-input"
          label="toCoreAddress"
          value={withdrawAddress}
          onChangeText={setWithdrawAddress}
        />
        <TextField
          testID="shieldedWithdraw-amount-input"
          label="amount (credits, a decimal string)"
          value={withdrawAmount}
          onChangeText={setWithdrawAmount}
        />
        <TextField
          testID="shieldedWithdraw-coreFeePerByte-input"
          label="coreFeePerByte (duffs per byte; empty: the SDK's default)"
          value={withdrawFeeRate}
          onChangeText={setWithdrawFeeRate}
        />
      </Action>

      <Action
        call="shieldedWithdrawWithWaitResult"
        note="The same withdrawal with the fields above, returning the evidence of its wait (one step, shielded_withdrawal). It spends notes again: press one of the two."
        run={() =>
          shieldedWithdrawWithWaitResult(
            managerId,
            withoutOmitted<ShieldedWithdrawArgs>({
              walletId,
              account: requiredNumberArg(withdrawAccount),
              toCoreAddress: withdrawAddress,
              amount: withdrawAmount,
              coreFeePerByte: numberArg(withdrawFeeRate),
            }),
          )
        }
      />
    </>
  );
}
