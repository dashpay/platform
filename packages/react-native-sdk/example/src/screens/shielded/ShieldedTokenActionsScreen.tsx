/**
 * Token actions that go through a token's shielded pool, as the reference
 * apps' token action screens offer them (`TokenPurchaseActionView.swift`,
 * `TokenShieldActionView.swift`, `TokenMintActionView.swift`;
 * `TokenActionScreens.kt`, `ShieldedTokenPurchase.kt`):
 *
 * - buying tokens with the wallet's shielded credit notes, after checking
 *   the token can be bought that way (both SDKs);
 * - with the session's `identityId` signing and paying (iOS only; the Kotlin
 *   SDK has none of them, so on Android they reject with a `bridge` error):
 *   shielding an identity's token balance into the pool, buying into the
 *   pool, and minting into the pool.
 *
 * The purchase fee estimate is on the Prover and fees screen
 * (`tokenPurchaseFromPool`).
 */
import React from 'react';
import {
  shieldedTokenMintToPoolFromIdentity,
  shieldedTokenPurchaseAvailability,
  shieldedTokenPurchaseFromPool,
  shieldedTokenPurchaseToPoolFromIdentity,
  shieldedTokenShieldFromIdentity,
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

      <Section
        title="Into the pool from an identity (iOS only)"
        note="The session's identityId signs with its authentication key and pays the fee in credits. On Android these reject: the Kotlin SDK has no such calls."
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
    </>
  );
}
