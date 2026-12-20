/**
 * Give up one of an identity's names, as the reference apps' Give Up Name
 * screens do: read how the network allows it (delete, tombstone, both or
 * neither), then delete or tombstone it. Neither can be undone.
 *
 * After a confirmed give-up the identity's main-name pick is cleared when it
 * names this name: on Android by the Kotlin SDK's rule
 * (`dpnsGiveUpClearsMainName`, pressed before giving up, as KotlinExampleApp
 * asks it for its notice), on iOS by SwiftExampleApp's own comparison
 * (`state.ts`), as the Swift SDK has no such rule.
 */
import React, { useState } from 'react';
import { Platform, Text } from 'react-native';
import {
  dpnsGiveUpClearsMainName,
  dpnsNameGiveUpChoices,
  giveUpDpnsName,
} from '@dashevo/react-native-sdk';
import type { DpnsNameGiveUpChoices, DpnsNameGiveUpMethod } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { ChoiceField, Section, TextField } from '../../components/fields';
import type { ScreenProps } from '../../navigation/types';
import { useSession } from '../../session';
import { usePalette } from '../../theme';
import { isMainName, setMainName, useMainName } from './state';

const METHODS: readonly DpnsNameGiveUpMethod[] = ['delete', 'tombstone'];

function choicesText(choices: DpnsNameGiveUpChoices): string {
  if (choices.canDelete && choices.canTombstone) {
    return 'The name can be deleted (anybody can register it again) or tombstoned (nobody can, ever).';
  }
  if (choices.canTombstone) {
    return 'The network accepts only a tombstone for this name: it can not be deleted. Nobody can register it again.';
  }
  if (choices.canDelete) {
    return 'The name can be deleted: it becomes free and anybody can register it, including someone else.';
  }
  return 'The network accepts no way to give up this name.';
}

export function GiveUpNameScreen({ params }: ScreenProps) {
  const palette = usePalette();
  const { managerId, walletId, identityId: sessionIdentityId } = useSession();
  const [ownerIdentityId, setOwnerIdentityId] = useState(params.identityId ?? sessionIdentityId);
  const [name, setName] = useState(params.name ?? '');
  const [expectedDocumentId, setExpectedDocumentId] = useState('');
  const [method, setMethod] = useState<DpnsNameGiveUpMethod>('delete');
  const [choices, setChoices] = useState<DpnsNameGiveUpChoices>();
  const [sdkClearsMain, setSdkClearsMain] = useState<boolean>();
  const [givenUp, setGivenUp] = useState(false);
  const mainName = useMainName(ownerIdentityId);
  // Android asks the Kotlin SDK; iOS compares as SwiftExampleApp does.
  const clearsMain = Platform.OS === 'android' ? sdkClearsMain === true : isMainName(name, mainName);

  return (
    <>
      <Section title="Name" note="The owner is the session's identity unless changed here.">
        <TextField
          testID="giveUpName-ownerIdentityId-input"
          label="ownerIdentityId"
          value={ownerIdentityId}
          onChangeText={setOwnerIdentityId}
        />
        <TextField
          testID="giveUpName-name-input"
          label="name"
          value={name}
          onChangeText={text => {
            setName(text);
            setChoices(undefined);
            setSdkClearsMain(undefined);
            setGivenUp(false);
          }}
        />
        {clearsMain ? (
          <Text testID="giveUpName-main-name-notice" style={{ color: palette.muted }}>
            This is your main name. After you give it up, it is no longer shown as your main name.
          </Text>
        ) : null}
      </Section>

      <Action
        call="dpnsNameGiveUpChoices"
        note="Uses managerId and walletId. Fills expectedDocumentId and the method below."
        run={() => dpnsNameGiveUpChoices(managerId, walletId, ownerIdentityId, name)}
        onSuccess={result => {
          if (result?.documentId === undefined) {
            return;
          }
          setChoices(result);
          setExpectedDocumentId(result.documentId);
          setMethod(result.canDelete ? 'delete' : 'tombstone');
        }}
      >
        {choices === undefined ? null : (
          <Text testID="giveUpName-choices" style={{ color: palette.text }}>
            {choicesText(choices)}
          </Text>
        )}
      </Action>

      <Action
        call="dpnsGiveUpClearsMainName"
        note="Uses managerId and the main name picked for the owner. Android only: iOS rejects, and compares the names itself."
        run={() => dpnsGiveUpClearsMainName(managerId, mainName ?? null, name)}
        onSuccess={clears => setSdkClearsMain(clears === true)}
      />

      <Action
        call="giveUpDpnsName"
        note="Uses managerId and walletId; signs with the owner's key. Cannot be undone. A rejection with delivery maybeSent may still take effect: do not send it again; a marketplace sync later finds names that left."
        run={() => giveUpDpnsName(managerId, walletId, { ownerIdentityId, name, expectedDocumentId, method })}
        onSuccess={() => {
          setGivenUp(true);
          if (clearsMain) {
            setMainName(ownerIdentityId, undefined);
          }
        }}
      >
        <TextField
          testID="giveUpDpnsName-expectedDocumentId-input"
          label="expectedDocumentId"
          value={expectedDocumentId}
          onChangeText={setExpectedDocumentId}
        />
        <ChoiceField
          testID="giveUpDpnsName-method"
          label="method"
          options={METHODS}
          value={method}
          onChange={setMethod}
        />
        <Text style={{ color: palette.muted }}>
          {method === 'delete'
            ? `${name}.dash becomes free and anybody can register it, including someone else.`
            : `Permanent: nobody can ever register ${name}.dash again, you included.`}
        </Text>
        {givenUp ? (
          <Text testID="giveUpName-done" style={{ color: palette.ok }}>
            Given up. The name leaves the identity's stored names when the SDK next refreshes them.
          </Text>
        ) : null}
      </Action>
    </>
  );
}
