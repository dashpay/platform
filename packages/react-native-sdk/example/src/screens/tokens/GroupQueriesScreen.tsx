/**
 * The group queries of the reference apps' query lists (Settings > Platform
 * queries). The `get...` calls resolve with the SDK's JSON as text, shown as
 * it came; `getContractGroupInfo` with its typed shape.
 */
import React, { useState } from 'react';
import {
  getContractGroupInfo,
  getGroupActions,
  getGroupActionSigners,
  getGroupInfo,
  getGroupInfos,
} from '@dashevo/react-native-sdk';
import type { TokenGroupActionStatus } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { ChoiceField, Section, TextField } from '../../components/fields';
import { numberArg, optionalText, requiredNumberArg } from '../../inputs';
import { useSession } from '../../session';

const STATUSES: readonly TokenGroupActionStatus[] = ['active', 'closed'];

export function GroupQueriesScreen() {
  const { managerId } = useSession();
  const [contractId, setContractId] = useState('');
  const [position, setPosition] = useState('');
  const [status, setStatus] = useState<TokenGroupActionStatus>('active');
  const [startAt, setStartAt] = useState('');
  // Both SDKs always include the start; `false` shows the bridge's refusal.
  const [included, setIncluded] = useState<'true' | 'false'>('true');
  const [count, setCount] = useState('');
  const [actionId, setActionId] = useState('');
  const [groupId, setGroupId] = useState('');

  return (
    <>
      <Section
        title="Shared fields"
        note="Uses managerId."
        testID="groupQueries-section"
      >
        <TextField
          testID="groupQueries-contractId-input"
          label="contractId (hex)"
          value={contractId}
          onChangeText={setContractId}
        />
        <TextField
          testID="groupQueries-groupContractPosition-input"
          label="groupContractPosition"
          value={position}
          onChangeText={setPosition}
        />
        <ChoiceField
          testID="groupQueries-status"
          label="status"
          options={STATUSES}
          value={status}
          onChange={setStatus}
        />
        <TextField
          testID="groupQueries-count-input"
          label="count (empty: each SDK's default)"
          value={count}
          onChangeText={setCount}
        />
        <ChoiceField
          testID="groupQueries-startIncluded"
          label="start included (false: refused, the SDKs always include it)"
          options={['true', 'false'] as const}
          value={included}
          onChange={setIncluded}
        />
      </Section>

      <Action
        call="getGroupInfo"
        run={() => getGroupInfo(managerId, contractId, requiredNumberArg(position))}
      />
      <Action
        call="getGroupInfos"
        note="iOS only, and the Swift SDK answers [] today. Starts at the position above when one is typed."
        run={() =>
          getGroupInfos(managerId, {
            contractId,
            startAtGroupContractPosition: numberArg(position),
            startGroupContractPositionIncluded: included === 'true',
            count: numberArg(count),
          })
        }
      />
      <Action
        call="getGroupActions"
        run={() =>
          getGroupActions(managerId, {
            contractId,
            groupContractPosition: requiredNumberArg(position),
            status,
            startActionId: optionalText(startAt),
            startActionIdIncluded: included === 'true',
            count: numberArg(count),
          })
        }
      >
        <TextField
          testID="getGroupActions-startActionId-input"
          label="startActionId (hex; empty: left out)"
          value={startAt}
          onChangeText={setStartAt}
        />
      </Action>
      <Action
        call="getGroupActionSigners"
        run={() =>
          getGroupActionSigners(managerId, {
            contractId,
            groupContractPosition: requiredNumberArg(position),
            status,
            actionId,
          })
        }
      >
        <TextField
          testID="getGroupActionSigners-actionId-input"
          label="actionId (hex)"
          value={actionId}
          onChangeText={setActionId}
        />
      </Action>
      <Action
        call="getContractGroupInfo"
        note="A contract group (owner, admins), not a token group."
        run={() => getContractGroupInfo(managerId, groupId)}
      >
        <TextField
          testID="getContractGroupInfo-contractGroupId-input"
          label="contractGroupId (hex)"
          value={groupId}
          onChangeText={setGroupId}
        />
      </Action>
    </>
  );
}
