/**
 * One identity, as the reference apps' identity detail: the stored row (from
 * the last `storedIdentities`), its alias (kept by this app only), a refresh
 * from Platform, removal from this device, and the screens of its credits
 * and keys. Opened with `identityId`, `walletId` and `managerId` (the
 * manager and wallet its row was listed under, kept when the session's
 * change, so every call and pushed screen goes to the manager whose wallet
 * holds it); each missing one is the session's. A row whose manager this
 * app opened and has closed since (`managerOpenedHere`, and the manager no
 * longer among the session's open managers) says so and offers no removal.
 */
import React, { useState } from 'react';
import {
  refreshIdentity,
  removeIdentityFromDevice,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Button, Section, TextField } from '../../components/fields';
import type { ScreenProps } from '../../navigation/types';
import { useSession } from '../../session';
import { postQuantumSearches } from '../addresses/postQuantumSearches';
import { monospace, usePalette } from '../../theme';
import { Link } from './rows';
import { identitiesStore, isOpenManager, useIdentitiesState } from './state';
import { IdText } from '../../components/identified';

export function IdentityDetailScreen({ params }: ScreenProps) {
  const palette = usePalette();
  const session = useSession();
  const { identities, aliases } = useIdentitiesState();
  const identityId = params.identityId ?? session.identityId;
  const walletId = params.walletId ?? session.walletId;
  const managerId = params.managerId ?? session.managerId;
  const managerClosed =
    params.managerOpenedHere === 'true' && !isOpenManager(session.managerNetworks, managerId);
  const row = identities.find(
    entry => entry.row.identityId === identityId && entry.managerId === managerId,
  )?.row;
  const [alias, setAlias] = useState(aliases[identityId] ?? '');
  const linkParams = { identityId, walletId, managerId };

  return (
    <>
      <Section title="Identity" note="The row the SDK stored, as last read by storedIdentities.">
        <IdText testID="identity-detail-id" selectable style={{ color: palette.text, fontFamily: monospace }}>
          {identityId}
        </IdText>
        <IdText testID="identity-detail-manager" selectable style={{ color: palette.muted, fontFamily: monospace }}>
          {managerClosed ? `manager ${managerId} (closed)` : `manager ${managerId}`}
        </IdText>
        <IdText testID="identity-detail-row" selectable style={{ color: palette.muted, fontFamily: monospace }}>
          {row === undefined ? 'No stored row read for it.' : JSON.stringify(row, null, 2)}
        </IdText>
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

      {managerClosed ? (
        <Section title="removeIdentityFromDevice">
          <IdText testID="identity-detail-manager-closed" style={{ color: palette.muted }}>
            {`The manager this identity was listed under (${managerId}) has been closed, so it is not removed through another one. Open its wallet again and read the identities to remove it.`}
          </IdText>
        </Section>
      ) : (
        <Action
          call="removeIdentityFromDevice"
          note="Uses this identity and the manager it was opened with (shown above), not the session's current one. Nothing is broadcast; the identity stays on Platform. On iOS its Keychain items stay (the Swift SDK leaves them to the host)."
          run={() =>
            postQuantumSearches.withNoneRunning(managerId, () =>
              removeIdentityFromDevice(managerId, identityId),
            )
          }
        />
      )}
    </>
  );
}
