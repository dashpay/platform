/**
 * Platform queries > System & utility (the reference apps' "System &
 * Utility" category): the Platform status, total credits, quorums,
 * prefunded balances and one node's word on a transition. The proved
 * transition status is on the Transition status checker.
 */
import React, { useState } from 'react';
import {
  getCurrentQuorumsInfo,
  getPrefundedSpecializedBalance,
  getRecentStateTransitionStatus,
  getStatus,
  getTotalCreditsInPlatform,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { TextField } from '../../components/fields';
import { useSession } from '../../session';

/** What the transition status reads say before anything is sent, as the reference apps do. */
export const TRANSITION_STATUS_PRIVACY =
  "Public transitions only: the hash goes to the app's nodes, which links you to that transition in front of them. Do not ask about shielded or private document transitions.";

export function SystemQueriesScreen() {
  const { managerId } = useSession();
  const [balanceId, setBalanceId] = useState(
    'AzaU7zqCT7X1kxh8yWxkT9PxAgNqWDu4Gz13emwcRyAT',
  );
  const [transitionHash, setTransitionHash] = useState('');

  return (
    <>
      <Action
        call="getStatus"
        note="The newest epoch's protocol version and first block heights, read with proofs."
        run={() => getStatus(managerId)}
      />
      <Action
        call="getTotalCreditsInPlatform"
        note="Credits in Platform, as a decimal string."
        run={() => getTotalCreditsInPlatform(managerId)}
      />
      <Action
        call="getCurrentQuorumsInfo"
        note="The validator quorums Platform uses now."
        run={() => getCurrentQuorumsInfo(managerId)}
      />
      <Action
        call="getPrefundedSpecializedBalance"
        note="The balance of a prefunded specialized account."
        run={() => getPrefundedSpecializedBalance(managerId, balanceId)}
      >
        <TextField
          testID="getPrefundedSpecializedBalance-id-input"
          label="id (base58)"
          value={balanceId}
          onChangeText={setBalanceId}
        />
      </Action>
      <Action
        call="getRecentStateTransitionStatus"
        note={`What one node says of a transition, unproved: committed, pending or unknown. ${TRANSITION_STATUS_PRIVACY}`}
        run={() => getRecentStateTransitionStatus(managerId, transitionHash)}
      >
        <TextField
          testID="getRecentStateTransitionStatus-transitionHash-input"
          label="transitionHash (64 hex characters)"
          value={transitionHash}
          onChangeText={setTransitionHash}
        />
      </Action>
    </>
  );
}
