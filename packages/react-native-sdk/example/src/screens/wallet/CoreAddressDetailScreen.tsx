/**
 * One Core address (the reference apps' address detail): its path and
 * public key, and the private key reveal. The private key is a secret: a
 * host app authenticates the device owner before the call, and the output
 * stays masked until revealed.
 */
import React, { useState } from 'react';
import { coreAddressPrivateKey } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Section, TextField } from '../../components/fields';
import type { ScreenProps } from '../../navigation/types';
import { useSession } from '../../session';
import { Line } from './parts';

export function CoreAddressDetailScreen({ params }: ScreenProps) {
  const session = useSession();
  const { managerId } = session;
  const [walletId, setWalletId] = useState(params.walletId ?? session.walletId);
  const [address, setAddress] = useState(params.address ?? '');

  return (
    <>
      <Section title="Address">
        <Line label="derivation path" value={params.derivationPath ?? ''} />
        <Line label="public key" value={params.publicKey ?? ''} />
      </Section>
      <Action
        call="coreAddressPrivateKey"
        secret
        note="Reveals the address's private key (hex and WIF). Masked until revealed; never logged."
        run={() => coreAddressPrivateKey(managerId, walletId, address)}
      >
        <TextField
          testID="coreAddressPrivateKey-walletId-input"
          label="walletId"
          value={walletId}
          onChangeText={setWalletId}
        />
        <TextField
          testID="coreAddressPrivateKey-address-input"
          label="address"
          value={address}
          onChangeText={setAddress}
        />
      </Action>
    </>
  );
}
