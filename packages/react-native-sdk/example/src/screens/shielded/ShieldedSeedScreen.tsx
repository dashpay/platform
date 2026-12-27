/**
 * Seeding the shielded pool on a devnet or testnet (Rust refuses mainnet),
 * as the reference apps' seed screen does (`SeedShieldedPoolView.swift`,
 * `SeedShieldedPoolScreen.kt`): batches of shields from Core asset locks
 * until the pool holds the target note count, with each batch's progress
 * from the `shieldedSeedProgress` events.
 */
import React, { useState } from 'react';
import { addListener, seedShieldedPoolNotes } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Section, TextField } from '../../components/fields';
import { requiredNumberArg } from '../../inputs';
import { useSession } from '../../session';
import { usePalette } from '../../theme';
import { StartSpv } from '../sync/StartSpv';
import { newOperationId } from './shieldedLogic';
import { IdText } from '../../components/identified';

export function ShieldedSeedScreen() {
  const palette = usePalette();
  const { managerId, walletId } = useSession();
  const [account, setAccount] = useState('0');
  const [target, setTarget] = useState('250');
  const [fundingAccount, setFundingAccount] = useState('0');
  const [progress, setProgress] = useState('idle');

  const seed = () => {
    const operationId = `seed:${newOperationId()}`;
    setProgress('starting');
    const subscription = addListener(event => {
      if (event.type === 'shieldedSeedProgress' && event.operationId === operationId) {
        setProgress(
          `batch ${Number(event.batchIndex) + 1} of about ${event.batchesTotalEstimate}: ${event.poolNotesNow} of ${event.target} notes`,
        );
      }
    });
    return seedShieldedPoolNotes(managerId, {
      walletId,
      account: requiredNumberArg(account),
      targetTotalNotes: target,
      fundingAccount: requiredNumberArg(fundingAccount),
      operationId,
    }).finally(() => subscription.remove());
  };

  return (
    <>
      <StartSpv name="shieldedSeed" managerId={managerId} />

      <Section
        title="Seed the pool"
        note="Each batch adds one real note to the wallet and zero-value fillers, behind one proof, and waits for its execution: 250 notes from an empty pool is about 16 batches. Reads the stored mnemonic."
      />
      <Action
        call="seedShieldedPoolNotes"
        note="Uses managerId and walletId. Progress shows below while it runs."
        run={seed}
      >
        <TextField
          testID="seedShieldedPoolNotes-account-input"
          label="account (shielded; its default address gets the real notes)"
          value={account}
          onChangeText={setAccount}
        />
        <TextField
          testID="seedShieldedPoolNotes-targetTotalNotes-input"
          label="targetTotalNotes (a decimal string)"
          value={target}
          onChangeText={setTarget}
        />
        <TextField
          testID="seedShieldedPoolNotes-fundingAccount-input"
          label="fundingAccount (the Core account of each batch's lock)"
          value={fundingAccount}
          onChangeText={setFundingAccount}
        />
        <IdText testID="seedShieldedPoolNotes-progress" style={{ color: palette.muted }}>
          {`progress: ${progress}`}
        </IdText>
      </Action>
    </>
  );
}
