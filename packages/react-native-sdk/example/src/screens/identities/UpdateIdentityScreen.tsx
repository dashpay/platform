/**
 * Add keys to an identity and disable keys of it in one identity update, as
 * the reference apps' add key and disable key flows. A key to add is first
 * derived and stored on the derive screen, at the next key id after the
 * stored keys (`max + 1`, as both apps pick it), then taken in here.
 * Opened with `managerId` and `walletId` (each missing one is the
 * session's), it derives under those and takes in only the keys they
 * derived, so a key of another wallet never joins this update.
 */
import React, { useState } from 'react';
import { updateIdentity } from '@dashevo/react-native-sdk';
import type { IdentityKey } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Button, Section, TextField } from '../../components/fields';
import { jsonArg, numberListArg } from '../../inputs';
import type { ScreenProps } from '../../navigation/types';
import { useSession } from '../../session';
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

      <Action
        call="updateIdentity"
        note="Uses managerId and walletId. Signed by the identity's MASTER key."
        run={() =>
          updateIdentity(managerId, walletId, identityId, {
            addPublicKeys: jsonArg(addKeys) as IdentityKey[],
            ...(externalIds === '' ? {} : { externalKeyIds: numberListArg(externalIds) }),
            disablePublicKeyIds: disableIds === '' ? [] : numberListArg(disableIds),
          })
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
    </>
  );
}
