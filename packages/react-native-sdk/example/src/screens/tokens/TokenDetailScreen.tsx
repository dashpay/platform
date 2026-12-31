/**
 * One stored token (pushed from the Tokens list with its row as the `token`
 * param): its details, the actions it offers (the reference apps' action
 * permissions, read from the row's rules and paused flag), each opening its
 * form, and the token's stored history rows.
 */
import React, { useState } from 'react';
import { storedTokenHistoryEvents } from '@dashevo/react-native-sdk';
import type {
  StoredToken,
  StoredTokenHistoryEvent,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { TextField } from '../../components/fields';
import { useNavigation } from '../../navigation/Navigator';
import type { ScreenProps } from '../../navigation/types';
import { useSession } from '../../session';
import { jsonParam, Rows, short } from './shared';
import type { RowItem } from './shared';

/** Whether an action is offered: allowed, or why not. */
type Permission = { allowed: true } | { allowed: false; reason: string };

const ALLOWED: Permission = { allowed: true };

function rule(has: boolean, token: StoredToken, what: string): Permission {
  if (!has) {
    return { allowed: false, reason: `the token has no ${what} rule` };
  }
  return token.isPaused
    ? { allowed: false, reason: 'the token is paused' }
    : ALLOWED;
}

/**
 * The actions of a token and whether its stored rules allow them. Platform
 * decides; this only says which forms make sense to open, as the reference
 * apps' permission lists do. Who the rule names is not checked here.
 */
export function tokenPermissions(
  token: StoredToken,
): { action: string; screen: string; permission: Permission }[] {
  return [
    {
      action: 'transfer',
      screen: 'token-actions',
      permission: token.isPaused
        ? { allowed: false, reason: 'the token is paused' }
        : ALLOWED,
    },
    {
      action: 'mint',
      screen: 'token-actions',
      permission: rule(token.canManuallyMint, token, 'manual minting'),
    },
    {
      action: 'burn',
      screen: 'token-actions',
      permission: rule(token.canManuallyBurn, token, 'manual burning'),
    },
    {
      action: 'freeze',
      screen: 'token-actions',
      permission: rule(token.canFreeze, token, 'freeze'),
    },
    {
      action: 'unfreeze',
      screen: 'token-actions',
      permission: rule(token.canUnfreeze, token, 'unfreeze'),
    },
    {
      action: 'destroyFrozenFunds',
      screen: 'token-actions',
      permission: rule(
        token.canDestroyFrozenFunds,
        token,
        'destroy frozen funds',
      ),
    },
    {
      action: token.isPaused ? 'resume' : 'pause',
      screen: 'token-actions',
      permission: token.hasEmergencyActions
        ? ALLOWED
        : { allowed: false, reason: 'the token has no emergency action rule' },
    },
    {
      action: 'claim',
      screen: 'token-actions',
      permission: rule(token.hasDistribution, token, 'distribution'),
    },
    { action: 'setPrice', screen: 'token-actions', permission: ALLOWED },
    { action: 'purchase', screen: 'token-actions', permission: ALLOWED },
    {
      action: 'updateMaxSupply',
      screen: 'token-config',
      permission: token.canChangeMaxSupply
        ? ALLOWED
        : { allowed: false, reason: 'the token has no max supply rule' },
    },
    {
      action: 'updateConventions',
      screen: 'token-config',
      permission: token.canChangeConventions
        ? ALLOWED
        : { allowed: false, reason: 'the token has no conventions rule' },
    },
    {
      action: 'updateTradeMode',
      screen: 'token-config',
      permission: token.canChangeTradeMode
        ? ALLOWED
        : { allowed: false, reason: 'the token has no trade mode rule' },
    },
  ];
}

export function TokenDetailScreen({ params }: ScreenProps) {
  const { managerId } = useSession();
  const { push } = useNavigation();
  const token = jsonParam<StoredToken>(params.token);
  const [rowId, setRowId] = useState(token?.rowId ?? '');
  const [events, setEvents] = useState<StoredTokenHistoryEvent[]>([]);

  const target = token === undefined
    ? {}
    : { contractId: token.contractId, tokenPosition: String(token.position), tokenRowId: token.rowId };

  const actionRows: RowItem[] = token === undefined
    ? []
    : tokenPermissions(token).map(({ action, screen, permission }) => ({
      key: action,
      title: action,
      subtitle: permission.allowed ? 'allowed' : `not offered: ${permission.reason}`,
      onPress: permission.allowed
        ? () => push(screen, { ...target, action })
        : undefined,
    }));

  const linkRows: RowItem[] = token === undefined
    ? []
    : [
      {
        key: 'group-actions',
        title: 'Pending group actions',
        subtitle: `group ${token.mainControlGroupPosition ?? 'position to type'}`,
        onPress: () =>
          push('token-group-actions', {
            contractId: token.contractId,
            groupContractPosition:
              token.mainControlGroupPosition === null
                ? undefined
                : String(token.mainControlGroupPosition),
          }),
      },
    ];

  const detailRows: RowItem[] = token === undefined
    ? []
    : [
      ['contract', token.contractId],
      ['position', String(token.position)],
      ['description', token.description ?? '(none)'],
      ['decimals', String(token.decimals)],
      ['base supply', token.baseSupply],
      ['max supply', token.maxSupply ?? '(no cap)'],
      ['paused', String(token.isPaused)],
      ['trade mode', token.tradeMode],
      ['main control group', token.mainControlGroupPosition === null ? '(none)' : String(token.mainControlGroupPosition)],
      ['row id', token.rowId],
    ].map(([title, value]) => ({ key: title, title, subtitle: value }));

  return (
    <>
      <Rows
        testID="tokenDetail-fields"
        title={token === undefined ? 'No token' : token.name}
        empty="Open a token from Tokens to see it here."
        rows={detailRows}
      />
      <Rows testID="tokenDetail-actions" title="Actions" rows={actionRows} />
      <Rows testID="tokenDetail-links" title="Group" rows={linkRows} />

      <Action
        call="storedTokenHistoryEvents"
        note="Uses managerId. The SDK's stored history rows of the token row."
        run={() => storedTokenHistoryEvents(managerId, rowId)}
        onSuccess={rows => setEvents(Array.isArray(rows) ? rows : [])}
      >
        <TextField
          testID="storedTokenHistoryEvents-tokenRowId-input"
          label="tokenRowId (hex)"
          value={rowId}
          onChangeText={setRowId}
        />
      </Action>
      <Rows
        testID="storedTokenHistoryEvents-list"
        title="Stored history"
        rows={events.map(event => ({
          key: event.id,
          title: `${event.eventType} ${event.amount ?? ''}`,
          subtitle: `by ${short(event.performedByIdentity)} at ${event.eventTimestampMs}`,
        }))}
      />
    </>
  );
}
