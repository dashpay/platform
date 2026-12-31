/**
 * Identities funded from the shielded pool, as the reference apps offer it
 * among their top-up and creation sources (`TopUpIdentityView.swift`,
 * `CreateIdentityView.swift`; `TopUpIdentityScreen.kt`,
 * `CreateIdentityScreen.kt`): topping up an identity's balance from the
 * wallet's notes, and creating an identity funded by one note of a fixed
 * denomination.
 *
 * Creation registers keys whose private halves the SDK has stored. The
 * prepare step makes them as both apps do for this funding, with the helper
 * the invitation claim uses (`claimKeys.ts`): one `provisionNewIdentity`
 * call, in which the wallet picks and holds the slot and gives the
 * identity's own keys, then the classical DashPay pair where the network
 * still takes it. It fills the slot and the keys below, which stay editable,
 * for the open manager and wallet only. Preparing again replaces them, and
 * gives their slot back first when no creation was sent at it; so does
 * leaving the screen. A creation that sent nothing (`notSent`) clears them,
 * as the wallet gave their slot back already. The pool fee of a top-up is on
 * the Prover and fees screen (`identityTopUpFromPool`).
 */
import React, { useRef, useState } from 'react';
import {
  isDashSdkError,
  shieldedIdentityCreateFromPool,
  shieldedIdentityCreateFromPoolWithWaitResult,
  shieldedIdentityTopUpFromPool,
  shieldedIdentityTopUpFromPoolWithWaitResult,
} from '@dashevo/react-native-sdk';
import type { ShieldedIdentityCreateFromPoolArgs, ShieldedIdentityKey } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Section, TextField } from '../../components/fields';
import { jsonArg, requiredNumberArg } from '../../inputs';
import { useScoped } from '../../scoped';
import { useSession } from '../../session';
import {
  PREPARE_NOTE,
  isWithdrawn,
  markSent,
  markSpent,
  usePrepareIdentityKeys,
} from '../dashpay/claimKeys';
import type { PreparedIdentityKeys } from '../dashpay/claimKeys';
import { SHIELDED_IDENTITY_DENOMINATIONS, shieldedIdentityKey } from './shieldedLogic';

const DENOMINATIONS_NOTE = Object.entries(SHIELDED_IDENTITY_DENOMINATIONS)
  .map(([versions, values]) => `protocol version ${versions}: ${values.join(', ')}`)
  .join('; ');

/** The creation's slot and keys as typed, and the provisioned identity they came from. */
interface Registration {
  identityIndex: string;
  keys: string;
  prepared: PreparedIdentityKeys | null;
}

const NOTHING_PREPARED: Registration = { identityIndex: '', keys: '', prepared: null };

export function ShieldedIdentityPoolScreen() {
  const { managerId, walletId, identityId, setIdentityId } = useSession();

  const [topUpAccount, setTopUpAccount] = useState('0');
  const [topUpAmount, setTopUpAmount] = useState('');

  const [createAccount, setCreateAccount] = useState('0');
  const [scoped, setRegistration] = useScoped<Registration>(`${managerId}\n${walletId}`);
  // Keys a creation used up are never offered again, also when useScoped
  // brings back a wallet's earlier state.
  const registration =
    scoped !== null && scoped.prepared !== null && isWithdrawn(scoped.prepared) ? null : scoped;
  const { identityIndex, keys, prepared } = registration ?? NOTHING_PREPARED;
  const shownKeys = useRef(keys);
  shownKeys.current = keys;
  const shownPrepared = useRef(prepared);
  shownPrepared.current = prepared;
  const prepareKeys = usePrepareIdentityKeys();
  const [denomination, setDenomination] = useState('');
  const [fallbackAddress, setFallbackAddress] = useState('');


  /**
   * One identity create from the pool with the fields above, sent with `send`
   * (the plain form or its `...WithWaitResult` twin) under the provisioned
   * slot's hold: the slot is marked sent before the call and given back only
   * when nothing was sent.
   */
  const createFromPool = <T,>(send: (args: ShieldedIdentityCreateFromPoolArgs) => Promise<T>): Promise<T> => {
    const args: ShieldedIdentityCreateFromPoolArgs = {
      walletId,
      account: requiredNumberArg(createAccount),
      identityIndex: requiredNumberArg(identityIndex),
      keys: jsonArg(keys) as ShieldedIdentityKey[],
      denomination,
      fallbackAddress,
    };
    // A creation at the provisioned slot ends the hold itself when it
    // sends nothing: the slot is never given back after it. Marked
    // only once the arguments are built. One at an edited slot leaves
    // the provisioned slot held and its keys unsent.
    const atProvisionedSlot =
      prepared !== null && args.identityIndex === prepared.identityIndex;
    if (atProvisionedSlot) {
      markSent(prepared);
    }
    // The submitted preparation, used up: withdrawn by identity, so
    // neither edited text nor a hidden wallet's state offers it again.
    // Keys prepared again meanwhile are kept.
    const spend = () => {
      if (atProvisionedSlot) {
        markSpent(prepared);
        if (shownPrepared.current === prepared) {
          setRegistration(null);
        }
      }
    };
    return send(args).then(
      created => {
        spend();
        return created;
      },
      (error: unknown) => {
        // Nothing was sent at the provisioned slot: the wallet gave it
        // back. After one at an edited slot the provisioned slot is
        // still held, and the form keeps it.
        if (isDashSdkError(error) && error.delivery === 'notSent') {
          spend();
        }
        throw error;
      },
    );
  };

  /** What a create that succeeded changes on the form: the new identity, and the used slot. */
  const showCreated = (created: unknown) => {
    if (typeof created === 'string') {
      setIdentityId(created);
    }
    // The slot is used now; keys prepared again meanwhile are kept.
    if (shownKeys.current === keys) {
      setRegistration(null);
    }
  };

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

      <Action
        call="shieldedIdentityTopUpFromPoolWithWaitResult"
        note="The same top-up with the fields above, returning the evidence of its wait (one step, identity_top_up_from_shielded_pool). It spends notes again: press one of the two."
        run={() =>
          shieldedIdentityTopUpFromPoolWithWaitResult(managerId, {
            walletId,
            account: requiredNumberArg(topUpAccount),
            identityId,
            amount: topUpAmount,
          })
        }
      />

      <Section
        title="Create from the pool"
        note={`Spends one note of a fixed denomination, in credits (${DENOMINATIONS_NOTE}). The fallback Platform address gets the value less a penalty if the creation fails a stateful check. Sets the session's identityId to the new identity.`}
      />
      <Action
        call="prepareShieldedIdentityKeys"
        note={`Uses managerId and walletId. ${PREPARE_NOTE} With withClassicalDashPayKeys true: the wallet adds the classical DashPay pair where the network still takes it (before protocol version 16). Fills identityIndex and keys below. Pressed again, it first gives back the slot of keys no creation was sent at (releaseProvisionedIdentitySlot).`}
        run={() => {
          // The shown keys are replaced whatever this press gives.
          setRegistration(null);
          return prepareKeys(managerId, walletId, { withDashPayPair: true });
        }}
        onSuccess={next => {
          // Keys a later press overtook are withdrawn, their slot given back.
          if (!isWithdrawn(next)) {
            setRegistration({
              identityIndex: String(next.identityIndex),
              keys: JSON.stringify(next.keys.map(shieldedIdentityKey)),
              prepared: next,
            });
          }
        }}
      />
      <Action
        call="shieldedIdentityCreateFromPool"
        note="Uses managerId and walletId. The new keys sign. Reads the stored mnemonic; proves for about 30 seconds. A maybeSent rejection may still execute: look for the identity before creating another. The wallet keeps holding the slot then, until the app restarts."
        run={() => createFromPool(args => shieldedIdentityCreateFromPool(managerId, args))}
        onSuccess={showCreated}
      >
        <TextField
          testID="shieldedIdentityCreateFromPool-account-input"
          label="account (shielded)"
          value={createAccount}
          onChangeText={setCreateAccount}
        />
        <TextField
          testID="shieldedIdentityCreateFromPool-identityIndex-input"
          label="identityIndex (the slot provisionNewIdentity picked)"
          value={identityIndex}
          onChangeText={text => setRegistration({ identityIndex: text, keys, prepared })}
        />
        <TextField
          testID="shieldedIdentityCreateFromPool-keys-input"
          label='keys (JSON list: {"keyId","keyType","purpose","securityLevel","publicKey","readOnly", optional "contractBounds","totalBudget","expiresAt"})'
          value={keys}
          onChangeText={text => setRegistration({ identityIndex, keys: text, prepared })}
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

      <Action
        call="shieldedIdentityCreateFromPoolWithWaitResult"
        note="The same create with the fields above and the same slot hold, returning the new identity's id with the evidence of its wait (one step, identity_create_from_shielded_pool: waited, or absent with effectProvedByLaterRead when proved reads found the identity, which does not show which transition created it). Press one of the two."
        run={() => createFromPool(args => shieldedIdentityCreateFromPoolWithWaitResult(managerId, args))}
        onSuccess={written => showCreated(written.value)}
      />
    </>
  );
}
