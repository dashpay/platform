/**
 * A group's proposals, as the reference apps' pending group actions list:
 * each row opens the proposal to co-sign.
 */
import React, { useState } from 'react';
import { tokenPendingGroupActions } from '@dashevo/react-native-sdk';
import type {
  TokenGroupAction,
  TokenGroupActionStatus,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { ChoiceField, TextField } from '../../components/fields';
import { numberArg, optionalText, requiredNumberArg } from '../../inputs';
import { useNavigation } from '../../navigation/Navigator';
import type { ScreenProps } from '../../navigation/types';
import { useSession } from '../../session';
import { Rows, short } from './shared';

const STATUSES: readonly TokenGroupActionStatus[] = ['active', 'closed'];

export function TokenGroupActionsScreen({ params }: ScreenProps) {
  const { managerId, walletId } = useSession();
  const { push } = useNavigation();
  const [contractId, setContractId] = useState(params.contractId ?? '');
  const [position, setPosition] = useState(params.groupContractPosition ?? '');
  const [status, setStatus] = useState<TokenGroupActionStatus>('active');
  const [startAt, setStartAt] = useState('');
  const [limit, setLimit] = useState('');
  const [actions, setActions] = useState<TokenGroupAction[]>([]);

  return (
    <>
      <Action
        call="tokenPendingGroupActions"
        note="Uses managerId and walletId. Tap a proposal to co-sign it."
        run={() =>
          tokenPendingGroupActions(managerId, walletId, {
            contractId,
            groupContractPosition: requiredNumberArg(position),
            status,
            startAtActionId: optionalText(startAt),
            limit: numberArg(limit),
          })
        }
        onSuccess={rows => setActions(Array.isArray(rows) ? rows : [])}
      >
        <TextField
          testID="tokenPendingGroupActions-contractId-input"
          label="contractId (hex)"
          value={contractId}
          onChangeText={setContractId}
        />
        <TextField
          testID="tokenPendingGroupActions-groupContractPosition-input"
          label="groupContractPosition"
          value={position}
          onChangeText={setPosition}
        />
        <ChoiceField
          testID="tokenPendingGroupActions-status"
          label="status"
          options={STATUSES}
          value={status}
          onChange={setStatus}
        />
        <TextField
          testID="tokenPendingGroupActions-startAtActionId-input"
          label="startAtActionId (empty: the first page)"
          value={startAt}
          onChangeText={setStartAt}
        />
        <TextField
          testID="tokenPendingGroupActions-limit-input"
          label="limit (empty: the SDKs' default)"
          value={limit}
          onChangeText={setLimit}
        />
      </Action>
      <Rows
        testID="tokenPendingGroupActions-list"
        title={`Proposals (${actions.length})`}
        rows={actions.map(action => ({
          key: action.actionId,
          title: `${action.type}${action.closed ? ' (closed)' : ''}`,
          subtitle: `${short(action.actionId)} by ${short(action.proposer)}`,
          onPress: () =>
            push('token-cosign', {
              action: JSON.stringify(action),
              contractId,
              groupContractPosition: position,
              status,
            }),
        }))}
      />
    </>
  );
}
