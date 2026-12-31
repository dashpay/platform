/**
 * The address queries of Settings > Platform queries: an address's balance
 * and nonce, several at once, and the public keys addresses stored. They
 * take addresses as storage bytes (hex); the first action reads them from
 * a bech32m address and adds them to the fields, as the reference apps'
 * address queries accept either form.
 */
import React, { useState } from 'react';
import {
  getAddressInfo,
  getAddressInfos,
  getAddressPublicKeys,
  platformAddressStorageBytes,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { TextField } from '../../components/fields';
import { useSession } from '../../session';

/** The non-empty lines of a field, trimmed. */
export function linesOf(text: string): string[] {
  return text
    .split('\n')
    .map(line => line.trim())
    .filter(line => line !== '');
}

export function AddressQueriesScreen() {
  const { managerId } = useSession();
  const [bech32m, setBech32m] = useState('');
  const [address, setAddress] = useState('');
  const [addresses, setAddresses] = useState('');

  return (
    <>
      <Action
        call="platformAddressStorageBytes"
        note="No manager. Fills the address and appends to the list."
        run={() => platformAddressStorageBytes(bech32m)}
        onSuccess={bytes => {
          setAddress(bytes);
          setAddresses(list => (list === '' ? bytes : `${list}\n${bytes}`));
        }}
      >
        <TextField
          testID="platformAddressStorageBytes-bech32m-input"
          label="bech32m (tdash1…, dash1…)"
          value={bech32m}
          onChangeText={setBech32m}
        />
      </Action>

      <Action
        call="getAddressInfo"
        note="Uses managerId. null when Platform has no such address."
        run={() => getAddressInfo(managerId, address)}
      >
        <TextField
          testID="getAddressInfo-address-input"
          label="address (storage bytes, hex)"
          value={address}
          onChangeText={setAddress}
        />
      </Action>

      <Action
        call="getAddressInfos"
        note="Uses managerId and the addresses below."
        run={() => getAddressInfos(managerId, linesOf(addresses))}
      >
        <TextField
          testID="getAddressInfos-addresses-input"
          label="addresses (storage bytes, hex; one per line)"
          value={addresses}
          onChangeText={setAddresses}
        />
      </Action>

      <Action
        call="getAddressPublicKeys"
        note="Uses managerId and the addresses above. Protocol version 16 and later; an empty list is refused."
        run={() => getAddressPublicKeys(managerId, linesOf(addresses))}
      />
    </>
  );
}
