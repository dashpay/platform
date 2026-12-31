/**
 * The Halo 2 prover and the shielded fee estimates: the readiness line and
 * warm-up the reference apps run when a shielded send, fund or top-up screen
 * opens, and the fee they show before the user confirms
 * (`SendTransactionView.swift`, `SendTransactionScreen.kt`).
 */
import React, { useState } from 'react';
import {
  estimateShieldedFee,
  isShieldedProverReady,
  warmUpShieldedProver,
} from '@dashevo/react-native-sdk';
import type { ShieldedFeeKind } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { ChoiceField, Section, TextField } from '../../components/fields';
import { requiredNumberArg } from '../../inputs';
import { useSession } from '../../session';

const FEE_KINDS: readonly ShieldedFeeKind[] = [
  'transfer',
  'unshield',
  'withdrawal',
  'shieldFromIdentity',
  'identityTopUpFromPool',
  'tokenPurchaseFromPool',
];

export function ShieldedProverScreen() {
  const { managerId } = useSession();
  const [kind, setKind] = useState<ShieldedFeeKind>('transfer');
  const [numActions, setNumActions] = useState('2');

  return (
    <>
      <Section
        title="Prover"
        note="The proving key is built once per process, in about 30 seconds. A spend before that builds it first."
      />
      <Action
        call="isShieldedProverReady"
        note="Needs no manager."
        run={() => isShieldedProverReady()}
      />
      <Action
        call="warmUpShieldedProver"
        note="Needs no manager. Resolves once the key is built."
        run={() => warmUpShieldedProver()}
      />

      <Section
        title="Fees"
        note="The consensus fee of a pool-paid transition at the network's protocol version, in credits. A single-note spend with change has 2 actions."
      />
      <Action
        call="estimateShieldedFee"
        note="Uses managerId."
        run={() =>
          estimateShieldedFee(managerId, kind, requiredNumberArg(numActions))
        }
      >
        <ChoiceField
          testID="estimateShieldedFee-kind"
          label="kind"
          options={FEE_KINDS}
          value={kind}
          onChange={setKind}
        />
        <TextField
          testID="estimateShieldedFee-numActions-input"
          label="numActions (empty: passed as undefined)"
          value={numActions}
          onChangeText={setNumActions}
        />
      </Action>
    </>
  );
}
