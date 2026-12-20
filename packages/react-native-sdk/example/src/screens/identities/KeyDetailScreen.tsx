/**
 * One key of an identity, as the reference apps' key detail: the stored row,
 * whether its private key is on the device, importing a typed private key
 * and forgetting it (iOS, as SwiftExampleApp), revealing it (Android, as
 * KotlinExampleApp; masked until revealed), disabling the key and raising
 * its limits.
 */
import React, { useState } from 'react';
import { Text } from 'react-native';
import {
  forgetIdentityPrivateKey,
  hasIdentityPrivateKey,
  importIdentityPrivateKey,
  revealIdentityPrivateKey,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Section, TextField } from '../../components/fields';
import { requiredNumberArg } from '../../inputs';
import type { ScreenProps } from '../../navigation/types';
import { useSession } from '../../session';
import { monospace, usePalette } from '../../theme';
import { Link } from './rows';
import { useIdentitiesState } from './state';

export function KeyDetailScreen({ params }: ScreenProps) {
  const palette = usePalette();
  const session = useSession();
  const { managerId } = session;
  const walletId = params.walletId ?? session.walletId;
  const identityId = params.identityId ?? session.identityId;
  const { keys } = useIdentitiesState();
  const row = (keys[identityId] ?? []).find(entry => String(entry.keyId) === params.keyId);
  const [keyId, setKeyId] = useState(params.keyId ?? '');
  const [publicKey, setPublicKey] = useState(row?.publicKey ?? '');
  const [keyType, setKeyType] = useState(row?.keyType ?? '0');
  const [privateKey, setPrivateKey] = useState('');
  const ref = () => ({ identityId, keyId: requiredNumberArg(keyId), publicKey });

  return (
    <>
      <Section title="Key" note="The row the SDK stored, as last read by storedIdentityKeys.">
        <Text testID="identity-key-detail-row" selectable style={{ color: palette.muted, fontFamily: monospace }}>
          {row === undefined ? 'No stored row read for it.' : JSON.stringify(row, null, 2)}
        </Text>
        <TextField testID="identity-key-detail-keyId-input" label="keyId" value={keyId} onChangeText={setKeyId} />
        <TextField testID="identity-key-detail-publicKey-input" label="publicKey (hex)" value={publicKey} onChangeText={setPublicKey} />
        <Link
          testID="identity-key-detail-open-disable"
          title="Disable this key"
          screen="identity-update"
          params={{ identityId, walletId, disableKeyIds: keyId }}
        />
        <Link
          testID="identity-key-detail-open-limits"
          title="Key limits"
          screen="identity-key-limits"
          params={{ identityId, walletId, keyId }}
        />
      </Section>

      <Action
        call="hasIdentityPrivateKey"
        note="Uses managerId and this key. iOS looks it up by identity and key id, Android by public key."
        run={() => hasIdentityPrivateKey(managerId, ref())}
      />

      <Action
        call="importIdentityPrivateKey"
        note="iOS only. Uses managerId and this key: the typed key (hex or WIF) is checked against the public key, then stored."
        run={() => importIdentityPrivateKey(managerId, { ...ref(), keyType: requiredNumberArg(keyType), privateKey })}
        onSuccess={() => setPrivateKey('')}
      >
        <TextField testID="importIdentityPrivateKey-keyType-input" label="keyType" value={keyType} onChangeText={setKeyType} />
        <TextField
          testID="importIdentityPrivateKey-privateKey-input"
          label="privateKey (hex or WIF)"
          value={privateKey}
          onChangeText={setPrivateKey}
          secret
        />
      </Action>

      <Action
        call="forgetIdentityPrivateKey"
        note="iOS only. Uses managerId and this key: deletes its private key from the Keychain."
        run={() => forgetIdentityPrivateKey(managerId, ref())}
      />

      <Action
        call="revealIdentityPrivateKey"
        secret
        note="Android only. Uses managerId and the public key. The private key is masked until revealed."
        run={() => revealIdentityPrivateKey(managerId, publicKey)}
      />
    </>
  );
}
