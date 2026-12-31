/**
 * Loading a masternode or evonode identity to vote with it, the masternode
 * part of both reference apps' Load Identity screens: the voting address of
 * a typed voting key, Rust's load rule (which identity to keep for the
 * masternode, and the key's check), storing the loaded identity with its
 * voting key (`loadAndStoreMasternodeIdentity`, the row and the key the
 * stored-key votes sign with on both platforms), storing one key into its
 * slot (and, on iOS, the owner and payout keys), and checking a voting key
 * again. Opened with `proTxHash` and `votingAddress` from the voters screen;
 * the fields stay editable.
 *
 * A loaded or stored masternode is also kept in the app's memory for this
 * run (see `voters.tsx`), so the vote screens offer it.
 */
import React, { useState } from 'react';
import {
  checkMasternodeVotingKey,
  loadAndStoreMasternodeIdentity,
  loadMasternodeForVoting,
  masternodeVotingAddress,
  storeMasternodeKey,
} from '@dashevo/react-native-sdk';
import type {
  MasternodeIdentityStore,
  MasternodeKeyType,
  MasternodeVotingLoad,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import {
  Button,
  ChoiceField,
  Section,
  TextField,
} from '../../components/fields';
import type { ScreenProps } from '../../navigation/types';
import { useSession } from '../../session';
import { Rows } from './Rows';
import { reverseHexBytes } from './support';
import { forgetVoter, rememberVoters } from './voters';

const KEY_TYPES: readonly MasternodeKeyType[] = ['voting', 'owner', 'payout'];

type NodeType = 'masternode' | 'evonode';
const NODE_TYPES: readonly NodeType[] = ['masternode', 'evonode'];

/** The rows that show what `loadAndStoreMasternodeIdentity` did. */
function storeRows(
  result: MasternodeIdentityStore,
): { title: string; detail?: string }[] {
  switch (result.kind) {
    case 'saved':
      return [
        {
          title: `Stored the ${result.role} identity`,
          detail: result.identityId,
        },
        {
          title: `Voting key: ${result.key.kind}`,
          detail:
            result.key.kind === 'conflicting'
              ? `kept the stored key, SHA-256 ${result.key.storedKeyDigest}`
              : undefined,
        },
        {
          // A key that was not stored is reported in the row above; "not
          // recorded" is about the stored key's own record.
          title: `Key check: ${result.votingKeyCheck?.kind ?? 'not given'}${
            result.checkRecorded ||
            (result.key.kind !== 'stored' && result.key.kind !== 'alreadyStored')
              ? ''
              : ' (not recorded)'
          }`,
          detail:
            result.votingKeyCheck !== null &&
            result.votingKeyCheck.kind !== 'valid'
              ? result.votingKeyCheck.message
              : undefined,
        },
      ];
    case 'keyRefused':
    case 'refused':
      return [
        {
          title: `${result.kind === 'refused' ? 'Refused' : 'Voting key refused'}${
            result.checkRecorded
              ? ''
              : ' (not recorded: the stored key could not be read; unlock and load again)'
          }`,
          detail: result.message,
        },
      ];
  }
}

export function MasternodeLoadScreen({ params }: ScreenProps) {
  const { managerId } = useSession();
  const [proTxHash, setProTxHash] = useState(params.proTxHash ?? '');
  const [votingKey, setVotingKey] = useState('');
  const [ownerKey, setOwnerKey] = useState('');
  const [payoutKey, setPayoutKey] = useState('');
  const [votingAddress, setVotingAddress] = useState(
    params.votingAddress ?? '',
  );
  const [load, setLoad] = useState<MasternodeVotingLoad | null>(null);
  const [identityId, setIdentityId] = useState('');
  const [keyType, setKeyType] = useState<MasternodeKeyType>('voting');
  const [nodeType, setNodeType] = useState<NodeType>('masternode');
  const [alias, setAlias] = useState('');
  const [stored, setStored] = useState<MasternodeIdentityStore | null>(null);

  const keyText = { voting: votingKey, owner: ownerKey, payout: payoutKey }[
    keyType
  ];

  const loaded = (result: MasternodeVotingLoad | null) => {
    setLoad(result);
    if (result?.kind === 'loaded') {
      setIdentityId(result.identityId);
      rememberVoters([
        {
          identityId: result.identityId,
          proTxHash,
          label: `Loaded ${result.role} identity ${result.identityId.slice(
            0,
            8,
          )}`,
        },
      ]);
    }
  };

  const storedIdentity = (result: MasternodeIdentityStore | null) => {
    setStored(result);
    if (result?.kind === 'saved') {
      setIdentityId(result.identityId);
    }
    // Offered to the vote screens only when the entered key is the stored
    // one: a conflicting or failed key would vote with another key, or none,
    // so a voter remembered for it earlier is forgotten.
    if (
      result?.kind === 'saved' &&
      result.key.kind !== 'stored' &&
      result.key.kind !== 'alreadyStored'
    ) {
      forgetVoter(result.identityId);
    }
    if (
      result?.kind === 'saved' &&
      (result.key.kind === 'stored' || result.key.kind === 'alreadyStored')
    ) {
      rememberVoters([
        {
          identityId: result.identityId,
          proTxHash,
          label: `Stored ${result.role} identity ${result.identityId.slice(
            0,
            8,
          )}`,
        },
      ]);
    }
  };

  return (
    <>
      <Section
        title="Masternode"
        note="The pro_tx_hash goes in wire order, the reverse of the hex Core displays. The keys are secrets: they are masked and never shown again."
      >
        <TextField
          testID="masternodeLoad-proTxHash-input"
          label="proTxHash (hex, wire order)"
          value={proTxHash}
          onChangeText={setProTxHash}
        />
        <Button
          testID="masternodeLoad-reverse-button"
          title="Reverse: the hex Core displays to wire order"
          onPress={() => setProTxHash(reverseHexBytes(proTxHash))}
        />
        <TextField
          testID="masternodeLoad-votingKey-input"
          label="voting private key (64 hex characters or WIF)"
          value={votingKey}
          onChangeText={setVotingKey}
          secret
        />
        <TextField
          testID="masternodeLoad-ownerKey-input"
          label="owner private key (iOS stores it)"
          value={ownerKey}
          onChangeText={setOwnerKey}
          secret
        />
        <TextField
          testID="masternodeLoad-payoutKey-input"
          label="payout private key (iOS stores it)"
          value={payoutKey}
          onChangeText={setPayoutKey}
          secret
        />
      </Section>

      <Action
        call="masternodeVotingAddress"
        note="Uses managerId and the voting key above; only the address comes back. Fills votingAddress."
        run={() => masternodeVotingAddress(managerId, votingKey)}
        onSuccess={value => setVotingAddress(value ?? '')}
      />

      <Action
        call="loadMasternodeForVoting"
        note="Uses managerId, the proTxHash and votingAddress (empty: no voting key given). Rust picks the owner identity, or the voter identity of a masternode with none."
        run={() =>
          loadMasternodeForVoting(
            managerId,
            proTxHash,
            votingAddress === '' ? null : votingAddress,
          )
        }
        onSuccess={loaded}
      >
        <TextField
          testID="loadMasternodeForVoting-votingAddress-input"
          label="votingAddress (hex, 20 bytes; empty: null)"
          value={votingAddress}
          onChangeText={setVotingAddress}
        />
        {load === null || load === undefined ? null : (
          <Rows
            testID="loadMasternodeForVoting"
            rows={
              load.kind === 'loaded'
                ? [
                    {
                      title: `Loaded the ${load.role} identity`,
                      detail: load.identityId,
                    },
                    {
                      title: `Voting key: ${
                        load.votingKeyCheck?.kind ?? 'not given'
                      }`,
                      detail:
                        load.votingKeyCheck !== null &&
                        load.votingKeyCheck.kind !== 'valid'
                          ? load.votingKeyCheck.message
                          : undefined,
                    },
                  ]
                : [{ title: 'Refused', detail: load.message }]
            }
          />
        )}
      </Action>

      <Action
        call="loadAndStoreMasternodeIdentity"
        note="Uses managerId, the proTxHash and the voting key above. Loads the masternode with the key and stores the loaded identity's row and its voting key, into an empty slot only; the stored-key votes then sign with it on both platforms. Fills identityId."
        run={() =>
          loadAndStoreMasternodeIdentity(managerId, {
            proTxHash,
            identityType: nodeType,
            votingPrivateKey: votingKey,
            ...(alias === '' ? {} : { alias }),
          })
        }
        onSuccess={storedIdentity}
      >
        <ChoiceField
          testID="loadAndStoreMasternodeIdentity-identityType"
          label="identity type"
          options={NODE_TYPES}
          value={nodeType}
          onChange={setNodeType}
        />
        <TextField
          testID="loadAndStoreMasternodeIdentity-alias-input"
          label="alias (empty: left out, a stored alias is kept)"
          value={alias}
          onChangeText={setAlias}
        />
        {stored === null || stored === undefined ? null : (
          <Rows
            testID="loadAndStoreMasternodeIdentity"
            rows={storeRows(stored)}
          />
        )}
      </Action>

      <Action
        call="storeMasternodeKey"
        note="Uses managerId and the identityId the load returned. Stores the chosen key into its empty slot; a stored key is never replaced. Android stores a voting key only for an identity whose row is stored (loadAndStoreMasternodeIdentity stores it), and no owner or payout key."
        run={() => storeMasternodeKey(managerId, identityId, keyType, keyText)}
      >
        <TextField
          testID="storeMasternodeKey-identityId-input"
          label="identityId (hex)"
          value={identityId}
          onChangeText={setIdentityId}
        />
        <ChoiceField
          testID="storeMasternodeKey-keyType"
          label="key"
          options={KEY_TYPES}
          value={keyType}
          onChange={setKeyType}
        />
      </Action>

      <Action
        call="checkMasternodeVotingKey"
        note="Uses managerId, the proTxHash and votingAddress. A failed fetch is undetermined, not an error."
        run={() =>
          checkMasternodeVotingKey(managerId, proTxHash, votingAddress)
        }
      />
    </>
  );
}
