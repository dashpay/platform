/**
 * Seeding the shielded pool on a devnet or testnet (Rust refuses mainnet),
 * as the reference apps' seed screen does (`SeedShieldedPoolView.swift`,
 * `SeedShieldedPoolScreen.kt`): batches of shields from Core asset locks
 * until the pool holds the target note count, with each batch's progress
 * from the `shieldedSeedProgress` events.
 */
import React, { useState } from 'react';
import { addListener, seedShieldedPoolNotes, seedShieldedPoolNotesWithWaitResult } from '@dashevo/react-native-sdk';
import type { SeedShieldedPoolNotesArgs } from '@dashevo/react-native-sdk';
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

  /**
   * A seed run with the fields above, through `send` (the plain call or its
   * `...WithWaitResult` form), with each batch's progress.
   */
  const seed = <T,>(send: (args: SeedShieldedPoolNotesArgs) => Promise<T>) => {
    const operationId = `seed:${newOperationId()}`;
    setProgress('starting');
    const subscription = addListener(event => {
      if (event.type === 'shieldedSeedProgress' && event.operationId === operationId) {
        setProgress(
          `batch ${Number(event.batchIndex) + 1} of about ${event.batchesTotalEstimate}: ${event.poolNotesNow} of ${event.target} notes`,
        );
      }
    });
    return send({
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
        run={() => seed(args => seedShieldedPoolNotes(managerId, args))}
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

      <Action
        call="seedShieldedPoolNotesWithWaitResult"
        note="The same run with the fields above, returning the evidence of its waits: one shield_from_asset_lock step per batch, in the order they were sent (read the whole list), and no steps when the pool was already at its target, which here means nothing was sent. It runs batches of its own: press one of the two."
        run={() => seed(args => seedShieldedPoolNotesWithWaitResult(managerId, args))}
      />
    </>
  );
}
