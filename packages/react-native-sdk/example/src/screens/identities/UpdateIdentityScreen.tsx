/**
 * Add keys to an identity and disable keys of it in one identity update, as
 * the reference apps' add key and disable key flows. A key to add is first
 * derived and stored on the derive screen, at the next key id after the
 * stored keys (`max + 1`, as both apps pick it), then taken in here.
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
import { identitiesStore, useIdentitiesState } from './state';

export function UpdateIdentityScreen({ params }: ScreenProps) {
  const session = useSession();
  const managerId = params.managerId ?? session.managerId;
  const walletId = params.walletId ?? session.walletId;
  const [identityId, setIdentityId] = useState(params.identityId ?? session.identityId);
  const { keys, stagedKeys, identities } = useIdentitiesState();
  const [addKeys, setAddKeys] = useState('[]');
  const [disableIds, setDisableIds] = useState(params.disableKeyIds ?? '');
  const stored = keys[identityId] ?? [];
  const nextKeyId = stored.length === 0 ? '' : String(Math.max(...stored.map(row => row.keyId)) + 1);
  const identityIndex = identities.find(row => row.identityId === identityId)?.identityIndex;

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
          title={`Take in the ${stagedKeys.length} derived key(s)`}
          onPress={() => {
            const current = jsonArg(addKeys);
            const list = Array.isArray(current) ? current : [];
            setAddKeys(JSON.stringify([...list, ...stagedKeys]));
            identitiesStore.clearStagedKeys();
          }}
        />
      </Section>

      <Action
        call="updateIdentity"
        note="Uses managerId and walletId. Signed by the identity's MASTER key."
        run={() =>
          updateIdentity(managerId, walletId, identityId, {
            addPublicKeys: jsonArg(addKeys) as IdentityKey[],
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
          testID="updateIdentity-disablePublicKeyIds-input"
          label="disablePublicKeyIds"
          value={disableIds}
          onChangeText={setDisableIds}
        />
      </Action>
    </>
  );
}
