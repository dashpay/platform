/**
 * Create an identity, as the reference apps' create screen: the key plan
 * reads, then the new identity as the wallet provisions it
 * (`provisionNewIdentity`: the slot it picks and holds, the keys Rust decides
 * with the optional classical DashPay pair, their private keys stored by the
 * SDK), then one of three fundings: a new Core asset lock, the wallet's
 * Platform addresses, or a tracked asset lock (a resumable registration,
 * opened from the Identities list with its outpoint and slot). Each
 * registration's progress shows in the list below. A provisioned slot that
 * will take no registration is given back with
 * `releaseProvisionedIdentitySlot`; each button here is one call, so this
 * screen gives nothing back by itself.
 *
 * The lower-level path stays for a custom key set: the keys at a typed slot
 * (`prepareNewIdentityKeys`) and the pair derived key by key. A resume uses
 * it, as a lock funds only the keys of its own slot: it sends one slot, the
 * key set's, the prepared keys' slot, or the opened lock's until keys are
 * prepared. Provisioning does not change that slot.
 *
 * Opened from a tracked lock, it uses the manager and wallet the lock was
 * listed under (`managerId`, `walletId` params); otherwise the session's.
 */
import React, { useState } from 'react';
import {
  newIdentityFundingMinimumCredits,
  newIdentityTakesClassicalDashPayKeys,
  prepareNewIdentityKeys,
  provisionNewIdentity,
  registerIdentityFromAddresses,
  registerIdentityFromAddressesWithWaitResult,
  registerIdentityWithFunding,
  registerIdentityWithFundingWithWaitResult,
  releaseProvisionedIdentitySlot,
  resumeIdentityWithAssetLock,
  resumeIdentityWithAssetLockWithWaitResult,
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
  const [withClassicalDashPayKeys, setWithClassicalDashPayKeys] = useState<'true' | 'false'>('false');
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
        call="provisionNewIdentity"
        note="Uses managerId and walletId. The wallet picks the next slot and holds it, decides the keys (with the classical DashPay pair when asked for and the network takes it, before protocol version 16) and the SDK stores their private keys. Fills identityIndex and the keys field below, which the registrations use. The resume keeps its own slot."
        run={() =>
          provisionNewIdentity(managerId, walletId, {
            withClassicalDashPayKeys: withClassicalDashPayKeys === 'true',
          })
        }
        onSuccess={provisioned => {
          if (
            provisioned === null ||
            typeof provisioned !== 'object' ||
            !Array.isArray(provisioned.keys)
          ) {
            return;
          }
          setKeysText(JSON.stringify(provisioned.keys));
          setOwnKeyCount(provisioned.keys.length);
          setIdentityIndex(String(provisioned.identityIndex));
        }}
      >
        <ChoiceField
          testID="provisionNewIdentity-withClassicalDashPayKeys"
          label="withClassicalDashPayKeys"
          options={['false', 'true'] as const}
          value={withClassicalDashPayKeys}
          onChange={setWithClassicalDashPayKeys}
        />
      </Action>

      <Action
        call="releaseProvisionedIdentitySlot"
        note="Uses managerId and walletId and identityIndex below, which provisionNewIdentity fills. Gives back a slot the wallet holds for a provisioned identity nothing will be registered at, so the next provisioning can take it; resolves whether the wallet held it. Never while a registration at the slot may run, or after one returned: it ends the hold itself when nothing was sent."
        run={() => releaseProvisionedIdentitySlot(managerId, walletId, index())}
      />

      <Section
        title="Lower level: keys at a slot of your own"
        note="For a custom key set, or the keys of a tracked lock's slot for a resume. The wallet holds no slot for these and adds no DashPay pair: derive it with the links below."
      />

      <Action
        call="prepareNewIdentityKeys"
        note="Uses managerId and walletId. Rust decides the keys at the typed slot and the SDK stores their private keys; the rows fill the keys field below, and the slot the resume's keySet.identityIndex."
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
          label="identityIndex (also used by the registrations; provisionNewIdentity fills it)"
          value={identityIndex}
          onChangeText={setIdentityIndex}
        />
      </Action>

      <Section
        title="Keys to register"
        note="The keys of provisionNewIdentity, or of prepareNewIdentityKeys then any DashPay pair, unchanged. Edit freely: the registration takes this JSON as it is."
      >
        <TextField
          testID="identity-create-keys-input"
          label="keys (JSON array of IdentityKey)"
          value={keysText}
          onChangeText={setKeysText}
        />
        <Link
          testID="identity-create-derive-encryption"
          title="Derive the DashPay ENCRYPTION key (lower level)"
          screen="identity-key-derive"
          params={pairParams(0, '1')}
        />
        <Link
          testID="identity-create-derive-decryption"
          title="Derive the DashPay DECRYPTION key (lower level)"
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
        call="registerIdentityWithFundingWithWaitResult"
        note="The same registration with the fields above, returning the new identity's id with the evidence of its wait (value and evidence). It is a registration of its own, with a new asset lock: press one of the two."
        run={() => {
          const at = under();
          const slot = index();
          const written = registerIdentityWithFundingWithWaitResult(managerId, walletId, {
            amountDuffs,
            accountIndex: requiredNumberArg(accountIndex),
            identityIndex: slot,
            keys: keys(),
          });
          identitiesStore.track('core', at, slot, written.then(result => result.value));
          return written;
        }}
      />

      <Action
        call="registerIdentityFromAddresses"
        note="Uses managerId and walletId, identityIndex, accountIndex and keys above. Rust picks the Platform addresses of the account, post-quantum ones included."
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
        call="registerIdentityFromAddressesWithWaitResult"
        note="The same registration with the fields above, returning the new identity's id with the evidence of its wait. It is a registration of its own: press one of the two."
        run={() => {
          const at = under();
          const slot = index();
          const written = registerIdentityFromAddressesWithWaitResult(managerId, walletId, {
            accountIndex: requiredNumberArg(accountIndex),
            amountCredits,
            identityIndex: slot,
            keys: keys(),
          });
          identitiesStore.track('addresses', at, slot, written.then(result => result.value));
          return written;
        }}
      />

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

      <Action
        call="resumeIdentityWithAssetLockWithWaitResult"
        note="The same resume with the fields above, returning the new identity's id with the evidence of its wait (absent, earlierResultAdopted, when an earlier attempt with this lock had registered the identity: this call took it in and sent nothing; when its wait returned nothing, absent, provedByLaterRead, when a proved block holds its registration, or effectProvedByLaterRead, when only an identity at the lock's id holds a key it signed, or when it signed an open registration again, whose proved block can hold an earlier call's attempt)."
        run={() => {
          const at = under();
          const slot = requiredNumberArg(keySetIndex);
          const written = resumeIdentityWithAssetLockWithWaitResult(managerId, walletId, {
            outPointTxid,
            outPointVout: requiredNumberArg(outPointVout),
            keySet: { identityIndex: slot, keys: keys() },
          });
          identitiesStore.track('resume', at, slot, written.then(result => result.value));
          return written;
        }}
      />

      <RegistrationsList />
    </>
  );
}
