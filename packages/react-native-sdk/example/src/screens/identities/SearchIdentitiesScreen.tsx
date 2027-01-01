/**
 * Search the wallet for its identities, as the reference apps' "search
 * wallets" screen: the scan itself is `discoverIdentities` (on the Wallets
 * tab's "Manager and wallets" screen); here, the keys the scan probes, with
 * their private keys, masked until revealed.
 */
import React, { useState } from 'react';
import { previewIdentityRegistrationKeys } from '@dashevo/react-native-sdk';
import type { PreviewIdentityRegistrationKeysOptions } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { TextField } from '../../components/fields';
import { numberArg, withoutOmitted } from '../../inputs';
import { useSession } from '../../session';

export function SearchIdentitiesScreen() {
  const { managerId, walletId } = useSession();
  const [startIndex, setStartIndex] = useState('');
  const [count, setCount] = useState('');

  return (
    <Action
      call="previewIdentityRegistrationKeys"
      secret
      note="Uses managerId and walletId. The result holds private keys: masked until revealed. Empty fields keep the SDK's defaults."
      run={() =>
        previewIdentityRegistrationKeys(
          managerId,
          walletId,
          withoutOmitted<PreviewIdentityRegistrationKeysOptions>({
            startIndex: numberArg(startIndex),
            count: numberArg(count),
          }),
        )
      }
    >
      <TextField
        testID="previewIdentityRegistrationKeys-startIndex-input"
        label="startIndex"
        value={startIndex}
        onChangeText={setStartIndex}
      />
      <TextField
        testID="previewIdentityRegistrationKeys-count-input"
        label="count"
        value={count}
        onChangeText={setCount}
      />
    </Action>
  );
}
