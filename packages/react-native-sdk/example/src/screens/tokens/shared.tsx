/**
 * Pieces the tokens screens share: the fields every token action has (the
 * acting identity, the contract and the token's position), the group action
 * mode, and a list of tappable rows for results that are lists.
 */
import React from 'react';
import { Pressable, StyleSheet, Text } from 'react-native';
import type { TokenGroupActionMode } from '@dashevo/react-native-sdk';
import { ChoiceField, Section, TextField } from '../../components/fields';
import { requiredNumberArg } from '../../inputs';
import { monospace, usePalette } from '../../theme';
import { IdText, IdView } from '../../components/identified';

/** A JSON screen param, or `undefined` when it is missing or not JSON. */
export function jsonParam<T>(text: string | undefined): T | undefined {
  if (text === undefined || text === '') {
    return undefined;
  }
  try {
    return JSON.parse(text) as T;
  } catch {
    return undefined;
  }
}

/** The acting identity, the token's contract and position, as typed. */
export interface TargetState {
  identityId: string;
  contractId: string;
  tokenPosition: string;
}

/** The target of a call: the position is a number argument (empty passes `undefined`). */
export function targetOf(state: TargetState): {
  identityId: string;
  contractId: string;
  tokenPosition: number;
} {
  return {
    identityId: state.identityId,
    contractId: state.contractId,
    tokenPosition: requiredNumberArg(state.tokenPosition),
  };
}

export function TargetFields({
  prefix,
  state,
  onChange,
}: {
  /** The testID prefix: `<prefix>-identityId-input` and so on. */
  prefix: string;
  state: TargetState;
  onChange: (state: TargetState) => void;
}) {
  return (
    <>
      <TextField
        testID={`${prefix}-identityId-input`}
        label="identityId (the acting identity; the session's by default)"
        value={state.identityId}
        onChangeText={identityId => onChange({ ...state, identityId })}
      />
      <TextField
        testID={`${prefix}-contractId-input`}
        label="contractId (hex)"
        value={state.contractId}
        onChangeText={contractId => onChange({ ...state, contractId })}
      />
      <TextField
        testID={`${prefix}-tokenPosition-input`}
        label="tokenPosition"
        value={state.tokenPosition}
        onChangeText={tokenPosition => onChange({ ...state, tokenPosition })}
      />
    </>
  );
}

export const GROUP_KINDS = ['omitted', 'none', 'propose', 'signExisting'] as const;
export type GroupKind = (typeof GROUP_KINDS)[number];

/** The group action mode as typed. */
export interface GroupState {
  kind: GroupKind;
  position: string;
  actionId: string;
  actionIsProposer: 'false' | 'true';
}

export const NO_GROUP: GroupState = {
  kind: 'omitted',
  position: '',
  actionId: '',
  actionIsProposer: 'false',
};

/** The `groupAction` field: left out for `omitted`, so the SDKs' default applies. */
export function groupActionOf(
  state: GroupState,
): TokenGroupActionMode | undefined {
  switch (state.kind) {
    case 'omitted':
      return undefined;
    case 'none':
      return { kind: 'none' };
    case 'propose':
      return { kind: 'propose', position: requiredNumberArg(state.position) };
    case 'signExisting':
      return {
        kind: 'signExisting',
        position: requiredNumberArg(state.position),
        actionId: state.actionId,
        actionIsProposer: state.actionIsProposer === 'true',
      };
  }
}

export function GroupFields({
  prefix,
  state,
  onChange,
}: {
  prefix: string;
  state: GroupState;
  onChange: (state: GroupState) => void;
}) {
  return (
    <>
      <ChoiceField
        testID={`${prefix}-groupAction`}
        label="groupAction (omitted: the SDKs' default, none)"
        options={GROUP_KINDS}
        value={state.kind}
        onChange={kind => onChange({ ...state, kind })}
      />
      {state.kind === 'propose' || state.kind === 'signExisting' ? (
        <TextField
          testID={`${prefix}-groupPosition-input`}
          label="group position"
          value={state.position}
          onChangeText={position => onChange({ ...state, position })}
        />
      ) : null}
      {state.kind === 'signExisting' ? (
        <>
          <TextField
            testID={`${prefix}-actionId-input`}
            label="actionId (hex)"
            value={state.actionId}
            onChangeText={actionId => onChange({ ...state, actionId })}
          />
          <ChoiceField
            testID={`${prefix}-actionIsProposer`}
            label="actionIsProposer"
            options={['false', 'true'] as const}
            value={state.actionIsProposer}
            onChange={actionIsProposer =>
              onChange({ ...state, actionIsProposer })
            }
          />
        </>
      ) : null}
    </>
  );
}

/** One row of a list. */
export interface RowItem {
  key: string;
  title: string;
  subtitle?: string;
  /** Tappable when set. */
  onPress?: () => void;
}

/**
 * A list of rows (`<testID>-row-<n>`, its texts `-title` and `-subtitle`),
 * as the reference apps show list results.
 */
export function Rows({
  testID,
  title,
  rows,
  empty,
}: {
  testID: string;
  title: string;
  rows: readonly RowItem[];
  /** Shown when the list is empty; nothing is shown before the first result. */
  empty?: string;
}) {
  const palette = usePalette();
  return (
    <Section title={title} testID={testID}>
      {rows.length === 0 && empty !== undefined ? (
        <Text style={{ color: palette.muted }}>{empty}</Text>
      ) : null}
      {rows.map((row, index) => {
        const content = (
          <>
            <IdText
              testID={`${testID}-row-${index}-title`}
              style={[styles.rowTitle, { color: palette.text }]}
            >
              {row.title}
            </IdText>
            {row.subtitle === undefined ? null : (
              <IdText
                testID={`${testID}-row-${index}-subtitle`}
                style={[styles.rowSubtitle, { color: palette.muted }]}
              >
                {row.subtitle}
              </IdText>
            )}
          </>
        );
        return row.onPress === undefined ? (
          <IdView
            key={row.key}
            testID={`${testID}-row-${index}`}
            style={[styles.row, { borderColor: palette.border }]}
          >
            {content}
          </IdView>
        ) : (
          <Pressable
            key={row.key}
            testID={`${testID}-row-${index}`}
            accessibilityRole="button"
            onPress={row.onPress}
            style={[styles.row, { borderColor: palette.border }]}
          >
            {content}
          </Pressable>
        );
      })}
    </Section>
  );
}

/** The first and last characters of a long id. */
export function short(text: string): string {
  return text.length > 16 ? `${text.slice(0, 8)}...${text.slice(-6)}` : text;
}

const styles = StyleSheet.create({
  row: {
    borderTopWidth: StyleSheet.hairlineWidth,
    paddingVertical: 8,
  },
  rowTitle: {
    fontSize: 14,
  },
  rowSubtitle: {
    fontFamily: monospace,
    fontSize: 12,
    marginTop: 2,
  },
});
