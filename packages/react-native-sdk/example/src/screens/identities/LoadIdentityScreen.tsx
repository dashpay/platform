/**
 * Load an identity by id: read it from Platform and show it (the SDK's JSON
 * text). Both reference apps then write the identity's rows and typed private
 * keys into their stores themselves; neither SDK has a call that stores an
 * identity or a typed private key read this way, so this screen shows what was
 * read and stores nothing.
 */
import React, { useState } from 'react';
import { fetchIdentity } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { TextField } from '../../components/fields';
import { useSession } from '../../session';

export function LoadIdentityScreen() {
  const { managerId, identityId } = useSession();
  const [id, setId] = useState('');

  return (
    <Action
      call="fetchIdentity"
      note="Uses managerId. The id is hex or Base58; empty, the session's identityId is used."
      run={() => fetchIdentity(managerId, id === '' ? identityId : id)}
    >
      <TextField
        testID="fetchIdentity-identityId-input"
        label="identityId (hex or Base58)"
        value={id}
        onChangeText={setId}
      />
    </Action>
  );
}
