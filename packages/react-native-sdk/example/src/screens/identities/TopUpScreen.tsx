/**
 * Top up an identity, as the reference apps' top-up screens: from the
 * Platform addresses of an account, which Rust picks, from P2PKH addresses
 * named here (picked from their balances for an amount, the largest first, or
 * typed as JSON), from a new Core asset lock,
 * or from a tracked asset lock (opened from the Identities list with its
 * outpoint): into this identity, into the identity the lock records, or by
 * first recording a recipient for a lock that records none.
 */
import React, { useRef, useState } from 'react';
import {
  assignTopUpRecipient,
  platformAddressBalances,
  resumeTopUpToRecordedRecipient,
  resumeTopUpToRecordedRecipientWithWaitResult,
  resumeTopUpWithAssetLock,
  resumeTopUpWithAssetLockWithWaitResult,
  topUpIdentityFromAccountAddresses,
  topUpIdentityFromAccountAddressesWithWaitResult,
  topUpIdentityFromAddresses,
  topUpIdentityFromAddressesWithWaitResult,
  topUpIdentityFromCore,
  topUpIdentityFromCoreWithWaitResult,
} from '@dashevo/react-native-sdk';
import type {
  AddressCredits,
  PlatformAddressBalance,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { ChoiceField, Section, TextField } from '../../components/fields';
import { jsonArg, optionalText, requiredNumberArg, withoutOmitted } from '../../inputs';
import type { ScreenProps } from '../../navigation/types';
import { useScoped } from '../../scoped';
import { useSession } from '../../session';
import { StartSpv } from '../sync/StartSpv';
import { Flow, rowsOf } from '../wallet/parts';
import { topUpInputs } from './topUpInputs';

export function TopUpScreen({ params }: ScreenProps) {
  const session = useSession();
  const managerId = params.managerId ?? session.managerId;
  const walletId = params.walletId ?? session.walletId;
  const [identityId, setIdentityId] = useState(params.identityId ?? session.identityId);
  const handles = `${managerId}\n${walletId}`;
  const currentHandles = useRef(handles);
  currentHandles.current = handles;
  // One wallet's addresses cannot pay from another.
  const [scopedInputs, setInputs] = useScoped<string>(handles);
  const inputs = scopedInputs ?? '';
  const [amountCredits, setAmountCredits] = useState('');
  const [paymentAccount, setPaymentAccount] = useState('0');
  const [accountCredits, setAccountCredits] = useState('');
  const [feeReserve, setFeeReserve] = useState('');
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
        call="topUpIdentityFromAccountAddresses"
        note="Uses managerId, walletId and identityId. Rust picks the account's Platform addresses, post-quantum ones included, and pays the fee on top."
        run={() =>
          topUpIdentityFromAccountAddresses(
            managerId,
            walletId,
            identityId,
            withoutOmitted({
              accountIndex: requiredNumberArg(paymentAccount),
              amountCredits: accountCredits,
              feeReserveCredits: optionalText(feeReserve),
            }),
          )
        }
      >
        <TextField
          testID="topUpIdentityFromAccountAddresses-accountIndex-input"
          label="accountIndex (the Platform payment account)"
          value={paymentAccount}
          onChangeText={setPaymentAccount}
        />
        <TextField
          testID="topUpIdentityFromAccountAddresses-amountCredits-input"
          label="amountCredits"
          value={accountCredits}
          onChangeText={setAccountCredits}
        />
        <TextField
          testID="topUpIdentityFromAccountAddresses-feeReserveCredits-input"
          label="feeReserveCredits (empty: left out, Rust's minimum)"
          value={feeReserve}
          onChangeText={setFeeReserve}
        />
      </Action>

      <Action
        call="topUpIdentityFromAccountAddressesWithWaitResult"
        note="The same top-up with the fields above, returning the new balance with the evidence of its wait (value and evidence). It is a top-up of its own: press one of the two."
        run={() =>
          topUpIdentityFromAccountAddressesWithWaitResult(
            managerId,
            walletId,
            identityId,
            withoutOmitted({
              accountIndex: requiredNumberArg(paymentAccount),
              amountCredits: accountCredits,
              feeReserveCredits: optionalText(feeReserve),
            }),
          )
        }
      />

      <Section
        title="Inputs from the P2PKH balances"
        note="Uses managerId and walletId. For topUpIdentityFromAddresses, which takes P2PKH addresses only. Picks the largest balances first, up to the amount, and fills the inputs below; check them before the top-up. The balances are what the last Platform address sync found."
      >
        <TextField
          testID="identity-top-up-pick-credits-input"
          label="amount (credits, a decimal string)"
          value={amountCredits}
          onChangeText={setAmountCredits}
        />
        <Flow
          name="identity-top-up-pick"
          title="Pick the inputs"
          run={async () => {
            if (!/^[0-9]+$/.test(amountCredits)) {
              throw new Error('type the amount as a whole number of credits');
            }
            const balances = rowsOf<PlatformAddressBalance>(
              await platformAddressBalances(managerId, walletId),
            );
            if (currentHandles.current !== handles) {
              throw new Error('the wallet changed while its balances were read: pick again');
            }
            const picked = topUpInputs(balances, BigInt(amountCredits));
            if (picked === null) {
              throw new Error(`the Platform balances do not cover ${amountCredits} credits`);
            }
            setInputs(JSON.stringify(picked));
            return picked;
          }}
        />
      </Section>

      <Action
        call="topUpIdentityFromAddresses"
        note="Uses managerId, walletId and identityId. The P2PKH addresses to spend, as JSON: picked above, or typed."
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
        call="topUpIdentityFromAddressesWithWaitResult"
        note="The same top-up from the inputs above, returning the new balance with the evidence of its wait. It is a top-up of its own: press one of the two."
        run={() =>
          topUpIdentityFromAddressesWithWaitResult(managerId, walletId, identityId, jsonArg(inputs) as AddressCredits[])
        }
      />

      <StartSpv name="identity-top-up" managerId={managerId} />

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

      <Action
        call="topUpIdentityFromCoreWithWaitResult"
        note="The same top-up with the fields above, returning the new balance with the evidence of its wait. It is a top-up of its own, with a new asset lock: press one of the two."
        run={() =>
          topUpIdentityFromCoreWithWaitResult(managerId, walletId, identityId, {
            amountDuffs,
            accountIndex: requiredNumberArg(accountIndex),
          })
        }
      />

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
        call="resumeTopUpWithAssetLockWithWaitResult"
        note="The same resume, returning the new balance with the evidence of its wait (absent, earlierResultAdopted, when an earlier call's top-up had already executed)."
        run={() => resumeTopUpWithAssetLockWithWaitResult(managerId, walletId, identityId, outPoint())}
      />

      <Action
        call="resumeTopUpToRecordedRecipient"
        note="Uses managerId, walletId and the outpoint above: tops up the identity the lock records."
        run={() => resumeTopUpToRecordedRecipient(managerId, walletId, outPoint())}
      />

      <Action
        call="resumeTopUpToRecordedRecipientWithWaitResult"
        note="The same resume, returning the identity paid and its new balance with the evidence of its wait."
        run={() => resumeTopUpToRecordedRecipientWithWaitResult(managerId, walletId, outPoint())}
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
