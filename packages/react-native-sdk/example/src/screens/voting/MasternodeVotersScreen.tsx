/**
 * The masternode voters stored on this device, as the reference apps' voter
 * pickers list them (loaded masternode and evonode identities with a voting
 * key; the SDK read filters them), and the voting address of a voter's
 * stored key, which is what a check of that key takes. Listing remembers the
 * voters, so the vote screens offer them; tapping a row fills the voter
 * fields here.
 *
 * This app writes no rows, so the list holds only rows a native host wrote.
 * On iOS a vote does not need one (the stored key signs by identity id); on
 * Android it does, so an app using only React Native cannot make a
 * stored-key vote there (see `voting.ts`, "Stored-key votes on Android").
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
      list.map(row => ({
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
        note="Uses managerId. The stored masternode and evonode rows of the network that hold a voting key, read only. Rows are written by a native host that loads a masternode; this app writes none, so on Android its stored-key votes cannot sign."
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
