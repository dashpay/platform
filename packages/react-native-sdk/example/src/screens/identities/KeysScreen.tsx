/**
 * An identity's keys, as the reference apps' keys list: the key rows the SDK
 * stored (tap one for its detail) and what is left of their budgets on
 * Platform.
 */
import React, { useState } from 'react';
import {
  fetchKeysRemainingBudgets,
  storedIdentityKeys,
} from '@dashevo/react-native-sdk';
import type { KeyRemainingBudget } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Section, TextField } from '../../components/fields';
import { numberListArg } from '../../inputs';
import { useNavigation } from '../../navigation/Navigator';
import type { ScreenProps } from '../../navigation/types';
import { useSession } from '../../session';
import { base58OfHex, keyTypeName, purposeName, securityLevelName, shortId } from './format';
import { Link, RowList } from './rows';
import { identitiesStore, useIdentitiesState } from './state';

export function KeysScreen({ params }: ScreenProps) {
  const session = useSession();
  const managerId = params.managerId ?? session.managerId;
  const { push } = useNavigation();
  const walletId = params.walletId ?? session.walletId;
  const [identityId, setIdentityId] = useState(params.identityId ?? session.identityId);
  const { keys } = useIdentitiesState();
  const rows = keys[identityId] ?? [];
  const [budgetIdentity, setBudgetIdentity] = useState('');
  const [keyIds, setKeyIds] = useState('');
  const [budgets, setBudgets] = useState<KeyRemainingBudget[]>([]);

  return (
    <>
      <Section title="Identity">
        <TextField testID="identity-keys-identityId-input" label="identityId" value={identityId} onChangeText={setIdentityId} />
        <Link
          testID="identity-keys-open-update"
          title="Add or disable keys"
          screen="identity-update"
          params={{ identityId, walletId, managerId }}
        />
      </Section>

      <Action
        call="storedIdentityKeys"
        note="Uses managerId and identityId. Tap a key for its detail."
        run={() => storedIdentityKeys(managerId, identityId)}
        onSuccess={list => identitiesStore.setKeys(identityId, Array.isArray(list) ? list : [])}
      />
      <RowList
        list="keys"
        title="Keys"
        empty="None read yet."
        rows={rows.map(row => ({
          title: `key ${row.keyId}: ${purposeName(row.purpose)}, ${securityLevelName(row.securityLevel)}${row.disabledAt === null ? '' : ', disabled'}`,
          detail: `${keyTypeName(row.keyType)} · ${shortId(row.publicKey)}${row.hasPrivateKey ? ' · private key stored' : ''}`,
          onPress: () =>
            push('identity-key-detail', { identityId, walletId, managerId, keyId: String(row.keyId) }),
        }))}
      />

      <Action
        call="fetchKeysRemainingBudgets"
        note="Uses managerId. The id is Base58 (empty: this identity's); the key ids empty: the stored keys'."
        run={() =>
          fetchKeysRemainingBudgets(
            managerId,
            budgetIdentity === '' ? base58OfHex(identityId) : budgetIdentity,
            keyIds === '' ? rows.map(row => row.keyId) : numberListArg(keyIds),
          )
        }
        onSuccess={list => setBudgets(Array.isArray(list) ? list : [])}
      >
        <TextField
          testID="fetchKeysRemainingBudgets-identityId-input"
          label="identityId (Base58)"
          value={budgetIdentity}
          onChangeText={setBudgetIdentity}
        />
        <TextField testID="fetchKeysRemainingBudgets-keyIds-input" label="keyIds" value={keyIds} onChangeText={setKeyIds} />
      </Action>
      <RowList
        list="budgets"
        title="Remaining budgets"
        empty="None read yet."
        rows={budgets.map(entry => ({
          title: `key ${entry.keyId}: ${entry.remaining === null ? 'no budget' : `${entry.remaining} credits left`}`,
        }))}
      />
    </>
  );
}
