/**
 * Identities funded from the shielded pool, as the reference apps offer it
 * among their top-up and creation sources (`TopUpIdentityView.swift`,
 * `CreateIdentityView.swift`; `TopUpIdentityScreen.kt`,
 * `CreateIdentityScreen.kt`): topping up an identity's balance from the
 * wallet's notes, and creating an identity funded by one note of a fixed
 * denomination.
 *
 * Creation takes the new identity's keys as the SDK prepared them (their
 * private halves stored): paste the key rows the identity area's key
 * preparation returns, as JSON. The pool fee of a top-up is on the Prover
 * and fees screen (`identityTopUpFromPool`).
 */
import React, { useState } from 'react';
import {
  shieldedIdentityCreateFromPool,
  shieldedIdentityTopUpFromPool,
} from '@dashevo/react-native-sdk';
import type { ShieldedIdentityKey } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Section, TextField } from '../../components/fields';
import { jsonArg, requiredNumberArg } from '../../inputs';
import { useSession } from '../../session';
import { SHIELDED_IDENTITY_DENOMINATIONS } from './shieldedLogic';

const DENOMINATIONS_NOTE = Object.entries(SHIELDED_IDENTITY_DENOMINATIONS)
  .map(([versions, values]) => `protocol version ${versions}: ${values.join(', ')}`)
  .join('; ');

export function ShieldedIdentityPoolScreen() {
  const { managerId, walletId, identityId, setIdentityId } = useSession();

  const [topUpAccount, setTopUpAccount] = useState('0');
  const [topUpAmount, setTopUpAmount] = useState('');

  const [createAccount, setCreateAccount] = useState('0');
  const [identityIndex, setIdentityIndex] = useState('');
  const [keys, setKeys] = useState('');
  const [denomination, setDenomination] = useState('');
  const [fallbackAddress, setFallbackAddress] = useState('');

  return (
    <>
      <Section
        title="Top up from the pool"
        note="The session's identityId receives the credits; it does not have to belong to the wallet. The pool fee is spent from the notes on top. Reads the stored mnemonic."
      />
      <Action
        call="shieldedIdentityTopUpFromPool"
        note="Uses managerId, walletId and identityId. A maybeSent rejection may still execute: do not top up again."
        run={() =>
          shieldedIdentityTopUpFromPool(managerId, {
            walletId,
            account: requiredNumberArg(topUpAccount),
            identityId,
            amount: topUpAmount,
          })
        }
      >
        <TextField
          testID="shieldedIdentityTopUpFromPool-account-input"
          label="account (shielded)"
          value={topUpAccount}
          onChangeText={setTopUpAccount}
        />
        <TextField
          testID="shieldedIdentityTopUpFromPool-amount-input"
          label="amount (credits, a decimal string)"
          value={topUpAmount}
          onChangeText={setTopUpAmount}
        />
      </Action>

      <Section
        title="Create from the pool"
        note={`Spends one note of a fixed denomination, in credits (${DENOMINATIONS_NOTE}). The fallback Platform address gets the value less a penalty if the creation fails a stateful check. Sets the session's identityId to the new identity.`}
      />
      <Action
        call="shieldedIdentityCreateFromPool"
        note="Uses managerId and walletId. The new keys sign. Reads the stored mnemonic; proves for about 30 seconds."
        run={() =>
          shieldedIdentityCreateFromPool(managerId, {
            walletId,
            account: requiredNumberArg(createAccount),
            identityIndex: requiredNumberArg(identityIndex),
            keys: jsonArg(keys) as ShieldedIdentityKey[],
            denomination,
            fallbackAddress,
          })
        }
        onSuccess={created => {
          if (typeof created === 'string') {
            setIdentityId(created);
          }
        }}
      >
        <TextField
          testID="shieldedIdentityCreateFromPool-account-input"
          label="account (shielded)"
          value={createAccount}
          onChangeText={setCreateAccount}
        />
        <TextField
          testID="shieldedIdentityCreateFromPool-identityIndex-input"
          label="identityIndex (the wallet's next unused index)"
          value={identityIndex}
          onChangeText={setIdentityIndex}
        />
        <TextField
          testID="shieldedIdentityCreateFromPool-keys-input"
          label='keys (JSON list: {"keyId","keyType","purpose","securityLevel","publicKey","readOnly", optional "contractBounds","totalBudget","expiresAt"})'
          value={keys}
          onChangeText={setKeys}
        />
        <TextField
          testID="shieldedIdentityCreateFromPool-denomination-input"
          label="denomination (credits)"
          value={denomination}
          onChangeText={setDenomination}
        />
        <TextField
          testID="shieldedIdentityCreateFromPool-fallbackAddress-input"
          label="fallbackAddress (Platform address storage bytes, hex: 21 or 33 bytes)"
          value={fallbackAddress}
          onChangeText={setFallbackAddress}
        />
      </Action>
    </>
  );
}
