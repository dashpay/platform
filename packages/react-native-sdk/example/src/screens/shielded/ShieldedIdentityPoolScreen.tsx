/**
 * Identities funded from the shielded pool, as the reference apps offer it
 * among their top-up and creation sources (`TopUpIdentityView.swift`,
 * `CreateIdentityView.swift`; `TopUpIdentityScreen.kt`,
 * `CreateIdentityScreen.kt`): topping up an identity's balance from the
 * wallet's notes, and creating an identity funded by one note of a fixed
 * denomination.
 *
 * Creation registers keys whose private halves the SDK has stored. The
 * prepare step makes them as both apps do for this funding, with the helpers
 * the invitation claim uses (`claimKeys.ts`): the typed slot or the wallet's
 * next unused one, the identity's own keys, then the classical DashPay pair
 * where the network still takes it. It fills the slot and the keys below,
 * which stay editable, for the open manager and wallet only. The step is
 * this app's, not a package call. The pool fee of a top-up is on the Prover
 * and fees screen (`identityTopUpFromPool`).
 */
import React, { useRef, useState } from 'react';
import {
  shieldedIdentityCreateFromPool,
  shieldedIdentityTopUpFromPool,
} from '@dashevo/react-native-sdk';
import type { ShieldedIdentityKey } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Section, TextField } from '../../components/fields';
import { jsonArg, numberArg, requiredNumberArg } from '../../inputs';
import { useScoped } from '../../scoped';
import { useSession } from '../../session';
import {
  PREPARE_NOTE,
  holdingSlot,
  prepareIdentityKeys,
  useRegisteringSlots,
} from '../dashpay/claimKeys';
import { SHIELDED_IDENTITY_DENOMINATIONS, shieldedIdentityKey } from './shieldedLogic';

const DENOMINATIONS_NOTE = Object.entries(SHIELDED_IDENTITY_DENOMINATIONS)
  .map(([versions, values]) => `protocol version ${versions}: ${values.join(', ')}`)
  .join('; ');

const NOTHING_PREPARED = { identityIndex: '', keys: '' };

export function ShieldedIdentityPoolScreen() {
  const { managerId, walletId, identityId, setIdentityId } = useSession();

  const [topUpAccount, setTopUpAccount] = useState('0');
  const [topUpAmount, setTopUpAmount] = useState('');

  const [createAccount, setCreateAccount] = useState('0');
  const [slot, setSlot] = useState('');
  const [registration, setRegistration] = useScoped<{ identityIndex: string; keys: string }>(
    `${managerId}\n${walletId}`,
  );
  const { identityIndex, keys } = registration ?? NOTHING_PREPARED;
  const shownKeys = useRef(keys);
  shownKeys.current = keys;
  const held = useRegisteringSlots(managerId, walletId);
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
        call="prepareShieldedIdentityKeys"
        note={`Uses managerId and walletId. ${PREPARE_NOTE} Where that key set says the network still takes it (before protocol version 16), the classical DashPay pair follows. Fills identityIndex and keys below.`}
        run={() =>
          prepareIdentityKeys(managerId, walletId, {
            slot: numberArg(slot),
            withDashPayPair: true,
            held,
          })
        }
        onSuccess={prepared =>
          setRegistration({
            identityIndex: String(prepared.identityIndex),
            keys: JSON.stringify(prepared.keys.map(shieldedIdentityKey)),
          })
        }
      >
        <TextField
          testID="prepareShieldedIdentityKeys-identityIndex-input"
          label="identityIndex (empty: the wallet's next unused slot)"
          value={slot}
          onChangeText={setSlot}
        />
      </Action>
      <Action
        call="shieldedIdentityCreateFromPool"
        note="Uses managerId and walletId. The new keys sign. Reads the stored mnemonic; proves for about 30 seconds. A maybeSent rejection may still execute: look for the identity before creating another."
        run={() => {
          const index = requiredNumberArg(identityIndex);
          const create = () =>
            shieldedIdentityCreateFromPool(managerId, {
              walletId,
              account: requiredNumberArg(createAccount),
              identityIndex: index,
              keys: jsonArg(keys) as ShieldedIdentityKey[],
              denomination,
              fallbackAddress,
            });
          // No slot to hold for an index the native module refuses.
          return Number.isInteger(index)
            ? holdingSlot(managerId, walletId, index, create, { keepIfMaybeSent: true })
            : create();
        }}
        onSuccess={created => {
          if (typeof created === 'string') {
            setIdentityId(created);
          }
          // The slot is used now; keys prepared again meanwhile are kept.
          if (shownKeys.current === keys) {
            setRegistration(null);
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
          onChangeText={text => setRegistration({ identityIndex: text, keys })}
        />
        <TextField
          testID="shieldedIdentityCreateFromPool-keys-input"
          label='keys (JSON list: {"keyId","keyType","purpose","securityLevel","publicKey","readOnly", optional "contractBounds","totalBudget","expiresAt"})'
          value={keys}
          onChangeText={text => setRegistration({ identityIndex, keys: text })}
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
