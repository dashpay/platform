/**
 * The masternode voters stored on this device, as the reference apps' voter
 * pickers list them (loaded masternode and evonode identities with a voting
 * key), and the voting address of a voter's stored key, which is what a
 * check of that key takes. Listing remembers the voters, so the vote screens
 * offer them; tapping a row fills the voter fields here.
 */
import React, { useState } from 'react';
import {
  storedMasternodeVoters,
  storedMasternodeVotingAddress,
} from '@dashevo/react-native-sdk';
import type { StoredMasternodeVoter } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Button, Section } from '../../components/fields';
import { useNavigation } from '../../navigation/Navigator';
import { useSession } from '../../session';
import { Rows } from './Rows';
import { EMPTY_VOTER, rememberVoters, VoterFields, voterArg } from './voters';

/** Masternode and evonode rows, the ones both apps' pickers offer. */
function isMasternode(row: StoredMasternodeVoter): boolean {
  return row.identityType === 'Masternode' || row.identityType === 'Evonode';
}

export function MasternodeVotersScreen() {
  const { managerId } = useSession();
  const { push } = useNavigation();
  const [voters, setVoters] = useState<readonly StoredMasternodeVoter[]>([]);
  const [voter, setVoter] = useState(EMPTY_VOTER);
  const [address, setAddress] = useState('');

  const listed = (rows: StoredMasternodeVoter[] | null) => {
    const list = rows ?? [];
    setVoters(list);
    rememberVoters(
      list.filter(isMasternode).map(row => ({
        identityId: row.identityId,
        proTxHash: row.masternodeProTxHash ?? '',
        votingKeyIdentifier: row.votingKeyIdentifier,
        label: `${row.alias ?? row.identityId.slice(0, 8)} (${
          row.identityType
        })`,
      })),
    );
  };

  return (
    <>
      <Action
        call="storedMasternodeVoters"
        note="Uses managerId. The stored identity rows of the network that hold a voting key, read only. Rows are written by the host that loads a masternode; this app writes none."
        run={() => storedMasternodeVoters(managerId)}
        onSuccess={listed}
      >
        <Rows
          testID="storedMasternodeVoters"
          rows={voters.map(row => ({
            title: `${row.alias ?? row.identityId} (${row.identityType}${
              row.masternodeRole === null ? '' : `, ${row.masternodeRole}`
            })`,
            detail: `key check: ${row.votingKeyCheck ?? 'never'}${
              row.votingKeyCheckMessage === null
                ? ''
                : `, ${row.votingKeyCheckMessage}`
            }`,
          }))}
          onPress={index =>
            setVoter({
              identityId: voters[index].identityId,
              proTxHash: voters[index].masternodeProTxHash ?? '',
              votingKeyIdentifier: voters[index].votingKeyIdentifier,
            })
          }
        />
      </Action>

      <VoterFields
        call="storedMasternodeVotingAddress"
        voter={voter}
        onChange={setVoter}
      />

      <Action
        call="storedMasternodeVotingAddress"
        note="Uses managerId and the voter above. iOS reads the stored key; Android reads the address from votingKeyIdentifier."
        run={() => storedMasternodeVotingAddress(managerId, voterArg(voter))}
        onSuccess={value => setAddress(value ?? '')}
      />

      <Section
        title="Check"
        note="Checks the stored key against Platform on the load screen."
      >
        <Button
          testID="masternodeVoters-check-button"
          title="Check this voter's key"
          onPress={() =>
            push('masternodeLoad', {
              proTxHash: voter.proTxHash,
              votingAddress: address,
            })
          }
        />
      </Section>
    </>
  );
}
