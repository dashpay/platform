/**
 * One group proposal, as the reference apps' co-sign screens: what it
 * proposes, who signed it with how much power, and how to sign it. A
 * configuration change is signed here (`tokenCoSignConfigUpdate`). Any
 * other action opens its form with the proposal's values and the
 * `signExisting` group action filled in, as the reference apps call the same
 * action in sign-existing mode.
 */
import React, { useState } from 'react';
import {
  tokenCoSignConfigUpdate,
  tokenCoSignConfigUpdateWithWaitResult,
  tokenGroupActionSigners,
} from '@dashevo/react-native-sdk';
import type {
  TokenGroupAction,
  TokenGroupActionSigner,
  TokenGroupActionStatus,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { TextField } from '../../components/fields';
import { jsonArg, optionalText, requiredNumberArg } from '../../inputs';
import { useNavigation } from '../../navigation/Navigator';
import type { ScreenParams, ScreenProps } from '../../navigation/types';
import { useSession } from '../../session';
import { jsonParam, Rows, short } from './shared';
import type { RowItem } from './shared';

/** The proposal's values as the action form's params, for `signExisting`. */
export function signParams(
  action: TokenGroupAction,
  contractId: string,
  groupPosition: string,
): ScreenParams {
  const { params } = action;
  return {
    action: action.type,
    contractId,
    tokenPosition: String(action.tokenContractPosition),
    groupKind: 'signExisting',
    groupPosition,
    actionId: action.actionId,
    publicNote: params.publicNote ?? undefined,
    mintAmount: action.type === 'mint' ? params.amount : undefined,
    mintRecipientId: action.type === 'mint' ? params.recipient : undefined,
    burnAmount: action.type === 'burn' ? params.amount : undefined,
    frozenIdentityId: params.target,
    pricePerToken:
      action.type === 'setPrice' ? params.pricePerToken ?? '0' : undefined,
  };
}

export function TokenCoSignScreen({ params }: ScreenProps) {
  const { managerId, walletId, identityId } = useSession();
  const { push } = useNavigation();
  const action = jsonParam<TokenGroupAction>(params.action);
  const status = (params.status as TokenGroupActionStatus | undefined) ?? 'active';
  const [contractId, setContractId] = useState(params.contractId ?? '');
  const [position, setPosition] = useState(params.groupContractPosition ?? '');
  const [actionId, setActionId] = useState(action?.actionId ?? '');
  const [signers, setSigners] = useState<TokenGroupActionSigner[] | null>(null);
  const [change, setChange] = useState(
    action?.params.proposedChange === undefined || action.params.proposedChange === null
      ? ''
      : JSON.stringify(action.params.proposedChange),
  );
  const [publicNote, setPublicNote] = useState('');
  const [tokenPosition, setTokenPosition] = useState(
    action === undefined ? '' : String(action.tokenContractPosition),
  );

  const detailRows: RowItem[] = action === undefined
    ? []
    : [
      { key: 'type', title: 'type', subtitle: action.type },
      { key: 'proposer', title: 'proposer', subtitle: action.proposer },
      ...Object.entries(action.params).map(([key, value]) => ({
        key,
        title: key,
        subtitle: typeof value === 'string' ? value : JSON.stringify(value),
      })),
    ];
  const signRows: RowItem[] = action === undefined || action.type === 'configUpdate'
    ? []
    : [{
      key: 'sign',
      title: `Sign: open ${action.type} with this proposal`,
      subtitle: 'signExisting at this group and action id',
      onPress: () => push('token-actions', signParams(action, contractId, position)),
    }];
  const power = signers?.reduce((sum, signer) => sum + signer.power, 0);

  return (
    <>
      <Rows
        testID="coSign-details"
        title={action === undefined ? 'No proposal' : `Proposal ${short(action.actionId)}`}
        empty="Open a proposal from Pending group actions to see it here."
        rows={detailRows}
      />

      <Action
        call="tokenGroupActionSigners"
        note="Uses managerId and walletId."
        run={() =>
          tokenGroupActionSigners(managerId, walletId, {
            contractId,
            groupContractPosition: requiredNumberArg(position),
            status,
            actionId,
          })
        }
        onSuccess={rows => setSigners(Array.isArray(rows) ? rows : [])}
      >
        <TextField
          testID="tokenGroupActionSigners-contractId-input"
          label="contractId (hex)"
          value={contractId}
          onChangeText={setContractId}
        />
        <TextField
          testID="tokenGroupActionSigners-groupContractPosition-input"
          label="groupContractPosition"
          value={position}
          onChangeText={setPosition}
        />
        <TextField
          testID="tokenGroupActionSigners-actionId-input"
          label="actionId (hex)"
          value={actionId}
          onChangeText={setActionId}
        />
      </Action>
      <Rows
        testID="tokenGroupActionSigners-list"
        title={power === undefined ? 'Signers' : `Signers (total power ${power})`}
        rows={(signers ?? []).map(signer => ({
          key: signer.identityId,
          title: `power ${signer.power}${signer.identityId === identityId ? ' (you)' : ''}`,
          subtitle: signer.identityId,
        }))}
      />

      <Rows testID="coSign-sign" title="Sign" rows={signRows} />

      <Action
        call="tokenCoSignConfigUpdate"
        note="Signs a proposed configuration change as a member who did not propose it."
        run={() =>
          tokenCoSignConfigUpdate(managerId, walletId, {
            identityId,
            contractId,
            tokenPosition: requiredNumberArg(tokenPosition),
            proposedChange: jsonArg(change) as { ffiTag: number; payloadJson: string },
            publicNote: optionalText(publicNote),
            groupPosition: requiredNumberArg(position),
            actionId,
          })
        }
      >
        <TextField
          testID="tokenCoSignConfigUpdate-tokenPosition-input"
          label="tokenPosition"
          value={tokenPosition}
          onChangeText={setTokenPosition}
        />
        <TextField
          testID="tokenCoSignConfigUpdate-proposedChange-input"
          label="proposedChange (JSON, as the proposal returned it)"
          value={change}
          onChangeText={setChange}
        />
        <TextField
          testID="tokenCoSignConfigUpdate-publicNote-input"
          label="publicNote (empty: left out)"
          value={publicNote}
          onChangeText={setPublicNote}
        />
      </Action>

      <Action
        call="tokenCoSignConfigUpdateWithWaitResult"
        note="The same co-signature with the fields above, returning what the update did with the evidence of its wait (value and evidence). It is a co-signature of its own: press one of the two."
        run={() =>
          tokenCoSignConfigUpdateWithWaitResult(managerId, walletId, {
            identityId,
            contractId,
            tokenPosition: requiredNumberArg(tokenPosition),
            proposedChange: jsonArg(change) as { ffiTag: number; payloadJson: string },
            publicNote: optionalText(publicNote),
            groupPosition: requiredNumberArg(position),
            actionId,
          })
        }
      />
    </>
  );
}
