/**
 * Loading a masternode or evonode identity to vote with it, the masternode
 * part of both reference apps' Load Identity screens: the voting address of
 * a typed voting key, Rust's load rule (which identity to keep for the
 * masternode, and the key's check), storing the voting key (and, on iOS, the
 * owner and payout keys), and checking a voting key again. Opened with
 * `proTxHash` and `votingAddress` from the voters screen; the fields stay
 * editable.
 *
 * Both reference apps then write the identity's row into the SDK's store
 * themselves, which this app cannot, so it keeps the loaded masternode in
 * its own memory (see `voters.tsx`) and votes with it from there. On iOS the
 * stored voting key signs by identity id alone. On Android the Kotlin SDK
 * records a voting key only on a stored identity row, so storing one rejects
 * unless a native host stored the row, and the stored-key votes cannot sign
 * otherwise (see `voting.ts`, "Stored-key votes on Android").
 */
import React, { useState } from 'react';
import {
  checkMasternodeVotingKey,
  loadMasternodeForVoting,
  masternodeVotingAddress,
  storeMasternodeKey,
} from '@dashevo/react-native-sdk';
import type {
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
import { rememberVoters } from './voters';

const KEY_TYPES: readonly MasternodeKeyType[] = ['voting', 'owner', 'payout'];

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
          votingKeyIdentifier: '',
          label: `Loaded ${result.role} identity ${result.identityId.slice(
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
        call="storeMasternodeKey"
        note="Uses managerId and the identityId the load returned. Stores the chosen key into its empty slot; a stored key is never replaced. Android stores a voting key only for an identity whose row a native host stored, and no owner or payout key."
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
