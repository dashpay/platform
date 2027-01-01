/**
 * Add keys to an identity and disable keys of it in one identity update, as
 * the reference apps' add key and disable key flows. A key to add is first
 * derived and stored on the derive screen, at the next key id after the
 * stored keys (`max + 1`, as both apps pick it), then taken in here.
 * Opened with `managerId` and `walletId` (each missing one is the
 * session's), it derives under those and takes in only the keys they
 * derived, so a key of another wallet never joins this update.
 *
 * An identity without the classical DashPay keys, such as one created at
 * protocol version 16, or without the keys for key exchanges, such as one
 * created earlier, gets them here too: from the reference apps' cards
 * (`MissingKeysCards`), or call by call, where a preparation's rows fill the
 * keys to add for `updateIdentity`.
 */
import React, { useEffect, useRef, useState } from 'react';
import {
  identityNeedsClassicalDashPayKeys,
  identityNeedsKeyExchangeKeys,
  prepareClassicalDashPayKeys,
  prepareKeyExchangeKeys,
  updateIdentity,
  updateIdentityWithWaitResult,
} from '@dashevo/react-native-sdk';
import type { IdentityKey } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Button, Section, TextField } from '../../components/fields';
import { jsonArg, numberListArg } from '../../inputs';
import type { ScreenProps } from '../../navigation/types';
import { useSession } from '../../session';
import { MissingKeysCards } from './MissingKeysCards';
import { Link } from './rows';
import { identitiesStore, stagedKeysOf, useIdentitiesState } from './state';

export function UpdateIdentityScreen({ params }: ScreenProps) {
  const session = useSession();
  const managerId = params.managerId ?? session.managerId;
  const walletId = params.walletId ?? session.walletId;
  const [identityId, setIdentityId] = useState(params.identityId ?? session.identityId);
  const { keys, stagedKeys, identities } = useIdentitiesState();
  const ownStaged = stagedKeysOf(stagedKeys, managerId, walletId);
  const [addKeys, setAddKeys] = useState('[]');
  const [externalIds, setExternalIds] = useState('');
  const [disableIds, setDisableIds] = useState(params.disableKeyIds ?? '');
  const stored = keys[identityId] ?? [];
  const nextKeyId = stored.length === 0 ? '' : String(Math.max(...stored.map(row => row.keyId)) + 1);
  const identityIndex = identities.find(
    entry => entry.row.identityId === identityId && entry.managerId === managerId,
  )?.row.identityIndex;
  // Whose keys a preparation gives. Its rows are dropped when the screen
  // names another identity, wallet or manager, before they arrive or after.
  const target = `${managerId}\n${walletId}\n${identityId}`;
  const currentTarget = useRef(target);
  currentTarget.current = target;
  const preparedKeys = useRef<string | undefined>(undefined);
  useEffect(() => {
    const prepared = preparedKeys.current;
    preparedKeys.current = undefined;
    // Keys the user typed or took in stay.
    setAddKeys(current => (current === prepared ? '[]' : current));
  }, [target]);
  const takePrepared = (rows: IdentityKey[]) => {
    if (Array.isArray(rows) && currentTarget.current === target) {
      preparedKeys.current = JSON.stringify(rows);
      setAddKeys(preparedKeys.current);
    }
  };

  return (
    <>
      <Section
        title="Keys to add"
        note="Derive each key first; its private key is stored by the SDK. The next key id comes from the stored keys (read them on the Keys screen)."
      >
        <Link
          testID="identity-update-open-derive"
          title={`Derive a key${nextKeyId === '' ? '' : ` (key id ${nextKeyId})`}`}
          screen="identity-key-derive"
          params={{
            managerId,
            walletId,
            identityId,
            keyId: nextKeyId,
            identityIndex: identityIndex === undefined ? undefined : String(identityIndex),
            purpose: '0',
            securityLevel: '2',
            keyType: '0',
          }}
        />
        <Button
          testID="identity-update-add-staged-button"
          title={`Take in the ${ownStaged.length} key(s) this wallet derived`}
          onPress={() => {
            const current = jsonArg(addKeys);
            const list = Array.isArray(current) ? current : [];
            setAddKeys(
              JSON.stringify([...list, ...identitiesStore.takeStagedKeys(managerId, walletId)]),
            );
          }}
        />
      </Section>

      <MissingKeysCards managerId={managerId} walletId={walletId} identityId={identityId} />

      <Section
        title="Classical DashPay keys"
        note="The two keys contact requests are encrypted with and to. An identity created at protocol version 16 has neither until this adds them. The identity is updateIdentity's identityId below."
      />

      <Action
        call="identityNeedsClassicalDashPayKeys"
        note="Uses managerId, walletId and identityId below. Whether the identity lacks a key to send or to receive a contact request with."
        run={() => identityNeedsClassicalDashPayKeys(managerId, walletId, identityId)}
      />

      <Action
        call="prepareClassicalDashPayKeys"
        note="Uses managerId, walletId and identityId below. The SDK derives the missing keys and stores their private keys. Replaces addPublicKeys below with their rows: send them unchanged with updateIdentity. An empty list means none is needed: do not press updateIdentity then."
        run={() => prepareClassicalDashPayKeys(managerId, walletId, identityId)}
        onSuccess={takePrepared}
      />

      <Section
        title="Keys for key exchanges"
        note="The key others write a key exchange to and the key that signs the ones the identity writes (protocol version 16). An identity created earlier has neither until this adds them. Until one update has landed they get the same key ids as the classical DashPay keys: add one kind, then prepare the other."
      />

      <Action
        call="identityNeedsKeyExchangeKeys"
        note="Uses managerId, walletId and identityId below. Whether the identity lacks a key for key exchanges; false below protocol version 16."
        run={() => identityNeedsKeyExchangeKeys(managerId, walletId, identityId)}
      />

      <Action
        call="prepareKeyExchangeKeys"
        note="Uses managerId, walletId and identityId below. As prepareClassicalDashPayKeys, for the keys above: replaces addPublicKeys below with their rows."
        run={() => prepareKeyExchangeKeys(managerId, walletId, identityId)}
        onSuccess={takePrepared}
      />

      <Action
        call="updateIdentity"
        note="Uses managerId and walletId. Signed by the identity's MASTER key. Makes no call while another update of this identity runs, from here or from a card above."
        run={() =>
          identitiesStore.runUpdate(identityId, () =>
            updateIdentity(managerId, walletId, identityId, {
              addPublicKeys: jsonArg(addKeys) as IdentityKey[],
              ...(externalIds === '' ? {} : { externalKeyIds: numberListArg(externalIds) }),
              disablePublicKeyIds: disableIds === '' ? [] : numberListArg(disableIds),
            }),
          )
        }
      >
        <TextField testID="updateIdentity-identityId-input" label="identityId" value={identityId} onChangeText={setIdentityId} />
        <TextField
          testID="updateIdentity-addPublicKeys-input"
          label="addPublicKeys (JSON array of IdentityKey)"
          value={addKeys}
          onChangeText={setAddKeys}
        />
        <TextField
          testID="updateIdentity-externalKeyIds-input"
          label="externalKeyIds (added keys this wallet did not derive)"
          value={externalIds}
          onChangeText={setExternalIds}
        />
        <TextField
          testID="updateIdentity-disablePublicKeyIds-input"
          label="disablePublicKeyIds"
          value={disableIds}
          onChangeText={setDisableIds}
        />
      </Action>

      <Action
        call="updateIdentityWithWaitResult"
        note="The same update with the fields above, returning the evidence of its wait (one step, identity_update). It is an update of its own: press one of the two."
        run={() =>
          identitiesStore.runUpdate(identityId, () =>
            updateIdentityWithWaitResult(managerId, walletId, identityId, {
              addPublicKeys: jsonArg(addKeys) as IdentityKey[],
              ...(externalIds === '' ? {} : { externalKeyIds: numberListArg(externalIds) }),
              disablePublicKeyIds: disableIds === '' ? [] : numberListArg(disableIds),
            }),
          )
        }
      />
    </>
  );
}
