/**
 * Top up an identity, as the reference apps' top-up screens: from the
 * wallet's Platform addresses (the inputs as JSON, the reference apps' pick
 * of the largest balances being the caller's), from a new Core asset lock,
 * or from a tracked asset lock (opened from the Identities list with its
 * outpoint): into this identity, into the identity the lock records, or by
 * first recording a recipient for a lock that records none.
 */
import React, { useState } from 'react';
import {
  assignTopUpRecipient,
  resumeTopUpToRecordedRecipient,
  resumeTopUpWithAssetLock,
  topUpIdentityFromAddresses,
  topUpIdentityFromCore,
} from '@dashevo/react-native-sdk';
import type { AddressCredits } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { ChoiceField, Section, TextField } from '../../components/fields';
import { jsonArg, requiredNumberArg } from '../../inputs';
import type { ScreenProps } from '../../navigation/types';
import { useSession } from '../../session';

export function TopUpScreen({ params }: ScreenProps) {
  const session = useSession();
  const managerId = params.managerId ?? session.managerId;
  const walletId = params.walletId ?? session.walletId;
  const [identityId, setIdentityId] = useState(params.identityId ?? session.identityId);
  const [inputs, setInputs] = useState('');
  const [amountDuffs, setAmountDuffs] = useState('');
  const [accountIndex, setAccountIndex] = useState('0');
  const [txid, setTxid] = useState(params.outPointTxid ?? '');
  const [vout, setVout] = useState(params.outPointVout ?? '');
  const [acknowledge, setAcknowledge] = useState<'false' | 'true'>('false');
  const outPoint = () => ({ txid, vout: requiredNumberArg(vout) });

  return (
    <>
      <Section title="Identity" note="The identity topped up (or assigned); starts as the opened identity or the session's, and empty for a tracked lock that records none.">
        <TextField testID="identity-top-up-identityId-input" label="identityId" value={identityId} onChangeText={setIdentityId} />
      </Section>

      <Action
        call="topUpIdentityFromAddresses"
        note="Uses managerId, walletId and identityId. The Platform addresses to spend, as JSON; the reference apps take the largest balances first, up to the amount."
        run={() => topUpIdentityFromAddresses(managerId, walletId, identityId, jsonArg(inputs) as AddressCredits[])}
      >
        <TextField
          testID="topUpIdentityFromAddresses-inputs-input"
          label="inputs (JSON array of AddressCredits)"
          value={inputs}
          onChangeText={setInputs}
          placeholder='[{"addressType":0,"hash":"<40 hex>","credits":"100000"}]'
        />
      </Action>

      <Action
        call="topUpIdentityFromCore"
        note="Uses managerId, walletId and identityId. Builds a new Core asset lock from the wallet's balance."
        run={() =>
          topUpIdentityFromCore(managerId, walletId, identityId, {
            amountDuffs,
            accountIndex: requiredNumberArg(accountIndex),
          })
        }
      >
        <TextField testID="topUpIdentityFromCore-amountDuffs-input" label="amountDuffs" value={amountDuffs} onChangeText={setAmountDuffs} />
        <TextField testID="topUpIdentityFromCore-accountIndex-input" label="accountIndex" value={accountIndex} onChangeText={setAccountIndex} />
      </Action>

      <Section title="Tracked asset lock" note="The outpoint of a tracked top-up lock (its txid as explorers show it); filled in when opened from a lock.">
        <TextField testID="identity-top-up-txid-input" label="txid" value={txid} onChangeText={setTxid} />
        <TextField testID="identity-top-up-vout-input" label="vout" value={vout} onChangeText={setVout} />
      </Section>

      <Action
        call="resumeTopUpWithAssetLock"
        note="Uses managerId, walletId, identityId and the outpoint above."
        run={() => resumeTopUpWithAssetLock(managerId, walletId, identityId, outPoint())}
      />

      <Action
        call="resumeTopUpToRecordedRecipient"
        note="Uses managerId, walletId and the outpoint above: tops up the identity the lock records."
        run={() => resumeTopUpToRecordedRecipient(managerId, walletId, outPoint())}
      />

      <Action
        call="assignTopUpRecipient"
        note="Uses managerId, walletId, identityId and the outpoint above. Platform may already have used a lock that records no identity; acknowledge that only after reading this."
        run={() =>
          assignTopUpRecipient(managerId, walletId, {
            outPointTxid: txid,
            outPointVout: requiredNumberArg(vout),
            identityId,
            acknowledgeUnknownConsumption: acknowledge === 'true',
          })
        }
      >
        <ChoiceField
          testID="assignTopUpRecipient-acknowledgeUnknownConsumption"
          label="acknowledgeUnknownConsumption"
          options={['false', 'true'] as const}
          value={acknowledge}
          onChange={setAcknowledge}
        />
      </Action>
    </>
  );
}
