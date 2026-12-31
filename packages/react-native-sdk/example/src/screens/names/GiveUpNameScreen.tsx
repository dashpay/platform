/**
 * Give up one of an identity's names, as the reference apps' Give Up Name
 * screens do: read how the network allows it (delete, tombstone, both or
 * neither), then delete or tombstone it. Neither can be undone. Once the
 * choices are read, only the methods they allow are offered, and a give-up
 * they rule out is refused without calling the SDK.
 *
 * After a confirmed give-up the identity's main-name pick is cleared when it
 * names this name, by the SDKs' rule (`dpnsGiveUpClearsMainName`, Rust's
 * `give_up_clears_main_dpns_name`), asked before or after giving up, as
 * KotlinExampleApp asks it for its notice.
 */
import React, { useState } from 'react';
import { Text } from 'react-native';
import {
  dpnsGiveUpClearsMainName,
  dpnsNameGiveUpChoices,
  giveUpDpnsName,
  giveUpDpnsNameWithWaitResult,
} from '@dashevo/react-native-sdk';
import type { DpnsNameGiveUpChoices, DpnsNameGiveUpMethod } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { ChoiceField, Section, TextField } from '../../components/fields';
import type { ScreenProps } from '../../navigation/types';
import { useSession } from '../../session';
import { usePalette } from '../../theme';
import { setMainName, useMainName } from './state';
import { IdText } from '../../components/identified';

const METHODS: readonly DpnsNameGiveUpMethod[] = ['delete', 'tombstone'];

/** The methods `choices` allow; both until the choices are read. */
function allowedMethods(choices: DpnsNameGiveUpChoices | undefined): readonly DpnsNameGiveUpMethod[] {
  if (choices === undefined) {
    return METHODS;
  }
  return METHODS.filter(method => (method === 'delete' ? choices.canDelete : choices.canTombstone));
}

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
  // What the SDK answered, and for which main name: a later pick needs asking again.
  const [sdkAnswer, setSdkAnswer] = useState<{ mainName: string | undefined; clears: boolean }>();
  const [givenUp, setGivenUp] = useState(false);
  const mainName = useMainName(ownerIdentityId);
  const methods = allowedMethods(choices);
  const clearsMain = sdkAnswer !== undefined && sdkAnswer.mainName === mainName && sdkAnswer.clears;

  /** Refuses, before anything is signed, a method the choices read do not allow. */
  const refuseUnacceptedMethod = () => {
    if (!methods.includes(method)) {
      throw new Error(
        methods.length === 0
          ? 'the network accepts no way to give up this name'
          : `the network does not accept ${method} for this name`,
      );
    }
  };

  const markGivenUp = () => {
    setGivenUp(true);
    if (clearsMain) {
      setMainName(ownerIdentityId, undefined);
    }
  };

  return (
    <>
      <Section title="Name" note="The owner is the session's identity unless changed here.">
        <TextField
          testID="giveUpName-ownerIdentityId-input"
          label="ownerIdentityId"
          value={ownerIdentityId}
          onChangeText={text => {
            setOwnerIdentityId(text);
            setChoices(undefined);
            setSdkAnswer(undefined);
            setGivenUp(false);
          }}
        />
        <TextField
          testID="giveUpName-name-input"
          label="name"
          value={name}
          onChangeText={text => {
            setName(text);
            setChoices(undefined);
            setSdkAnswer(undefined);
            setGivenUp(false);
          }}
        />
        {clearsMain ? (
          <IdText testID="giveUpName-main-name-notice" style={{ color: palette.muted }}>
            This is your main name. After you give it up, it is no longer shown as your main name.
          </IdText>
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
          <IdText testID="giveUpName-choices" style={{ color: palette.text }}>
            {choicesText(choices)}
          </IdText>
        )}
      </Action>

      <Action
        call="dpnsGiveUpClearsMainName"
        note="Uses managerId and the main name picked for the owner."
        run={() => dpnsGiveUpClearsMainName(managerId, mainName ?? null, name)}
        onSuccess={clears => {
          setSdkAnswer({ mainName, clears: clears === true });
          // Asked after the give-up: the pick names a name already given up.
          if (clears === true && givenUp) {
            setMainName(ownerIdentityId, undefined);
          }
        }}
      />

      <Action
        call="giveUpDpnsName"
        note="Uses managerId and walletId; signs with the owner's key. Cannot be undone. Once the choices are read, a method they do not allow is refused here. A rejection with delivery maybeSent may still take effect: do not send it again; a marketplace sync later finds names that left."
        run={() => {
          refuseUnacceptedMethod();
          return giveUpDpnsName(managerId, walletId, { ownerIdentityId, name, expectedDocumentId, method });
        }}
        onSuccess={markGivenUp}
      >
        <TextField
          testID="giveUpDpnsName-expectedDocumentId-input"
          label="expectedDocumentId"
          value={expectedDocumentId}
          onChangeText={setExpectedDocumentId}
        />
        {methods.length === 0 ? (
          <IdText testID="giveUpDpnsName-no-method" style={{ color: palette.muted }}>
            The network accepts no way to give up this name.
          </IdText>
        ) : (
          <>
            <ChoiceField
              testID="giveUpDpnsName-method"
              label="method"
              options={methods}
              value={method}
              onChange={setMethod}
            />
            <Text style={{ color: palette.muted }}>
              {method === 'delete'
                ? `${name}.dash becomes free and anybody can register it, including someone else.`
                : `Permanent: nobody can ever register ${name}.dash again, you included.`}
            </Text>
          </>
        )}
        {givenUp ? (
          <IdText testID="giveUpName-done" style={{ color: palette.ok }}>
            Given up. The name leaves the identity's stored names when the SDK next refreshes them.
          </IdText>
        ) : null}
      </Action>

      <Action
        call="giveUpDpnsNameWithWaitResult"
        note="The same give-up with the fields above, returning what was given up with the evidence of its wait (one step, dpns_name_delete or dpns_name_tombstone by method). It is a give-up of its own and cannot be undone: press one of the two."
        run={() => {
          refuseUnacceptedMethod();
          return giveUpDpnsNameWithWaitResult(managerId, walletId, { ownerIdentityId, name, expectedDocumentId, method });
        }}
        onSuccess={markGivenUp}
      />
    </>
  );
}
