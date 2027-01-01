/**
 * Changes of a token's configuration, as SwiftExampleApp's update forms
 * (max supply, trade mode, conventions, new-tokens destination, minting
 * destination choice, main control group, action takers) and
 * KotlinExampleApp's max supply form. Every kind changes on both platforms.
 */
import React, { useState } from 'react';
import { tokenUpdateConfig, tokenUpdateConfigWithWaitResult } from '@dashevo/react-native-sdk';
import type {
  TokenActionTakers,
  TokenConfigChange,
  TokenConfigRuleItem,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { ChoiceField, TextField } from '../../components/fields';
import { jsonArg, optionalText, requiredNumberArg } from '../../inputs';
import type { ScreenProps } from '../../navigation/types';
import { useSession } from '../../session';
import {
  groupActionOf,
  GroupFields,
  NO_GROUP,
  TargetFields,
  targetOf,
} from './shared';
import type { GroupState, TargetState } from './shared';

const KINDS = [
  'maxSupply',
  'marketplaceTradeMode',
  'conventions',
  'newTokensDestinationIdentity',
  'mintingAllowChoosingDestination',
  'mainControlGroup',
  'minimumPoolNotesForOutgoing',
  'actionTakers',
] as const;
type Kind = (typeof KINDS)[number];

const TAKERS = ['noOne', 'contractOwner', 'mainGroup', 'identity', 'group'] as const;
type Takers = (typeof TAKERS)[number];

/** The detail screen's action names, to the kind of change they open. */
const KIND_OF_ACTION: Readonly<Record<string, Kind>> = {
  updateMaxSupply: 'maxSupply',
  updateConventions: 'conventions',
  updateTradeMode: 'marketplaceTradeMode',
};

/** Empty text is `null` (removes the value); anything else is passed as typed. */
function nullable(text: string): string | null {
  return text === '' ? null : text;
}

export function TokenConfigScreen({ params }: ScreenProps) {
  const { managerId, walletId, identityId } = useSession();
  const [target, setTarget] = useState<TargetState>({
    identityId: params.identityId ?? identityId,
    contractId: params.contractId ?? '',
    tokenPosition: params.tokenPosition ?? '',
  });
  const [group, setGroup] = useState<GroupState>(NO_GROUP);
  const [kind, setKind] = useState<Kind>(
    KIND_OF_ACTION[params.action ?? ''] ?? 'maxSupply',
  );
  const [value, setValue] = useState('');
  const [tradeable, setTradeable] = useState<'Tradeable' | 'NotTradeable'>(
    'Tradeable',
  );
  const [allow, setAllow] = useState<'true' | 'false'>('true');
  const [decimals, setDecimals] = useState('');
  const [localizations, setLocalizations] = useState(
    '{"en":{"shouldCapitalize":true,"singularForm":"token","pluralForm":"tokens"}}',
  );
  const [item, setItem] = useState('manualMinting');
  const [takers, setTakers] = useState<Takers>('contractOwner');
  const [takerValue, setTakerValue] = useState('');
  const [publicNote, setPublicNote] = useState('');
  const [signingKeyId, setSigningKeyId] = useState('0');

  const takersOf = (): TokenActionTakers => {
    switch (takers) {
      case 'identity':
        return { kind: 'identity', identityId: takerValue };
      case 'group':
        return { kind: 'group', position: requiredNumberArg(takerValue) };
      default:
        return { kind: takers };
    }
  };

  const change = (): TokenConfigChange => {
    switch (kind) {
      case 'maxSupply':
        return { kind, maxSupply: nullable(value) };
      case 'marketplaceTradeMode':
        return { kind, tradeMode: tradeable };
      case 'conventions':
        return {
          kind,
          decimals: requiredNumberArg(decimals),
          localizations: jsonArg(localizations) as Extract<
            TokenConfigChange,
            { kind: 'conventions' }
          >['localizations'],
        };
      case 'newTokensDestinationIdentity':
        return { kind, identityId: nullable(value) };
      case 'mintingAllowChoosingDestination':
        return { kind, allow: allow === 'true' };
      case 'mainControlGroup':
        return {
          kind,
          position: value === '' ? null : requiredNumberArg(value),
        };
      case 'minimumPoolNotesForOutgoing':
        return { kind, minimumPoolNotes: value };
      case 'actionTakers':
        return { kind, item: item as TokenConfigRuleItem, takers: takersOf() };
    }
  };

  const usesValue =
    kind === 'maxSupply' ||
    kind === 'newTokensDestinationIdentity' ||
    kind === 'mainControlGroup' ||
    kind === 'minimumPoolNotesForOutgoing';

  return (
    <>
      <Action
        call="tokenUpdateConfig"
        note="Uses managerId and walletId."
        run={() =>
          tokenUpdateConfig(managerId, walletId, {
            ...targetOf(target),
            change: change(),
            publicNote: optionalText(publicNote),
            groupAction: groupActionOf(group),
            signingKeyId: requiredNumberArg(signingKeyId),
          })
        }
      >
        <TargetFields prefix="tokenUpdateConfig" state={target} onChange={setTarget} />
        <ChoiceField
          testID="tokenUpdateConfig-kind"
          label="change"
          options={KINDS}
          value={kind}
          onChange={setKind}
        />
        {usesValue ? (
          <TextField
            testID="tokenUpdateConfig-value-input"
            label={
              kind === 'minimumPoolNotesForOutgoing'
                ? 'minimum pool notes'
                : `${kind} (empty: null, removes it)`
            }
            value={value}
            onChangeText={setValue}
          />
        ) : null}
        {kind === 'marketplaceTradeMode' ? (
          <ChoiceField
            testID="tokenUpdateConfig-tradeMode"
            label="tradeMode"
            options={['Tradeable', 'NotTradeable'] as const}
            value={tradeable}
            onChange={setTradeable}
          />
        ) : null}
        {kind === 'mintingAllowChoosingDestination' ? (
          <ChoiceField
            testID="tokenUpdateConfig-allow"
            label="allow"
            options={['true', 'false'] as const}
            value={allow}
            onChange={setAllow}
          />
        ) : null}
        {kind === 'conventions' ? (
          <>
            <TextField
              testID="tokenUpdateConfig-decimals-input"
              label="decimals"
              value={decimals}
              onChangeText={setDecimals}
            />
            <TextField
              testID="tokenUpdateConfig-localizations-input"
              label="localizations (JSON, every language kept)"
              value={localizations}
              onChangeText={setLocalizations}
            />
          </>
        ) : null}
        {kind === 'actionTakers' ? (
          <>
            <TextField
              testID="tokenUpdateConfig-item-input"
              label="item (manualMinting, freezeAdminGroup, ...)"
              value={item}
              onChangeText={setItem}
            />
            <ChoiceField
              testID="tokenUpdateConfig-takers"
              label="takers"
              options={TAKERS}
              value={takers}
              onChange={setTakers}
            />
            {takers === 'identity' || takers === 'group' ? (
              <TextField
                testID="tokenUpdateConfig-takerValue-input"
                label={takers === 'identity' ? 'identityId (hex)' : 'group position'}
                value={takerValue}
                onChangeText={setTakerValue}
              />
            ) : null}
          </>
        ) : null}
        <TextField
          testID="tokenUpdateConfig-publicNote-input"
          label="publicNote (empty: left out)"
          value={publicNote}
          onChangeText={setPublicNote}
        />
        <TextField
          testID="tokenUpdateConfig-signingKeyId-input"
          label="signingKeyId (Android passes it on; iOS does not use it)"
          value={signingKeyId}
          onChangeText={setSigningKeyId}
        />
        <GroupFields prefix="tokenUpdateConfig" state={group} onChange={setGroup} />
      </Action>

      <Action
        call="tokenUpdateConfigWithWaitResult"
        note="The same configuration update with the fields above, returning what the update did with the evidence of its wait (value and evidence). It is a configuration update of its own: press one of the two."
        run={() =>
          tokenUpdateConfigWithWaitResult(managerId, walletId, {
            ...targetOf(target),
            change: change(),
            publicNote: optionalText(publicNote),
            groupAction: groupActionOf(group),
            signingKeyId: requiredNumberArg(signingKeyId),
          })
        }
      />
    </>
  );
}
