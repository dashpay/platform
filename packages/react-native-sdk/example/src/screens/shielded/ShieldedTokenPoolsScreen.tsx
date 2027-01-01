/**
 * The token shielded pools, as the reference apps' token pools screen shows
 * them (`ShieldedTokenPoolsView.swift`; `ShieldedTokenPoolsScreen.kt`,
 * `ShieldedTokenSpendScreens.kt`): the wallet's balances in the pools it
 * watches (rows with their detail; 'use' fills the spends below), watching
 * and unwatching a pool, and spending from it: the spend preview, a transfer
 * within the pool and an unshield into an identity's balance.
 *
 * The identity-funded variants (transfer, unshield and burn with the fee
 * paid by `identityId` in credits) are in both SDKs, though KotlinExampleApp
 * has no screen for them.
 */
import React, { useState } from 'react';
import {
  shieldedTokenBurnFromPoolFromIdentity,
  shieldedTokenBurnFromPoolFromIdentityWithWaitResult,
  shieldedTokenPoolBalances,
  shieldedTokenPoolUnwatch,
  shieldedTokenPoolWatch,
  shieldedTokenSpendPreview,
  shieldedTokenTransfer,
  shieldedTokenTransferWithWaitResult,
  shieldedTokenTransferFromIdentity,
  shieldedTokenTransferFromIdentityWithWaitResult,
  shieldedTokenUnshield,
  shieldedTokenUnshieldWithWaitResult,
  shieldedTokenUnshieldFromIdentity,
  shieldedTokenUnshieldFromIdentityWithWaitResult,
} from '@dashevo/react-native-sdk';
import type {
  ShieldedTokenPoolBalance,
  ShieldedTokenPoolSpendKind,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { ChoiceField, Section } from '../../components/fields';
import { requiredNumberArg } from '../../inputs';
import { useSession } from '../../session';
import { FieldSet, useFieldValues } from './FieldSet';
import type { FieldSpec } from './FieldSet';
import { Rows, rowsOf, short } from './Rows';

const ACCOUNT: FieldSpec = { name: 'account', label: 'account (shielded)', initial: '0' };
const CONTRACT: FieldSpec = { name: 'contractId', label: 'contractId (hex)' };
const POSITION: FieldSpec = { name: 'tokenPosition', label: 'tokenPosition', initial: '0' };
const AMOUNT: FieldSpec = { name: 'amount', label: "amount (the token's smallest unit, a decimal string)" };
const RECIPIENT: FieldSpec = { name: 'recipient', label: 'recipient (43-byte shielded address, hex)' };
const RECIPIENT_IDENTITY: FieldSpec = { name: 'recipientIdentityId', label: 'recipientIdentityId (hex)' };

const POOL = [CONTRACT, POSITION] as const;
const SPEND = [ACCOUNT, CONTRACT, POSITION, AMOUNT] as const;
const SPEND_KINDS: readonly ShieldedTokenPoolSpendKind[] = ['shieldedTransfer', 'unshield'];

function balanceLabel(balance: ShieldedTokenPoolBalance): string {
  return `${short(balance.tokenId)} #${balance.account}: ${balance.balance} (${balance.unspentNoteCount} notes, ${balance.reservedBalance} reserved)`;
}

export function ShieldedTokenPoolsScreen() {
  const { managerId, walletId, identityId } = useSession();
  const [balances, setBalances] = useState<ShieldedTokenPoolBalance[]>([]);

  const [watch, setWatch] = useFieldValues(POOL);
  const [unwatch, setUnwatch] = useFieldValues([{ name: 'tokenId', label: 'tokenId (hex)' }]);
  const [preview, setPreview] = useFieldValues(SPEND);
  const [previewKind, setPreviewKind] = useState<ShieldedTokenPoolSpendKind>('shieldedTransfer');
  const [transfer, setTransfer] = useFieldValues([...SPEND, RECIPIENT]);
  const [unshield, setUnshield] = useFieldValues([...SPEND, RECIPIENT_IDENTITY]);
  const [transferId, setTransferId] = useFieldValues([...SPEND, RECIPIENT]);
  const [unshieldId, setUnshieldId] = useFieldValues([...SPEND, RECIPIENT_IDENTITY]);
  const [burnId, setBurnId] = useFieldValues(SPEND);

  const usePool = (balance: ShieldedTokenPoolBalance) => {
    setUnwatch('tokenId', balance.tokenId);
    for (const set of [setPreview, setTransfer, setUnshield, setTransferId, setUnshieldId, setBurnId]) {
      set('account', String(balance.account));
      set('contractId', balance.dataContractId);
      set('tokenPosition', String(balance.tokenPosition));
    }
  };

  const spendArgs = (values: Record<string, string>) => ({
    walletId,
    account: requiredNumberArg(values.account),
    contractId: values.contractId,
    tokenPosition: requiredNumberArg(values.tokenPosition),
    amount: values.amount,
  });

  return (
    <>
      <Section
        title="Watched pools"
        note="One row per watched pool and bound account, as the local scan knows it. A watched pool is scanned by the next shielded sync."
      />
      <Action
        call="shieldedTokenPoolBalances"
        note="Uses managerId and walletId."
        run={() => shieldedTokenPoolBalances(managerId, walletId)}
        onSuccess={value => setBalances(rowsOf<ShieldedTokenPoolBalance>(value))}
      />
      <Rows
        list="shieldedTokenPoolBalances"
        title="Token pool"
        rows={balances}
        label={balanceLabel}
        actions={[{ name: 'use', title: 'use for the calls below', onPress: usePool }]}
      />
      <Action
        call="shieldedTokenPoolWatch"
        note="Uses managerId and walletId. Returns the token id."
        run={() =>
          shieldedTokenPoolWatch(
            managerId,
            walletId,
            watch.contractId,
            requiredNumberArg(watch.tokenPosition),
          )
        }
      >
        <FieldSet call="shieldedTokenPoolWatch" specs={POOL} values={watch} set={setWatch} />
      </Action>
      <Action
        call="shieldedTokenPoolUnwatch"
        note="Uses managerId and walletId."
        run={() => shieldedTokenPoolUnwatch(managerId, walletId, unwatch.tokenId)}
      >
        <FieldSet
          call="shieldedTokenPoolUnwatch"
          specs={[{ name: 'tokenId', label: 'tokenId (hex)' }]}
          values={unwatch}
          set={setUnwatch}
        />
      </Action>

      <Section
        title="Spend from a pool"
        note="Read the stored mnemonic and prove. The fee is paid from the wallet's credit notes. A maybeSent rejection may still execute: do not send it again."
      />
      <Action
        call="shieldedTokenSpendPreview"
        note="Uses managerId and walletId. Reserves and sends nothing."
        run={() =>
          shieldedTokenSpendPreview(managerId, { ...spendArgs(preview), kind: previewKind })
        }
      >
        <FieldSet call="shieldedTokenSpendPreview" specs={SPEND} values={preview} set={setPreview} />
        <ChoiceField
          testID="shieldedTokenSpendPreview-kind"
          label="kind"
          options={SPEND_KINDS}
          value={previewKind}
          onChange={setPreviewKind}
        />
      </Action>
      <Action
        call="shieldedTokenTransfer"
        note="Uses managerId and walletId."
        run={() =>
          shieldedTokenTransfer(managerId, { ...spendArgs(transfer), recipient: transfer.recipient })
        }
      >
        <FieldSet
          call="shieldedTokenTransfer"
          specs={[...SPEND, RECIPIENT]}
          values={transfer}
          set={setTransfer}
        />
      </Action>
      <Action
        call="shieldedTokenTransferWithWaitResult"
        note="The same transfer with the fields above, returning the evidence of its wait (one step, token_shielded_transfer_with_shielded_fee, as it came). Resolving means submitted, not executed: executionProved says whether a receipt showed it, and a shielded sync settles it. A maybeSent rejection keeps its token and fee notes reserved: never send it again. Press one of the two."
        run={() =>
          shieldedTokenTransferWithWaitResult(managerId, { ...spendArgs(transfer), recipient: transfer.recipient })
        }
      />
      <Action
        call="shieldedTokenUnshield"
        note="Uses managerId and walletId. The tokens go to the identity's token balance."
        run={() =>
          shieldedTokenUnshield(managerId, {
            ...spendArgs(unshield),
            recipientIdentityId: unshield.recipientIdentityId,
          })
        }
      >
        <FieldSet
          call="shieldedTokenUnshield"
          specs={[...SPEND, RECIPIENT_IDENTITY]}
          values={unshield}
          set={setUnshield}
        />
      </Action>
      <Action
        call="shieldedTokenUnshieldWithWaitResult"
        note="The same unshield with the fields above, returning the evidence of its wait (one step, token_unshield_with_shielded_fee, as it came). Resolving means submitted, not executed: executionProved says whether a receipt showed it. A maybeSent rejection keeps its token and fee notes reserved: never send it again. Press one of the two."
        run={() =>
          shieldedTokenUnshieldWithWaitResult(managerId, {
            ...spendArgs(unshield),
            recipientIdentityId: unshield.recipientIdentityId,
          })
        }
      />

      <Section
        title="Fee paid by an identity"
        note="The session's identityId signs and pays the fee in credits."
      />
      <Action
        call="shieldedTokenTransferFromIdentity"
        note="Uses managerId, walletId and identityId."
        run={() =>
          shieldedTokenTransferFromIdentity(managerId, {
            ...spendArgs(transferId),
            identityId,
            recipient: transferId.recipient,
          })
        }
      >
        <FieldSet
          call="shieldedTokenTransferFromIdentity"
          specs={[...SPEND, RECIPIENT]}
          values={transferId}
          set={setTransferId}
        />
      </Action>
      <Action
        call="shieldedTokenTransferFromIdentityWithWaitResult"
        note="The same transfer with the fields above, returning the evidence of its wait (one step, token_shielded_transfer, as it came). Resolving means submitted, not executed. A maybeSent rejection keeps its token notes reserved: never send it again. Press one of the two."
        run={() =>
          shieldedTokenTransferFromIdentityWithWaitResult(managerId, {
            ...spendArgs(transferId),
            identityId,
            recipient: transferId.recipient,
          })
        }
      />
      <Action
        call="shieldedTokenUnshieldFromIdentity"
        note="Uses managerId, walletId and identityId."
        run={() =>
          shieldedTokenUnshieldFromIdentity(managerId, {
            ...spendArgs(unshieldId),
            identityId,
            recipientIdentityId: unshieldId.recipientIdentityId,
          })
        }
      >
        <FieldSet
          call="shieldedTokenUnshieldFromIdentity"
          specs={[...SPEND, RECIPIENT_IDENTITY]}
          values={unshieldId}
          set={setUnshieldId}
        />
      </Action>
      <Action
        call="shieldedTokenUnshieldFromIdentityWithWaitResult"
        note="The same unshield with the fields above, returning the evidence of its wait (one step, token_unshield, as it came). Resolving means submitted, not executed. A maybeSent rejection keeps its token notes reserved: never send it again. Press one of the two."
        run={() =>
          shieldedTokenUnshieldFromIdentityWithWaitResult(managerId, {
            ...spendArgs(unshieldId),
            identityId,
            recipientIdentityId: unshieldId.recipientIdentityId,
          })
        }
      />
      <Action
        call="shieldedTokenBurnFromPoolFromIdentity"
        note="Uses managerId, walletId and identityId. Burns tokens from the wallet's notes in the pool."
        run={() =>
          shieldedTokenBurnFromPoolFromIdentity(managerId, { ...spendArgs(burnId), identityId })
        }
      >
        <FieldSet
          call="shieldedTokenBurnFromPoolFromIdentity"
          specs={SPEND}
          values={burnId}
          set={setBurnId}
        />
      </Action>
      <Action
        call="shieldedTokenBurnFromPoolFromIdentityWithWaitResult"
        note="The same burn with the fields above, returning the evidence of its wait (one step, token_burn_from_pool, as it came). Resolving means submitted, not executed. A maybeSent rejection keeps its token notes reserved: never send it again. Press one of the two."
        run={() =>
          shieldedTokenBurnFromPoolFromIdentityWithWaitResult(managerId, { ...spendArgs(burnId), identityId })
        }
      />
    </>
  );
}
