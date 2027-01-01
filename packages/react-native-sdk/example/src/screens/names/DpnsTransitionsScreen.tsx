/**
 * The DPNS state transition as a raw call, under Settings > State
 * transitions: `registerDpnsName` (and its `...WithWaitResult` form) with
 * whatever is typed, as every `Action` of this app makes its call. Nothing
 * is checked first, so registering a name that is taken or invalid still
 * pays for its preorder. The guarded flow of the reference apps (check, fund
 * to join, then register) is Identities > Names > Register name.
 */
import React, { useState } from 'react';
import { registerDpnsName, registerDpnsNameWithWaitResult } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { TextField } from '../../components/fields';
import { optionalText } from '../../inputs';
import type { ScreenProps } from '../../navigation/types';
import { useSession } from '../../session';

export function DpnsTransitionsScreen({ params }: ScreenProps) {
  const { managerId, walletId, identityId: sessionIdentityId } = useSession();
  const [identityId, setIdentityId] = useState(params.identityId ?? sessionIdentityId);
  const [name, setName] = useState(params.name ?? '');
  const [maxContestFund, setMaxContestFund] = useState('');

  return (
    <>
      <Action
        call="registerDpnsName"
        note="Uses managerId and walletId; signs with the identity's key. Raw call: no availability check first, so a taken or invalid name still pays for its preorder. Empty maxContestFund: the SDK states the current fund; the module refuses 0."
        run={() => registerDpnsName(managerId, walletId, identityId, name, optionalText(maxContestFund))}
      >
        <TextField
          testID="registerDpnsName-identityId-input"
          label="identityId"
          value={identityId}
          onChangeText={setIdentityId}
        />
        <TextField testID="registerDpnsName-name-input" label="name" value={name} onChangeText={setName} />
        <TextField
          testID="registerDpnsName-maxContestFund-input"
          label="maxContestFund (credits; empty: the SDK states the current fund)"
          value={maxContestFund}
          onChangeText={setMaxContestFund}
        />
      </Action>

      <Action
        call="registerDpnsNameWithWaitResult"
        note="The same raw registration with the fields above, returning the full name with the evidence of its waits: up to three steps in the order they were sent (dpns_expiring_preorder_delete only when one was deleted, dpns_preorder, dpns_domain). It is a registration of its own and pays again: press one of the two."
        run={() => registerDpnsNameWithWaitResult(managerId, walletId, identityId, name, optionalText(maxContestFund))}
      />
    </>
  );
}
