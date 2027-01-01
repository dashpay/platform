/**
 * Tokens home, as the reference apps' token lists: the token rows the SDK
 * stores (filtered by name and by capability, the reference apps' token
 * search), each opening the token's detail; the identity's stored balances;
 * and the token id of a contract position.
 */
import React, { useState } from 'react';
import {
  calculateTokenId,
  storedTokenBalances,
  storedTokens,
} from '@dashevo/react-native-sdk';
import type {
  StoredToken,
  StoredTokenBalance,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { ChoiceField, TextField } from '../../components/fields';
import { requiredNumberArg } from '../../inputs';
import { useNavigation } from '../../navigation/Navigator';
import { useSession } from '../../session';
import { Rows, short } from './shared';

/** The capability filters of the reference apps' token search. */
const FILTERS = [
  'all',
  'mintable',
  'burnable',
  'freezable',
  'emergency',
  'maxSupply',
  'distribution',
  'paused',
] as const;
type Filter = (typeof FILTERS)[number];

function matches(token: StoredToken, filter: Filter, name: string): boolean {
  if (name !== '' && !token.name.toLowerCase().includes(name.toLowerCase())) {
    return false;
  }
  switch (filter) {
    case 'all':
      return true;
    case 'mintable':
      return token.canManuallyMint;
    case 'burnable':
      return token.canManuallyBurn;
    case 'freezable':
      return token.canFreeze;
    case 'emergency':
      return token.hasEmergencyActions;
    case 'maxSupply':
      return token.canChangeMaxSupply;
    case 'distribution':
      return token.hasDistribution;
    case 'paused':
      return token.isPaused;
  }
}

export function TokensScreen() {
  const { managerId, identityId } = useSession();
  const { push } = useNavigation();
  const [tokens, setTokens] = useState<StoredToken[]>([]);
  const [filter, setFilter] = useState<Filter>('all');
  const [search, setSearch] = useState('');
  const [balanceIdentity, setBalanceIdentity] = useState<string | null>(null);
  const [balances, setBalances] = useState<StoredTokenBalance[]>([]);
  const [contractId, setContractId] = useState('');
  const [position, setPosition] = useState('');
  const [tokenId, setTokenId] = useState<string | null>(null);

  const shown = tokens.filter(token => matches(token, filter, search));

  return (
    <>
      <Action
        call="storedTokens"
        note="Uses managerId. The SDK's stored token rows of the manager's network; tap a row for its detail."
        run={() => storedTokens(managerId)}
        onSuccess={rows => setTokens(Array.isArray(rows) ? rows : [])}
      >
        <TextField
          testID="storedTokens-search-input"
          label="search by name (filters the rows below)"
          value={search}
          onChangeText={setSearch}
        />
        <ChoiceField
          testID="storedTokens-filter"
          label="capability"
          options={FILTERS}
          value={filter}
          onChange={setFilter}
        />
      </Action>
      <Rows
        testID="storedTokens-list"
        title={`Tokens (${shown.length} of ${tokens.length})`}
        rows={shown.map(token => ({
          key: token.rowId,
          title: `${token.name}${token.isPaused ? ' (paused)' : ''}`,
          subtitle: `${short(token.contractId)} #${token.position}`,
          onPress: () =>
            push('token-detail', { token: JSON.stringify(token) }),
        }))}
      />

      <Action
        call="storedTokenBalances"
        note="Uses managerId and identityId. The identity token sync stores these rows."
        run={() => {
          setBalanceIdentity(identityId);
          return storedTokenBalances(managerId, identityId);
        }}
        onSuccess={rows => setBalances(Array.isArray(rows) ? rows : [])}
      />
      <Rows
        testID="storedTokenBalances-list"
        title={`Balances of ${balanceIdentity === null ? 'the identity' : short(balanceIdentity)}`}
        rows={balances.map(balance => ({
          key: `${balance.tokenId}-${balance.identityId}`,
          title: `${balance.tokenName ?? balance.tokenId}: ${balance.balance}${balance.frozen ? ' (frozen)' : ''}`,
          subtitle: balance.tokenId,
        }))}
      />

      <Action
        call="calculateTokenId"
        note="Uses managerId. Computed by Rust, no network."
        run={() =>
          calculateTokenId(managerId, contractId, requiredNumberArg(position))
        }
        onSuccess={setTokenId}
      >
        <TextField
          testID="calculateTokenId-contractId-input"
          label="contractId (hex)"
          value={contractId}
          onChangeText={setContractId}
        />
        <TextField
          testID="calculateTokenId-position-input"
          label="position"
          value={position}
          onChangeText={setPosition}
        />
      </Action>
      <Rows
        testID="calculateTokenId-links"
        title="The token id"
        rows={
          tokenId === null
            ? []
            : [
                {
                  key: 'history',
                  title: 'Token history of this token',
                  subtitle: tokenId,
                  onPress: () => push('token-history', { tokenId }),
                },
              ]
        }
      />
    </>
  );
}
