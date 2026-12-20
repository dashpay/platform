/**
 * One identity, as the reference apps' identity detail: the stored row (from
 * the last `storedIdentities`), its alias (kept by this app only), a refresh
 * from Platform, removal from this device, and the screens of its credits
 * and keys. Opened with `identityId`, `walletId` and `managerId` (the
 * manager its row was listed under, kept when the session's manager changes,
 * so a removal goes to the manager whose wallet holds it); each missing one
 * is the session's.
 */
import React, { useState } from 'react';
import { Text } from 'react-native';
import {
  refreshIdentity,
  removeIdentityFromDevice,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Button, Section, TextField } from '../../components/fields';
import type { ScreenProps } from '../../navigation/types';
import { useSession } from '../../session';
import { monospace, usePalette } from '../../theme';
import { Link } from './rows';
import { identitiesStore, useIdentitiesState } from './state';

export function IdentityDetailScreen({ params }: ScreenProps) {
  const palette = usePalette();
  const session = useSession();
  const { identities, aliases } = useIdentitiesState();
  const identityId = params.identityId ?? session.identityId;
  const walletId = params.walletId ?? session.walletId;
  const managerId = params.managerId ?? session.managerId;
  const row = identities.find(entry => entry.identityId === identityId);
  const [alias, setAlias] = useState(aliases[identityId] ?? '');
  const linkParams = { identityId, walletId, managerId };

  return (
    <>
      <Section title="Identity" note="The row the SDK stored, as last read by storedIdentities.">
        <Text testID="identity-detail-id" selectable style={{ color: palette.text, fontFamily: monospace }}>
          {identityId}
        </Text>
        <Text testID="identity-detail-manager" selectable style={{ color: palette.muted, fontFamily: monospace }}>
          {`manager ${managerId}`}
        </Text>
        <Text testID="identity-detail-row" selectable style={{ color: palette.muted, fontFamily: monospace }}>
          {row === undefined ? 'No stored row read for it.' : JSON.stringify(row, null, 2)}
        </Text>
      </Section>

      <Section title="Alias" note="Kept by this app only, in memory, as SwiftExampleApp's alias is kept by the app.">
        <TextField testID="identity-detail-alias-input" label="alias" value={alias} onChangeText={setAlias} />
        <Button
          testID="identity-detail-alias-button"
          title="Save alias"
          onPress={() => identitiesStore.setAlias(identityId, alias)}
        />
      </Section>

      <Action
        call="refreshIdentity"
        note="Uses managerId, walletId and this identity. Re-reads balance, revision and keys from Platform into the SDK's rows."
        run={() => refreshIdentity(managerId, walletId, identityId)}
      />

      <Section title="Credits">
        <Link testID="identity-detail-open-top-up" title="Top up" screen="identity-top-up" params={linkParams} />
        <Link
          testID="identity-detail-open-transfer"
          title="Transfer credits"
          screen="identity-transfer"
          params={linkParams}
        />
        <Link
          testID="identity-detail-open-withdraw"
          title="Withdraw and withdrawals"
          screen="identity-withdraw"
          params={linkParams}
        />
      </Section>

      <Section title="Keys">
        <Link testID="identity-detail-open-keys" title="Keys" screen="identity-keys" params={linkParams} />
        <Link
          testID="identity-detail-open-update"
          title="Add or disable keys"
          screen="identity-update"
          params={linkParams}
        />
      </Section>

      <Action
        call="removeIdentityFromDevice"
        note="Uses this identity and the manager it was opened with (shown above), not the session's current one. Nothing is broadcast; the identity stays on Platform. On iOS its Keychain items stay (the Swift SDK leaves them to the host)."
        run={() => removeIdentityFromDevice(managerId, identityId)}
      />
    </>
  );
}
