/**
 * An identity's DPNS names, as the "DPNS Names" section of the reference
 * apps' identity detail shows them: the names the SDK stored for it (a tap
 * opens the name, to give it up), the contests it is in, its main name and
 * the way to pick it, and the links to register a name and to the
 * marketplace.
 *
 * iOS refreshes the stored names with `syncDpnsNames` first; the Kotlin SDK
 * has no such sync, and Android stores names when an identity is refreshed
 * or the marketplace syncs.
 */
import React, { useState } from 'react';
import { Text } from 'react-native';
import {
  contestedDpnsNames,
  identityDpnsNames,
  syncDpnsNames,
} from '@dashevo/react-native-sdk';
import type { StoredDpnsName } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Button, Section, TextField } from '../../components/fields';
import { useNavigation } from '../../navigation/Navigator';
import type { ScreenProps } from '../../navigation/types';
import { useSession } from '../../session';
import { usePalette } from '../../theme';
import { Rows, creditsAsDash } from './Rows';
import { isMainName, useMainName } from './state';

export function IdentityNamesScreen({ params }: ScreenProps) {
  const palette = usePalette();
  const { push } = useNavigation();
  const { managerId, walletId, identityId: sessionIdentityId } = useSession();
  const [identityId, setIdentityId] = useState(params.identityId ?? sessionIdentityId);
  const [names, setNames] = useState<StoredDpnsName[]>();
  const [contested, setContested] = useState<string[]>();
  const mainName = useMainName(identityId);

  return (
    <>
      <Section title="Identity" note="The session's identity unless changed here.">
        <TextField
          testID="identityNames-identityId-input"
          label="identityId"
          value={identityId}
          onChangeText={setIdentityId}
        />
        <Text testID="identityNames-main-name" style={{ color: palette.text }}>
          Main name: {mainName === undefined ? 'none' : `${mainName}.dash`}
        </Text>
        <Button
          testID="identityNames-select-main-button"
          title="Select main name"
          onPress={() =>
            push('dpns-select-main-name', {
              identityId,
              names: JSON.stringify((names ?? []).map(name => name.label)),
            })
          }
        />
        <Button
          testID="identityNames-register-button"
          title="Register a name"
          onPress={() => push('dpns-register', { identityId })}
        />
        <Button
          testID="identityNames-marketplace-button"
          title="Username marketplace"
          onPress={() => push('dpns-marketplace', { identityId })}
        />
      </Section>

      <Action
        call="syncDpnsNames"
        note="Uses managerId and walletId. iOS only: Android rejects. Read the names with identityDpnsNames after it."
        run={() => syncDpnsNames(managerId, walletId, identityId)}
      />

      <Action
        call="identityDpnsNames"
        note="Uses managerId. The names the SDK stored for the identity; tap one to give it up."
        run={() => identityDpnsNames(managerId, identityId)}
        onSuccess={rows => setNames(Array.isArray(rows) ? rows : undefined)}
      >
        <Rows
          testID="identityDpnsNames"
          empty="No names stored for this identity."
          rows={names?.map(name => ({
            title: `${name.label}.${name.parentDomainName}${isMainName(name.label, mainName) ? ' (main)' : ''}`,
            detail:
              name.saleStatus === null
                ? 'no marketplace state'
                : `${name.saleStatus}, ${creditsAsDash(name.priceCredits)}`,
            onPress: () => push('dpns-name', { identityId, name: name.label }),
          }))}
        />
      </Action>

      <Action
        call="contestedDpnsNames"
        note="Uses managerId and walletId. Syncs the identity's open contests, then lists them. Contest details and votes are on the voting screens."
        run={() => contestedDpnsNames(managerId, walletId, identityId)}
        onSuccess={result => setContested(Array.isArray(result?.labels) ? result.labels : undefined)}
      >
        <Rows
          testID="contestedDpnsNames"
          empty="No open contests."
          rows={contested?.map(label => ({ title: `${label}.dash`, detail: 'contested' }))}
        />
      </Action>
    </>
  );
}
