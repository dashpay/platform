/**
 * The identity token sync: the loop that reads the watched tokens' balances
 * of every registered identity and stores them, its registry, and (iOS) its
 * cached rows. The reference apps register the identity on screen with the
 * token ids of the stored tokens; here the ids are typed (comma-separated
 * hex, as `calculateTokenId` gives them).
 */
import React, { useState } from 'react';
import {
  allIdentityTokenSyncRows,
  identityTokenSyncState,
  isIdentityTokenSyncing,
  isIdentityTokenSyncRunning,
  lastIdentityTokenSyncUnixSeconds,
  registerIdentityForTokenSync,
  setIdentityTokenSyncInterval,
  startIdentityTokenSync,
  stopIdentityTokenSync,
  syncIdentityTokensNow,
  unregisterIdentityForTokenSync,
  updateWatchedTokensForTokenSync,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { TextField } from '../../components/fields';
import { useSession } from '../../session';

/** Comma-separated ids; empty text is the empty list. */
function idList(text: string): string[] {
  return text.trim() === '' ? [] : text.split(',').map(part => part.trim());
}

export function TokenSyncScreen() {
  const { managerId, identityId } = useSession();
  const [seconds, setSeconds] = useState('');
  const [registerIds, setRegisterIds] = useState('');
  const [watchedIds, setWatchedIds] = useState('');

  return (
    <>
      <Action
        call="startIdentityTokenSync"
        note="Uses managerId."
        run={() => startIdentityTokenSync(managerId)}
      />
      <Action
        call="stopIdentityTokenSync"
        note="Uses managerId."
        run={() => stopIdentityTokenSync(managerId)}
      />
      <Action
        call="isIdentityTokenSyncRunning"
        note="Uses managerId."
        run={() => isIdentityTokenSyncRunning(managerId)}
      />
      <Action
        call="isIdentityTokenSyncing"
        note="Uses managerId. iOS only."
        run={() => isIdentityTokenSyncing(managerId)}
      />
      <Action
        call="setIdentityTokenSyncInterval"
        note="Uses managerId. iOS only."
        run={() => setIdentityTokenSyncInterval(managerId, seconds)}
      >
        <TextField
          testID="setIdentityTokenSyncInterval-seconds-input"
          label="seconds (decimal)"
          value={seconds}
          onChangeText={setSeconds}
        />
      </Action>
      <Action
        call="syncIdentityTokensNow"
        note="Uses managerId. Waits for one pass over every registered identity."
        run={() => syncIdentityTokensNow(managerId)}
      />
      <Action
        call="registerIdentityForTokenSync"
        note="Uses managerId and identityId. An empty list stops the identity's watches."
        run={() =>
          registerIdentityForTokenSync(
            managerId,
            identityId,
            idList(registerIds),
          )
        }
      >
        <TextField
          testID="registerIdentityForTokenSync-tokenIds-input"
          label="tokenIds (comma-separated hex)"
          value={registerIds}
          onChangeText={setRegisterIds}
        />
      </Action>
      <Action
        call="unregisterIdentityForTokenSync"
        note="Uses managerId and identityId. iOS only."
        run={() => unregisterIdentityForTokenSync(managerId, identityId)}
      />
      <Action
        call="updateWatchedTokensForTokenSync"
        note="Uses managerId and identityId. iOS only."
        run={() =>
          updateWatchedTokensForTokenSync(
            managerId,
            identityId,
            idList(watchedIds),
          )
        }
      >
        <TextField
          testID="updateWatchedTokensForTokenSync-tokenIds-input"
          label="tokenIds (comma-separated hex)"
          value={watchedIds}
          onChangeText={setWatchedIds}
        />
      </Action>
      <Action
        call="lastIdentityTokenSyncUnixSeconds"
        note="Uses managerId and identityId. iOS only."
        run={() => lastIdentityTokenSyncUnixSeconds(managerId, identityId)}
      />
      <Action
        call="identityTokenSyncState"
        note="Uses managerId and identityId. iOS only."
        run={() => identityTokenSyncState(managerId, identityId)}
      />
      <Action
        call="allIdentityTokenSyncRows"
        note="Uses managerId. iOS only."
        run={() => allIdentityTokenSyncRows(managerId)}
      />
    </>
  );
}
