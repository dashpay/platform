/**
 * Who votes: the masternode a stored-key vote is cast for, picked the way
 * the reference apps' shared voter section picks it (SwiftExampleApp
 * `MasternodeVoterSection`, KotlinExampleApp `MasternodeVoterSection`).
 *
 * The app remembers, for this run only, the voters it has seen: the rows of
 * `storedMasternodeVoters` and the masternode identities `loadMasternodeForVoting`
 * loaded. A vote screen lists them to fill its voter fields with a tap; the
 * fields stay editable, so a call can be made with any value.
 */
import React, { useSyncExternalStore } from 'react';
import type { MasternodeVoter } from '@dashevo/react-native-sdk';
import { Section, TextField } from '../../components/fields';
import { Rows } from './Rows';

/** A remembered voter: the fields a vote takes, and what to show for it. */
export interface KnownVoter {
  identityId: string;
  proTxHash: string;
  votingKeyIdentifier: string;
  label: string;
}

let known: readonly KnownVoter[] = [];
const listeners = new Set<() => void>();

/** Remembers `voters`, replacing one already known for the same identity. */
export function rememberVoters(voters: readonly KnownVoter[]): void {
  const next = [...known];
  for (const voter of voters) {
    const index = next.findIndex(
      entry => entry.identityId === voter.identityId,
    );
    if (index >= 0) {
      next[index] = voter;
    } else {
      next.push(voter);
    }
  }
  known = next;
  listeners.forEach(listener => listener());
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

/** The voters remembered so far, in the order first seen. */
export function useKnownVoters(): readonly KnownVoter[] {
  return useSyncExternalStore(subscribe, () => known);
}

/** The text of a vote screen's voter fields. */
export interface VoterText {
  identityId: string;
  proTxHash: string;
  votingKeyIdentifier: string;
}

export const EMPTY_VOTER: VoterText = {
  identityId: '',
  proTxHash: '',
  votingKeyIdentifier: '',
};

/** The voter a call takes, as typed; an empty identifier is left out (iOS does not read it). */
export function voterArg(voter: VoterText): MasternodeVoter {
  return voter.votingKeyIdentifier === ''
    ? { identityId: voter.identityId, proTxHash: voter.proTxHash }
    : voter;
}

/**
 * The voter fields of a vote, `<call>-voterIdentityId-input`,
 * `<call>-voterProTxHash-input` and `<call>-votingKeyIdentifier-input`,
 * with the remembered voters as rows (`<call>-voter-row-<n>`) that fill them.
 */
export function VoterFields({
  call,
  voter,
  onChange,
}: {
  call: string;
  voter: VoterText;
  onChange: (voter: VoterText) => void;
}) {
  const voters = useKnownVoters();
  return (
    <Section
      title="Voting masternode"
      note="The stored voting key signs: iOS finds it by identityId, Android by votingKeyIdentifier. Load a masternode (Identities, Load masternode identity) or list the stored voters to fill these."
    >
      <Rows
        testID={`${call}-voter`}
        rows={voters.map(entry => ({
          title: entry.label,
          detail: `proTxHash ${entry.proTxHash}`,
        }))}
        onPress={index => {
          const { identityId, proTxHash, votingKeyIdentifier } = voters[index];
          onChange({ identityId, proTxHash, votingKeyIdentifier });
        }}
      />
      <TextField
        testID={`${call}-voterIdentityId-input`}
        label="voter.identityId (hex)"
        value={voter.identityId}
        onChangeText={identityId => onChange({ ...voter, identityId })}
      />
      <TextField
        testID={`${call}-voterProTxHash-input`}
        label="voter.proTxHash (hex, wire order)"
        value={voter.proTxHash}
        onChangeText={proTxHash => onChange({ ...voter, proTxHash })}
      />
      <TextField
        testID={`${call}-votingKeyIdentifier-input`}
        label="voter.votingKeyIdentifier (Android; empty: left out)"
        value={voter.votingKeyIdentifier}
        onChangeText={votingKeyIdentifier =>
          onChange({ ...voter, votingKeyIdentifier })
        }
      />
    </Section>
  );
}
