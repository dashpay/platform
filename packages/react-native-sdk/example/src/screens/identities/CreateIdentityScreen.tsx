/**
 * Create an identity, as the reference apps' create screen: the key plan
 * reads, the keys Rust decides (their private keys stored by the SDK), the
 * optional classical DashPay pair, then one of three fundings: a new Core
 * asset lock, the wallet's Platform addresses, or a tracked asset lock (a
 * resumable registration, opened from the Identities list with its outpoint
 * and slot). Each registration's progress shows in the list below.
 *
 * A resume sends one slot, the key set's: the prepared keys' slot, or the
 * opened lock's until keys are prepared.
 *
 * Opened from a tracked lock, it uses the manager and wallet the lock was
 * listed under (`managerId`, `walletId` params); otherwise the session's.
 */
import React, { useState } from 'react';
import {
  newIdentityFundingMinimumCredits,
  newIdentityTakesClassicalDashPayKeys,
  prepareNewIdentityKeys,
  registerIdentityFromAddresses,
  registerIdentityWithFunding,
  resumeIdentityWithAssetLock,
} from '@dashevo/react-native-sdk';
import type { IdentityKey } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Button, ChoiceField, Section, TextField } from '../../components/fields';
import { jsonArg, requiredNumberArg } from '../../inputs';
import type { ScreenProps } from '../../navigation/types';
import { useSession } from '../../session';
import { StartSpv } from '../sync/StartSpv';
import { Link } from './rows';
import { RegistrationsList } from './RegistrationsList';
import {
  identitiesStore,
  listedUnder,
  stagedKeysOf,
  useIdentitiesState,
} from './state';

/** DashPay's contract and the document type its classical key pair is bound to. */
export const DASHPAY_CONTRACT_ID =
  'a2a1b4ac6fef22ea2a1a68e8123644b357875f6b412c18109281c146e7b271bc';
export const DASHPAY_DOCUMENT_TYPE = 'contactRequest';

export function CreateIdentityScreen({ params }: ScreenProps) {
  const session = useSession();
  const managerId = params.managerId ?? session.managerId;
  const walletId = params.walletId ?? session.walletId;
  // A registration's row keeps these, and whether this app opened the manager.
  const under = () => listedUnder(managerId, walletId, session.managerNetworks);
  const { stagedKeys } = useIdentitiesState();
  const ownStaged = stagedKeysOf(stagedKeys, managerId, walletId);
  const [identityIndex, setIdentityIndex] = useState(params.identityIndex ?? '');
  const [includeDashPayKeys, setIncludeDashPayKeys] = useState<'true' | 'false'>('false');
  const [keysText, setKeysText] = useState('');
  const [ownKeyCount, setOwnKeyCount] = useState<number | null>(null);
  // A resume's one slot, sent as keySet.identityIndex: the opened lock's
  // slot, then the one prepareNewIdentityKeys returned with the keys.
  const [keySetIndex, setKeySetIndex] = useState(params.identityIndex ?? '');
  const [amountDuffs, setAmountDuffs] = useState('');
  const [accountIndex, setAccountIndex] = useState('0');
  const [amountCredits, setAmountCredits] = useState('');
  const [outPointTxid, setOutPointTxid] = useState(params.outPointTxid ?? '');
  const [outPointVout, setOutPointVout] = useState(params.outPointVout ?? '');

  const keys = () => jsonArg(keysText) as IdentityKey[];
  const index = () => requiredNumberArg(identityIndex);
  const pairParams = (offset: number, purpose: string) => ({
    managerId,
    walletId,
    identityIndex,
    keyId: ownKeyCount === null ? '' : String(ownKeyCount + offset),
    keyType: '0',
    purpose,
    securityLevel: '3',
    boundsKind: 'singleContractDocumentType',
    boundsId: DASHPAY_CONTRACT_ID,
    documentTypeName: DASHPAY_DOCUMENT_TYPE,
  });

  return (
    <>
      <Action
        call="newIdentityTakesClassicalDashPayKeys"
        note="Uses managerId and walletId. Whether to offer the classical DashPay pair (false from protocol version 16)."
        run={() => newIdentityTakesClassicalDashPayKeys(managerId, walletId)}
      />

      <Action
        call="newIdentityFundingMinimumCredits"
        note="Uses managerId and walletId. Credits; divide by 1,000, rounding up, for the smallest lock in duffs."
        run={() =>
          newIdentityFundingMinimumCredits(managerId, walletId, includeDashPayKeys === 'true')
        }
      >
        <ChoiceField
          testID="newIdentityFundingMinimumCredits-includeDashPayKeys"
          label="includeDashPayKeys"
          options={['false', 'true'] as const}
          value={includeDashPayKeys}
          onChange={setIncludeDashPayKeys}
        />
      </Action>

      <Action
        call="prepareNewIdentityKeys"
        note="Uses managerId and walletId. Rust decides the keys and the SDK stores their private keys; the rows fill the keys field below."
        run={() => prepareNewIdentityKeys(managerId, walletId, index())}
        onSuccess={set => {
          if (set === null || typeof set !== 'object' || !Array.isArray(set.keys)) {
            return;
          }
          setKeysText(JSON.stringify(set.keys));
          setOwnKeyCount(set.keys.length);
          setKeySetIndex(String(set.identityIndex));
        }}
      >
        <TextField
          testID="prepareNewIdentityKeys-identityIndex-input"
          label="identityIndex (also used by the registrations)"
          value={identityIndex}
          onChangeText={setIdentityIndex}
        />
      </Action>

      <Section
        title="Keys to register"
        note="The keys of prepareNewIdentityKeys, unchanged, then any DashPay pair. Edit freely: the registration takes this JSON as it is."
      >
        <TextField
          testID="identity-create-keys-input"
          label="keys (JSON array of IdentityKey)"
          value={keysText}
          onChangeText={setKeysText}
        />
        <Link
          testID="identity-create-derive-encryption"
          title="Derive the DashPay ENCRYPTION key"
          screen="identity-key-derive"
          params={pairParams(0, '1')}
        />
        <Link
          testID="identity-create-derive-decryption"
          title="Derive the DashPay DECRYPTION key"
          screen="identity-key-derive"
          params={pairParams(1, '2')}
        />
        <Button
          testID="identity-create-add-staged-button"
          title={`Add the ${ownStaged.length} key(s) this wallet derived to the keys`}
          onPress={() => {
            const current = jsonArg(keysText);
            const list = Array.isArray(current) ? current : [];
            setKeysText(
              JSON.stringify([...list, ...identitiesStore.takeStagedKeys(managerId, walletId)]),
            );
          }}
        />
      </Section>

      <StartSpv name="identity-create" managerId={managerId} />

      <Action
        call="registerIdentityWithFunding"
        note="Uses managerId and walletId, identityIndex and keys above. Funds a new Core asset lock from the wallet."
        run={() =>
          identitiesStore.track(
            'core',
            under(),
            index(),
            registerIdentityWithFunding(managerId, walletId, {
              amountDuffs,
              accountIndex: requiredNumberArg(accountIndex),
              identityIndex: index(),
              keys: keys(),
            }),
          )
        }
      >
        <TextField
          testID="registerIdentityWithFunding-amountDuffs-input"
          label="amountDuffs"
          value={amountDuffs}
          onChangeText={setAmountDuffs}
          placeholder="250000"
        />
        <TextField
          testID="registerIdentityWithFunding-accountIndex-input"
          label="accountIndex (also used from addresses)"
          value={accountIndex}
          onChangeText={setAccountIndex}
        />
      </Action>

      <Action
        call="registerIdentityFromAddresses"
        note="Uses managerId and walletId, identityIndex, accountIndex and keys above. Rust picks the Platform addresses of the account."
        run={() =>
          identitiesStore.track(
            'addresses',
            under(),
            index(),
            registerIdentityFromAddresses(managerId, walletId, {
              accountIndex: requiredNumberArg(accountIndex),
              amountCredits,
              identityIndex: index(),
              keys: keys(),
            }),
          )
        }
      >
        <TextField
          testID="registerIdentityFromAddresses-amountCredits-input"
          label="amountCredits"
          value={amountCredits}
          onChangeText={setAmountCredits}
        />
      </Action>

      <Action
        call="resumeIdentityWithAssetLock"
        note="Uses managerId and walletId and the keys above (the identity's own keys only: no DashPay pair) with keySet.identityIndex, the one slot for the lock and the keys. Opened from a resumable lock, the outpoint and the lock's slot are filled in; preparing keys sets the slot they were derived at."
        run={() => {
          const slot = requiredNumberArg(keySetIndex);
          return identitiesStore.track(
            'resume',
            under(),
            slot,
            resumeIdentityWithAssetLock(managerId, walletId, {
              outPointTxid,
              outPointVout: requiredNumberArg(outPointVout),
              keySet: { identityIndex: slot, keys: keys() },
            }),
          );
        }}
      >
        <TextField
          testID="resumeIdentityWithAssetLock-keySetIndex-input"
          label="keySet.identityIndex (the lock's slot; the keys must be prepared at it)"
          value={keySetIndex}
          onChangeText={setKeySetIndex}
        />
        <TextField
          testID="resumeIdentityWithAssetLock-outPointTxid-input"
          label="outPointTxid (hex, as explorers show it)"
          value={outPointTxid}
          onChangeText={setOutPointTxid}
        />
        <TextField
          testID="resumeIdentityWithAssetLock-outPointVout-input"
          label="outPointVout"
          value={outPointVout}
          onChangeText={setOutPointVout}
        />
      </Action>

      <RegistrationsList />
    </>
  );
}
