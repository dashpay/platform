/**
 * Token actions that go through a token's shielded pool, as the reference
 * apps' token action screens offer them (`TokenPurchaseActionView.swift`,
 * `TokenShieldActionView.swift`, `TokenMintActionView.swift`;
 * `TokenActionScreens.kt`, `ShieldedTokenPurchase.kt`):
 *
 * - buying tokens with the wallet's shielded credit notes, after checking
 *   the token can be bought that way (both SDKs);
 * - with the session's `identityId` signing and paying (both SDKs):
 *   shielding an identity's token balance into the pool, buying into the
 *   pool, and minting into the pool.
 *
 * The purchase fee estimate is on the Prover and fees screen
 * (`tokenPurchaseFromPool`).
 */
import React from 'react';
import {
  shieldedTokenMintToPoolFromIdentity,
  shieldedTokenMintToPoolFromIdentityWithWaitResult,
  shieldedTokenPurchaseAvailability,
  shieldedTokenPurchaseFromPool,
  shieldedTokenPurchaseFromPoolWithWaitResult,
  shieldedTokenPurchaseToPoolFromIdentity,
  shieldedTokenPurchaseToPoolFromIdentityWithWaitResult,
  shieldedTokenShieldFromIdentity,
  shieldedTokenShieldFromIdentityWithWaitResult,
} from '@dashevo/react-native-sdk';
import type { ShieldedTokenMintToPoolFromIdentityArgs } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Section } from '../../components/fields';
import { optionalText, requiredNumberArg, withoutOmitted } from '../../inputs';
import { useSession } from '../../session';
import { FieldSet, useFieldValues } from './FieldSet';
import type { FieldSpec } from './FieldSet';

const CONTRACT: FieldSpec = { name: 'contractId', label: 'contractId (hex)' };
const POSITION: FieldSpec = { name: 'tokenPosition', label: 'tokenPosition', initial: '0' };
const ACCOUNT: FieldSpec = { name: 'account', label: 'account (shielded, pays)', initial: '0' };
const SHIELDED_ACCOUNT: FieldSpec = {
  name: 'shieldedAccount',
  label: 'shieldedAccount (its default address receives the note)',
  initial: '0',
};
const AMOUNT: FieldSpec = { name: 'amount', label: "amount (the token's smallest unit, a decimal string)" };
const COUNT: FieldSpec = { name: 'tokenCount', label: 'tokenCount (a decimal string)' };
const PRICE: FieldSpec = { name: 'totalAgreedPrice', label: 'totalAgreedPrice (credits, a decimal string)' };
const NOTE: FieldSpec = { name: 'publicNote', label: 'publicNote (empty: left out)' };

const AVAILABILITY = [CONTRACT, POSITION] as const;
const PURCHASE = [ACCOUNT, CONTRACT, POSITION, COUNT, PRICE] as const;
const SHIELD = [SHIELDED_ACCOUNT, CONTRACT, POSITION, AMOUNT] as const;
const PURCHASE_TO_POOL = [SHIELDED_ACCOUNT, CONTRACT, POSITION, COUNT, PRICE] as const;
const MINT = [SHIELDED_ACCOUNT, CONTRACT, POSITION, AMOUNT, NOTE] as const;

export function ShieldedTokenActionsScreen() {
  const { managerId, walletId, identityId } = useSession();
  const [availability, setAvailability] = useFieldValues(AVAILABILITY);
  const [purchase, setPurchase] = useFieldValues(PURCHASE);
  const [shield, setShield] = useFieldValues(SHIELD);
  const [toPool, setToPool] = useFieldValues(PURCHASE_TO_POOL);
  const [mint, setMint] = useFieldValues(MINT);

  return (
    <>
      <Section
        title="Buy with shielded credits"
        note="The wallet's credit notes pay the price and the fee; the tokens are minted as a note to the wallet in the token's pool. Resolving means submitted: a sync confirms it."
      />
      <Action
        call="shieldedTokenPurchaseAvailability"
        note="Uses managerId. available, noShieldedPool or configurationUnreadable."
        run={() =>
          shieldedTokenPurchaseAvailability(
            managerId,
            availability.contractId,
            requiredNumberArg(availability.tokenPosition),
          )
        }
      >
        <FieldSet
          call="shieldedTokenPurchaseAvailability"
          specs={AVAILABILITY}
          values={availability}
          set={setAvailability}
        />
      </Action>
      <Action
        call="shieldedTokenPurchaseFromPool"
        note="Uses managerId and walletId. Reads the stored mnemonic. A maybeSent rejection may still execute: do not buy again."
        run={() =>
          shieldedTokenPurchaseFromPool(managerId, {
            walletId,
            account: requiredNumberArg(purchase.account),
            contractId: purchase.contractId,
            tokenPosition: requiredNumberArg(purchase.tokenPosition),
            tokenCount: purchase.tokenCount,
            totalAgreedPrice: purchase.totalAgreedPrice,
          })
        }
      >
        <FieldSet call="shieldedTokenPurchaseFromPool" specs={PURCHASE} values={purchase} set={setPurchase} />
      </Action>
      <Action
        call="shieldedTokenPurchaseFromPoolWithWaitResult"
        note="The same purchase with the fields above, returning the evidence of its wait (one step, token_purchase_from_shielded_pool, as it came). Resolving means submitted, not executed: executionProved says whether a receipt showed it, and a shielded sync settles it. A maybeSent rejection keeps its credit notes reserved: never buy again. Press one of the two."
        run={() =>
          shieldedTokenPurchaseFromPoolWithWaitResult(managerId, {
            walletId,
            account: requiredNumberArg(purchase.account),
            contractId: purchase.contractId,
            tokenPosition: requiredNumberArg(purchase.tokenPosition),
            tokenCount: purchase.tokenCount,
            totalAgreedPrice: purchase.totalAgreedPrice,
          })
        }
      />

      <Section
        title="Into the pool from an identity"
        note="The session's identityId signs with its authentication key and pays the fee in credits."
      />
      <Action
        call="shieldedTokenShieldFromIdentity"
        note="Uses managerId, walletId and identityId. Returns the identity's token balance after the shield."
        run={() =>
          shieldedTokenShieldFromIdentity(managerId, {
            walletId,
            shieldedAccount: requiredNumberArg(shield.shieldedAccount),
            identityId,
            contractId: shield.contractId,
            tokenPosition: requiredNumberArg(shield.tokenPosition),
            amount: shield.amount,
          })
        }
      >
        <FieldSet call="shieldedTokenShieldFromIdentity" specs={SHIELD} values={shield} set={setShield} />
      </Action>
      <Action
        call="shieldedTokenShieldFromIdentityWithWaitResult"
        note="The same shield with the fields above, returning the identity's token balance as value beside the evidence of its wait (one step, token_shield, as it came). Resolving means submitted, not executed. It spends no notes. A maybeSent rejection (code 18) may have executed: do not press again to retry it. While it is unresolved the next deposit of this token from this identity goes out on the same nonce (at most one executes) or is refused unsent (shieldedIdentityDebitPending, code 55); once it is settled, the next deposit is a new payment on a fresh nonce, paid in addition to the first if that one landed. Press one of the two."
        run={() =>
          shieldedTokenShieldFromIdentityWithWaitResult(managerId, {
            walletId,
            shieldedAccount: requiredNumberArg(shield.shieldedAccount),
            identityId,
            contractId: shield.contractId,
            tokenPosition: requiredNumberArg(shield.tokenPosition),
            amount: shield.amount,
          })
        }
      />
      <Action
        call="shieldedTokenPurchaseToPoolFromIdentity"
        note="Uses managerId, walletId and identityId. The identity pays the price."
        run={() =>
          shieldedTokenPurchaseToPoolFromIdentity(managerId, {
            walletId,
            shieldedAccount: requiredNumberArg(toPool.shieldedAccount),
            identityId,
            contractId: toPool.contractId,
            tokenPosition: requiredNumberArg(toPool.tokenPosition),
            tokenCount: toPool.tokenCount,
            totalAgreedPrice: toPool.totalAgreedPrice,
          })
        }
      >
        <FieldSet
          call="shieldedTokenPurchaseToPoolFromIdentity"
          specs={PURCHASE_TO_POOL}
          values={toPool}
          set={setToPool}
        />
      </Action>
      <Action
        call="shieldedTokenPurchaseToPoolFromIdentityWithWaitResult"
        note="The same purchase with the fields above, returning the evidence of its wait (one step, token_direct_purchase_to_pool, as it came). Resolving means submitted, not executed. It spends no notes. A maybeSent rejection (code 18) may have executed: do not press again to retry it. While it is unresolved the next deposit of this token from this identity goes out on the same nonce (at most one executes) or is refused unsent (shieldedIdentityDebitPending, code 55); once it is settled, the next deposit is a new payment on a fresh nonce, paid in addition to the first if that one landed. Press one of the two."
        run={() =>
          shieldedTokenPurchaseToPoolFromIdentityWithWaitResult(managerId, {
            walletId,
            shieldedAccount: requiredNumberArg(toPool.shieldedAccount),
            identityId,
            contractId: toPool.contractId,
            tokenPosition: requiredNumberArg(toPool.tokenPosition),
            tokenCount: toPool.tokenCount,
            totalAgreedPrice: toPool.totalAgreedPrice,
          })
        }
      />
      <Action
        call="shieldedTokenMintToPoolFromIdentity"
        note="Uses managerId, walletId and identityId. The identity must be allowed to mint into the pool by itself."
        run={() =>
          shieldedTokenMintToPoolFromIdentity(
            managerId,
            withoutOmitted<ShieldedTokenMintToPoolFromIdentityArgs>({
              walletId,
              shieldedAccount: requiredNumberArg(mint.shieldedAccount),
              identityId,
              contractId: mint.contractId,
              tokenPosition: requiredNumberArg(mint.tokenPosition),
              amount: mint.amount,
              publicNote: optionalText(mint.publicNote),
            }),
          )
        }
      >
        <FieldSet call="shieldedTokenMintToPoolFromIdentity" specs={MINT} values={mint} set={setMint} />
      </Action>
      <Action
        call="shieldedTokenMintToPoolFromIdentityWithWaitResult"
        note="The same mint with the fields above, returning the evidence of its wait (one step, token_mint_to_pool, as it came). Resolving means submitted, not executed. It spends no notes. A maybeSent rejection (code 18) may have executed: do not press again to retry it. While it is unresolved the next deposit of this token from this identity goes out on the same nonce (at most one executes) or is refused unsent (shieldedIdentityDebitPending, code 55); once it is settled, the next deposit is a new payment on a fresh nonce, paid in addition to the first if that one landed. Press one of the two."
        run={() =>
          shieldedTokenMintToPoolFromIdentityWithWaitResult(
            managerId,
            withoutOmitted<ShieldedTokenMintToPoolFromIdentityArgs>({
              walletId,
              shieldedAccount: requiredNumberArg(mint.shieldedAccount),
              identityId,
              contractId: mint.contractId,
              tokenPosition: requiredNumberArg(mint.tokenPosition),
              amount: mint.amount,
              publicNote: optionalText(mint.publicNote),
            }),
          )
        }
      />
    </>
  );
}
