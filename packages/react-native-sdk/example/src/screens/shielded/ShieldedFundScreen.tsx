/**
 * Funding the shielded pool from the wallet's Core funds, as the reference
 * apps' fund sheet does (`ShieldedFundFromAssetLockView.swift`,
 * `ShieldedFundScreen.kt`):
 *
 * - an asset lock of a chosen amount, paying the wallet's own shielded
 *   address or anyone's (the iOS app's "send Core funds to a shielded
 *   recipient" is this call with another recipient), with its progress: the
 *   steps the call goes through, and the lock's outpoint as soon as it is
 *   built (`shieldedAssetLockBuilt`);
 * - "Max", a wallet drain: preview, the drain rules, then the drain under an
 *   operation id held first (see `shieldedLogic.ts`).
 *
 * An unfinished funding or drain is resumed from the Pending fundings screen.
 */
import React, { useState } from 'react';
import {
  addListener,
  isDashSdkError,
  shieldedDefaultAddress,
  shieldedFundFromAssetLock,
  shieldedFundFromAssetLockWithWaitResult,
  shieldedFundFromWalletDrain,
  shieldedFundFromWalletDrainWithWaitResult,
  shieldedWalletDrainPreview,
  walletDrainPreviewAllowsStart,
  walletDrainStartOffered,
} from '@dashevo/react-native-sdk';
import type {
  Network,
  ShieldedFundFromAssetLockArgs,
  ShieldedFundFromWalletDrainArgs,
  WalletDrainOutcome,
  WalletDrainPreview,
  WalletDrainPreviewStatus,
  WalletDrainWithEvidence,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Button, ChoiceField, Section, TextField } from '../../components/fields';
import { optionalText, requiredNumberArg, withoutOmitted } from '../../inputs';
import { NETWORKS } from '../../networks';
import { useSession } from '../../session';
import { usePalette } from '../../theme';
import { StartSpv } from '../sync/StartSpv';
import { drainStore, newOperationId } from './shieldedLogic';
import { ShieldedTransferHoldNotice } from './ShieldedTransferHoldNotice';
import { thenReadHold, useWalletHold } from './shieldedTransferHolds';
import { IdText } from '../../components/identified';
import { heldPaymentNote, platformRefusalNote } from '../../format';

const PREVIEW_STATUSES: readonly WalletDrainPreviewStatus[] = [
  'ready',
  'insufficientFunds',
  'inputLimitMayBeExceeded',
];

/**
 * What a failed funding left behind, from the error's delivery class, as the
 * reference apps word it (`PaymentFailure.swift`, `PaymentFailure.kt`). A
 * `maybeSent` one the package marked as Platform's refusal says so instead
 * of "may still execute".
 */
export function fundingFailure(error: unknown): string {
  if (!isDashSdkError(error)) {
    return 'failed';
  }
  switch (error.delivery) {
    case 'lockHeld':
      return 'failed: an asset lock is held. Resume it from Pending fundings; do not fund again.';
    case 'maybeSent': {
      const refusal = platformRefusalNote(error);
      return refusal === null
        ? 'failed, but it may still execute: do not fund again. A later sync shows the note.'
        : `failed: ${refusal}`;
    }
    case 'notSent':
      return heldPaymentNote(error) ?? 'failed: nothing was sent.';
    default:
      return 'failed';
  }
}

export function ShieldedFundScreen() {
  const palette = usePalette();
  const { managerId, walletId } = useSession();
  const walletHold = useWalletHold(managerId, walletId);

  const [fundAccount, setFundAccount] = useState('0');
  const [fundDuffs, setFundDuffs] = useState('');
  const [fundRecipient, setFundRecipient] = useState('');
  const [fundSurplus, setFundSurplus] = useState('');
  const [fundOperationId, setFundOperationId] = useState('');
  const [fundProgress, setFundProgress] = useState('idle');

  const [previewAccount, setPreviewAccount] = useState('0');
  const [previewStatus, setPreviewStatus] =
    useState<WalletDrainPreviewStatus>('ready');
  const [network, setNetwork] = useState<Network>('testnet');

  const [drainOperationId, setDrainOperationId] = useState(newOperationId);
  const [drainAccount, setDrainAccount] = useState('0');
  const [drainRecipient, setDrainRecipient] = useState('');
  const [drainMinimumLock, setDrainMinimumLock] = useState('');
  const [drainMinimumRecipient, setDrainMinimumRecipient] = useState('');

  const fillOwnAddress = (fill: (address: string) => void) => {
    shieldedDefaultAddress(managerId, walletId, 0).then(
      address => fill(address ?? ''),
      () => fill(''),
    );
  };

  /**
   * A funding from an asset lock with the fields above, through `send` (the
   * plain call or its `...WithWaitResult` form), with its progress.
   */
  const fund = <T,>(send: (args: ShieldedFundFromAssetLockArgs) => Promise<T>) => {
    const operationId = optionalText(fundOperationId) ?? `fund:${newOperationId()}`;
    setFundProgress('building the asset lock');
    const subscription = addListener(event => {
      if (event.type === 'shieldedAssetLockBuilt' && event.operationId === operationId) {
        setFundProgress(
          `asset lock ${event.outPoint} built; waiting for its InstantSend or ChainLock proof, then proving and submitting`,
        );
      }
    });
    return thenReadHold(managerId, walletId, () =>
      send(
        withoutOmitted<ShieldedFundFromAssetLockArgs>({
          walletId,
          fundingAccount: requiredNumberArg(fundAccount),
          amountDuffs: fundDuffs,
          recipient: fundRecipient,
          surplusOutput: optionalText(fundSurplus),
          operationId,
        }),
      ),
    ).then(
      value => {
        setFundProgress('submitted: the note arrives with a later shielded sync');
        return value;
      },
      error => {
        setFundProgress(fundingFailure(error));
        throw error;
      },
    ).finally(() => subscription.remove());
  };

  /**
   * A wallet drain with the fields above, through `send` (the plain call or
   * its `...WithWaitResult` form), its operation id held first.
   */
  const drain = <T,>(send: (args: ShieldedFundFromWalletDrainArgs) => Promise<T>) => {
    const fundingAccount = requiredNumberArg(drainAccount);
    // Held before the call, as the reference apps store it first: a repeated
    // id names the same drain, and after an unknown result it is read again,
    // never replaced.
    drainStore.add({
      operationId: drainOperationId,
      walletId,
      fundingAccount,
      recipient: drainRecipient,
    });
    return thenReadHold(managerId, walletId, () =>
      send(
        withoutOmitted<ShieldedFundFromWalletDrainArgs>({
          walletId,
          operationId: drainOperationId,
          fundingAccount,
          recipient: drainRecipient,
          minimumLockDuffs: optionalText(drainMinimumLock),
          minimumRecipientCredits: optionalText(drainMinimumRecipient),
        }),
      ),
    );
  };

  return (
    <>
      <StartSpv name="shieldedFund" managerId={managerId} />

      <Section
        title="From an asset lock"
        note="The lock pays the recipient its value less the pool fee: the wallet's own address, or anyone's shielded address. Reads the stored mnemonic. The ChainLock wait has no deadline. While an earlier shielded transfer holds the wallet, it stands here: the wallet refuses a payment, a drain included, only for whom that transfer may pay, so the buttons stay on."
      >
        <ShieldedTransferHoldNotice
          name="shieldedFund"
          managerId={managerId}
          walletId={walletId}
          walletHold={walletHold}
        />
      </Section>
      <Action
        call="shieldedFundFromAssetLock"
        note="Uses managerId and walletId. The lock's outpoint shows below once it is built."
        run={() => fund(args => shieldedFundFromAssetLock(managerId, args))}
      >
        <TextField
          testID="shieldedFundFromAssetLock-fundingAccount-input"
          label="fundingAccount (the Core account)"
          value={fundAccount}
          onChangeText={setFundAccount}
        />
        <TextField
          testID="shieldedFundFromAssetLock-amountDuffs-input"
          label="amountDuffs (the lock value, a decimal string)"
          value={fundDuffs}
          onChangeText={setFundDuffs}
          placeholder="100000"
        />
        <TextField
          testID="shieldedFundFromAssetLock-recipient-input"
          label="recipient (43-byte shielded address, hex)"
          value={fundRecipient}
          onChangeText={setFundRecipient}
        />
        <Button
          testID="shieldedFundFromAssetLock-ownAddress-button"
          title="use this wallet's address (shieldedDefaultAddress, account 0)"
          onPress={() => fillOwnAddress(setFundRecipient)}
        />
        <TextField
          testID="shieldedFundFromAssetLock-surplusOutput-input"
          label="surplusOutput (Platform address storage bytes, hex; empty: left out)"
          value={fundSurplus}
          onChangeText={setFundSurplus}
        />
        <TextField
          testID="shieldedFundFromAssetLock-operationId-input"
          label="operationId (names the events; empty: a new one per press)"
          value={fundOperationId}
          onChangeText={setFundOperationId}
        />
        <IdText
          testID="shieldedFundFromAssetLock-progress"
          style={{ color: palette.muted }}
        >
          {`progress: ${fundProgress}`}
        </IdText>
      </Action>

      <Action
        call="shieldedFundFromAssetLockWithWaitResult"
        note="The same funding with the fields above, returning the evidence of its wait (one step, shield_from_asset_lock). It builds a lock of its own and pays again: press one of the two. A lockHeld rejection names the lock: resume it from Pending fundings, never fund again."
        run={() => fund(args => shieldedFundFromAssetLockWithWaitResult(managerId, args))}
      />

      <Section
        title="Max (wallet drain)"
        note="Preview first; the preview fills the drain's minimums and the status rule below. Rust picks the inputs and the amount."
      />
      <Action
        call="shieldedWalletDrainPreview"
        note="Uses managerId and walletId. Reserves, signs and sends nothing."
        run={() =>
          shieldedWalletDrainPreview(
            managerId,
            walletId,
            requiredNumberArg(previewAccount),
          )
        }
        onSuccess={(preview: WalletDrainPreview | null) => {
          if (preview) {
            setPreviewStatus(preview.status);
            setDrainAccount(previewAccount);
            setDrainMinimumLock(preview.estimatedLockDuffs ?? '');
            setDrainMinimumRecipient(preview.estimatedRecipientCredits ?? '');
          }
        }}
      >
        <TextField
          testID="shieldedWalletDrainPreview-fundingAccount-input"
          label="fundingAccount"
          value={previewAccount}
          onChangeText={setPreviewAccount}
        />
      </Action>
      <Action
        call="walletDrainPreviewAllowsStart"
        note="Rust's rule: whether a drain may start after a preview with this status."
        run={() => walletDrainPreviewAllowsStart(previewStatus)}
      >
        <ChoiceField
          testID="walletDrainPreviewAllowsStart-status"
          label="status"
          options={PREVIEW_STATUSES}
          value={previewStatus}
          onChange={setPreviewStatus}
        />
      </Action>
      <Action
        call="walletDrainStartOffered"
        note="Rust's rule: whether a new drain is offered on the network (recovering one always is)."
        run={() => walletDrainStartOffered(network)}
      >
        <ChoiceField
          testID="walletDrainStartOffered-network"
          label="network"
          options={NETWORKS}
          value={network}
          onChange={setNetwork}
        />
      </Action>
      <Action
        call="shieldedFundFromWalletDrain"
        note="Uses managerId and walletId. The operation id is held (Pending fundings lists it) before the call. A failed drain resolves with its state, lock and error."
        run={() => drain(args => shieldedFundFromWalletDrain(managerId, args))}
        onSuccess={(outcome: WalletDrainOutcome | null) => {
          if (outcome) {
            drainStore.update(drainOperationId, {
              lastRead: outcome.state,
              outpoint: outcome.outpoint,
            });
          }
        }}
      >
        <TextField
          testID="shieldedFundFromWalletDrain-operationId-input"
          label="operationId (a UUID; keep it after an unknown result)"
          value={drainOperationId}
          onChangeText={setDrainOperationId}
        />
        <Button
          testID="shieldedFundFromWalletDrain-newOperationId-button"
          title="new operation id (a new drain)"
          onPress={() => setDrainOperationId(newOperationId())}
        />
        <TextField
          testID="shieldedFundFromWalletDrain-fundingAccount-input"
          label="fundingAccount"
          value={drainAccount}
          onChangeText={setDrainAccount}
        />
        <TextField
          testID="shieldedFundFromWalletDrain-recipient-input"
          label="recipient (the wallet's own address for Max)"
          value={drainRecipient}
          onChangeText={setDrainRecipient}
        />
        <Button
          testID="shieldedFundFromWalletDrain-ownAddress-button"
          title="use this wallet's address (shieldedDefaultAddress, account 0)"
          onPress={() => fillOwnAddress(setDrainRecipient)}
        />
        <TextField
          testID="shieldedFundFromWalletDrain-minimumLockDuffs-input"
          label="minimumLockDuffs (empty: left out)"
          value={drainMinimumLock}
          onChangeText={setDrainMinimumLock}
        />
        <TextField
          testID="shieldedFundFromWalletDrain-minimumRecipientCredits-input"
          label="minimumRecipientCredits (empty: left out)"
          value={drainMinimumRecipient}
          onChangeText={setDrainMinimumRecipient}
        />
      </Action>

      <Action
        call="shieldedFundFromWalletDrainWithWaitResult"
        note="The same drain with the fields above and the same operation id, resolving with { outcome, evidence }: the plain outcome, and the evidence of its wait (one step, shield_from_asset_lock), null whenever the outcome has an error. The step can be absent: earlierResultAdopted (an earlier attempt consumed the lock; nothing sent) or effectProvedByLaterRead (refused as spending a consumed lock, which a read then proved; which submission consumed it is not shown)."
        run={() => drain(args => shieldedFundFromWalletDrainWithWaitResult(managerId, args))}
        onSuccess={(written: WalletDrainWithEvidence | null) => {
          if (written) {
            drainStore.update(drainOperationId, {
              lastRead: written.outcome.state,
              outpoint: written.outcome.outpoint,
            });
          }
        }}
      />
    </>
  );
}
