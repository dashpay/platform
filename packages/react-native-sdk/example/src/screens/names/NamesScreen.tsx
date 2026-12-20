/** DPNS names: resolve one, search by prefix. */
import React, { useState } from 'react';
import { resolveName, searchNames } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { TextField } from '../../components/fields';
import { requiredNumberArg } from '../../inputs';
import { useSession } from '../../session';

export function NamesScreen() {
  const { managerId, walletId } = useSession();
  const [name, setName] = useState('');
  const [prefix, setPrefix] = useState('');
  const [limit, setLimit] = useState('');

  return (
    <>
      <Action
        call="resolveName"
        note="Uses managerId and walletId."
        run={() => resolveName(managerId, walletId, name)}
      >
        <TextField
          testID="resolveName-name-input"
          label="name"
          value={name}
          onChangeText={setName}
          placeholder="alice or alice.dash"
        />
      </Action>

      <Action
        call="searchNames"
        note="Uses managerId and walletId."
        run={() =>
          searchNames(managerId, walletId, prefix, requiredNumberArg(limit))
        }
      >
        <TextField
          testID="searchNames-prefix-input"
          label="prefix"
          value={prefix}
          onChangeText={setPrefix}
        />
        <TextField
          testID="searchNames-limit-input"
          label="limit (empty: passed as undefined)"
          value={limit}
          onChangeText={setLimit}
        />
      </Action>
    </>
  );
}
