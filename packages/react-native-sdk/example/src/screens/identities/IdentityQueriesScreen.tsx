/**
 * The identity queries of Settings > Platform queries, as the reference
 * apps list them. The queries take Base58 identity ids; an empty id field
 * uses the session's identityId in Base58. `getIdentity` is `fetchIdentity`,
 * on the Identities tab's "Load identity" screen.
 */
import React, { useState } from 'react';
import {
  getIdentitiesBalances,
  getIdentitiesByNonUniquePublicKeyHash,
  getIdentitiesContractKeys,
  getIdentityBalance,
  getIdentityBalanceAndRevision,
  getIdentityByPublicKeyHash,
  getIdentityContractNonce,
  getIdentityKeys,
  getIdentityNonce,
} from '@dashevo/react-native-sdk';
import type { IdentitiesContractKeysArgs } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Section, TextField } from '../../components/fields';
import { numberListArg, optionalText, withoutOmitted } from '../../inputs';
import { useSession } from '../../session';
import { base58OfHex } from './format';

/** A comma-separated list of text, empty for none. */
function textList(text: string): string[] {
  return text === '' ? [] : text.split(',').map(part => part.trim());
}

export function IdentityQueriesScreen() {
  const { managerId, identityId: sessionIdentity } = useSession();
  const [identityId, setIdentityId] = useState('');
  const [contractId, setContractId] = useState('');
  const [contractKeysIds, setContractKeysIds] = useState('');
  const [documentType, setDocumentType] = useState('');
  const [purposes, setPurposes] = useState('0, 1, 2, 3');
  const [balancesIds, setBalancesIds] = useState('');
  const [hash, setHash] = useState('');
  const [startAfter, setStartAfter] = useState('');
  const id = () => (identityId === '' ? base58OfHex(sessionIdentity) : identityId);

  return (
    <>
      <Section title="Identity" note="Used by the queries of one identity. Base58; empty, the session's identityId in Base58.">
        <TextField testID="identity-queries-identityId-input" label="identityId (Base58)" value={identityId} onChangeText={setIdentityId} />
        <TextField testID="identity-queries-contractId-input" label="contractId (Base58)" value={contractId} onChangeText={setContractId} />
      </Section>

      <Action call="getIdentityKeys" note="Uses managerId and the identity." run={() => getIdentityKeys(managerId, id())} />
      <Action call="getIdentityNonce" note="Uses managerId and the identity." run={() => getIdentityNonce(managerId, id())} />
      <Action
        call="getIdentityContractNonce"
        note="Uses managerId, the identity and the contract."
        run={() => getIdentityContractNonce(managerId, id(), contractId)}
      />
      <Action call="getIdentityBalance" note="Uses managerId and the identity." run={() => getIdentityBalance(managerId, id())} />
      <Action
        call="getIdentityBalanceAndRevision"
        note="Uses managerId and the identity."
        run={() => getIdentityBalanceAndRevision(managerId, id())}
      />

      <Action
        call="getIdentitiesContractKeys"
        note="Uses managerId and the contract. Identity ids are Base58, comma-separated (empty: the identity above); purposes are DPP numbers."
        run={() =>
          getIdentitiesContractKeys(
            managerId,
            withoutOmitted<IdentitiesContractKeysArgs>({
              identityIds: contractKeysIds === '' ? [id()] : textList(contractKeysIds),
              contractId,
              documentType: optionalText(documentType),
              purposes: numberListArg(purposes),
            }),
          )
        }
      >
        <TextField
          testID="getIdentitiesContractKeys-identityIds-input"
          label="identityIds (Base58, comma-separated)"
          value={contractKeysIds}
          onChangeText={setContractKeysIds}
        />
        <TextField
          testID="getIdentitiesContractKeys-documentType-input"
          label="documentType"
          value={documentType}
          onChangeText={setDocumentType}
        />
        <TextField testID="getIdentitiesContractKeys-purposes-input" label="purposes" value={purposes} onChangeText={setPurposes} />
      </Action>

      <Action
        call="getIdentitiesBalances"
        note="Uses managerId. Identity ids are hex, comma-separated (empty: the session's identityId)."
        run={() => getIdentitiesBalances(managerId, balancesIds === '' ? [sessionIdentity] : textList(balancesIds))}
      >
        <TextField
          testID="getIdentitiesBalances-identityIds-input"
          label="identityIds (hex, comma-separated)"
          value={balancesIds}
          onChangeText={setBalancesIds}
        />
      </Action>

      <Section title="Public key hash" note="A 20-byte HASH160 of a public key, hex.">
        <TextField testID="identity-queries-hash-input" label="publicKeyHash" value={hash} onChangeText={setHash} />
      </Section>
      <Action
        call="getIdentityByPublicKeyHash"
        note="Uses managerId and the hash of a unique key."
        run={() => getIdentityByPublicKeyHash(managerId, hash)}
      />
      <Action
        call="getIdentitiesByNonUniquePublicKeyHash"
        note="Uses managerId and the hash of a non-unique key. startAfter (Base58) pages; empty for the first page."
        run={() => getIdentitiesByNonUniquePublicKeyHash(managerId, hash, startAfter === '' ? null : startAfter)}
      >
        <TextField
          testID="getIdentitiesByNonUniquePublicKeyHash-startAfter-input"
          label="startAfter (Base58)"
          value={startAfter}
          onChangeText={setStartAfter}
        />
      </Action>
    </>
  );
}
