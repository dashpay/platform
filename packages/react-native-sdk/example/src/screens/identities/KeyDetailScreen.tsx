/**
 * One key of an identity, as the reference apps' key detail: the stored row,
 * whether the device can sign with it, revealing its private key (Android,
 * as KotlinExampleApp; masked until revealed), disabling the key and raising
 * its limits. SwiftExampleApp's import and forget of a typed private key are
 * not here: no Swift SDK call stores or deletes a key so that the signer
 * finds or stops finding it without the host also writing the SDK's rows.
 */
import React, { useState } from 'react';
import {
  hasIdentityPrivateKey,
  revealIdentityPrivateKey,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Section, TextField } from '../../components/fields';
import type { ScreenProps } from '../../navigation/types';
import { useSession } from '../../session';
import { monospace, usePalette } from '../../theme';
import { Link } from './rows';
import { useIdentitiesState } from './state';
import { IdText } from '../../components/identified';

export function KeyDetailScreen({ params }: ScreenProps) {
  const palette = usePalette();
  const session = useSession();
  const managerId = params.managerId ?? session.managerId;
  const walletId = params.walletId ?? session.walletId;
  const identityId = params.identityId ?? session.identityId;
  const { keys } = useIdentitiesState();
  const row = (keys[identityId] ?? []).find(entry => String(entry.keyId) === params.keyId);
  const [keyId, setKeyId] = useState(params.keyId ?? '');
  const [publicKey, setPublicKey] = useState(row?.publicKey ?? '');

  return (
    <>
      <Section title="Key" note="The row the SDK stored, as last read by storedIdentityKeys.">
        <IdText testID="identity-key-detail-row" selectable style={{ color: palette.muted, fontFamily: monospace }}>
          {row === undefined ? 'No stored row read for it.' : JSON.stringify(row, null, 2)}
        </IdText>
        <TextField testID="identity-key-detail-keyId-input" label="keyId" value={keyId} onChangeText={setKeyId} />
        <TextField testID="identity-key-detail-publicKey-input" label="publicKey (hex)" value={publicKey} onChangeText={setPublicKey} />
        <Link
          testID="identity-key-detail-open-disable"
          title="Disable this key"
          screen="identity-update"
          params={{ identityId, walletId, managerId, disableKeyIds: keyId }}
        />
        <Link
          testID="identity-key-detail-open-limits"
          title="Key limits"
          screen="identity-key-limits"
          params={{ identityId, walletId, managerId, keyId }}
        />
      </Section>

      <Action
        call="hasIdentityPrivateKey"
        note="Uses managerId and the public key. iOS asks the SDK's signer whether it can sign with the key; Android whether a private key is stored under it."
        run={() => hasIdentityPrivateKey(managerId, publicKey)}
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
