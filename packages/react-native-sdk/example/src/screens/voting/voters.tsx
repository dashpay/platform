/**
 * Who votes: the masternode a stored-key vote is cast for, picked the way
 * the reference apps' shared voter section picks it (SwiftExampleApp
 * `MasternodeVoterSection`, KotlinExampleApp `MasternodeVoterSection`).
 *
 * The app remembers, for this run only, the voters it has seen: the rows of
 * `storedMasternodeVoters` and the masternode identities
 * `loadMasternodeForVoting` and `loadAndStoreMasternodeIdentity` loaded. A vote screen lists them to fill its voter fields with a tap; the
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

/** Forgets the voter remembered for `identityId`, if any; the others stay. */
export function forgetVoter(identityId: string): void {
  const next = known.filter(entry => entry.identityId !== identityId);
  if (next.length === known.length) {
    return;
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
}

export const EMPTY_VOTER: VoterText = {
  identityId: '',
  proTxHash: '',
};

/** The voter a call takes, as typed. */
export function voterArg(voter: VoterText): MasternodeVoter {
  return { identityId: voter.identityId, proTxHash: voter.proTxHash };
}

/**
 * The voter fields of a vote, `<call>-voterIdentityId-input` and
 * `<call>-voterProTxHash-input`, with the remembered voters as rows
 * (`<call>-voter-row-<n>`) that fill them.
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
      note="The voting key stored for identityId signs, on both platforms. Load and store a masternode (Identities, Load masternode identity) or list the stored voters to fill these."
    >
      <Rows
        testID={`${call}-voter`}
        rows={voters.map(entry => ({
          title: entry.label,
          detail: `proTxHash ${entry.proTxHash}`,
        }))}
        onPress={index => {
          const { identityId, proTxHash } = voters[index];
          onChange({ identityId, proTxHash });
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
    </Section>
  );
}
