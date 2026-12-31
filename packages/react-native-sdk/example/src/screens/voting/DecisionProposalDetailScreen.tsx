/**
 * One decision proposal, as both reference apps' detail screens: the
 * proposal, its poll (state and id), a masternode's answer, the vote, and
 * the edit its owner may make for a day after creating it. Opened from the
 * listing with `proposalId`; the field stays editable.
 */
import React, { useState } from 'react';
import {
  castDecisionProposalVote,
  castDecisionProposalVoteWithWaitResult,
  decisionProposalMasternodeVote,
  decisionProposalVotePollId,
  decisionProposalVotePollState,
  editDecisionProposal,
  editDecisionProposalWithWaitResult,
  fetchDecisionProposal,
} from '@dashevo/react-native-sdk';
import type {
  DecisionProposal,
  DecisionProposalEdit,
  ProposalFieldChange,
  YesNoAbstainVoteChoice,
  YesNoVotePollState,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { ChoiceField, Section, TextField } from '../../components/fields';
import { optionalText, withoutOmitted } from '../../inputs';
import type { ScreenProps } from '../../navigation/types';
import { useSession } from '../../session';
import { Rows } from './Rows';
import { dateText } from './support';
import { EMPTY_VOTER, VoterFields, voterArg } from './voters';

const CHOICES = ['yes', 'no', 'abstain'] as const;
const URL_CHANGES = ['keep', 'set', 'remove'] as const;

/** The poll's state in rows: the status, and the tallies or the result. */
function pollRows(
  state: YesNoVotePollState,
): { title: string; detail?: string }[] {
  if (state.status.kind === 'finished') {
    const { result } = state.status;
    return [
      {
        title: result.passed ? 'Finished: passed' : 'Finished: did not pass',
        detail: `block ${result.finalizationBlock.height}`,
      },
      {
        title: `Yes ${result.yesVotingPower} · No ${result.noVotingPower} · Abstain ${result.abstainVotingPower}`,
      },
      { title: `Required yes plus no: ${result.requiredVotingPower}` },
    ];
  }
  return [
    {
      title: 'Voting open',
      detail: `opened in block ${state.status.startBlock.height}`,
    },
    {
      title: `Yes ${state.yesVotingPower} · No ${state.noVotingPower} · Abstain ${state.abstainVotingPower}`,
    },
    {
      title: `Passes above ${state.votePoll.supermajorityNumerator}/${state.votePoll.supermajorityDenominator} of yes plus no`,
    },
  ];
}

export function DecisionProposalDetailScreen({ params }: ScreenProps) {
  const { managerId, walletId, identityId } = useSession();
  const [proposalId, setProposalId] = useState(params.proposalId ?? '');
  const [proposal, setProposal] = useState<DecisionProposal | null>(null);
  const [poll, setPoll] = useState<YesNoVotePollState | null>(null);
  const [choice, setChoice] = useState<YesNoAbstainVoteChoice>('yes');
  const [voter, setVoter] = useState(EMPTY_VOTER);
  const [title, setTitle] = useState('');
  const [description, setDescription] = useState('');
  const [urlChange, setUrlChange] =
    useState<(typeof URL_CHANGES)[number]>('keep');
  const [url, setUrl] = useState('');

  const edit = (): DecisionProposalEdit => {
    const change: ProposalFieldChange<string> =
      urlChange === 'set' ? { kind: 'set', value: url } : { kind: urlChange };
    return withoutOmitted<DecisionProposalEdit>({
      title: optionalText(title),
      description: optionalText(description),
      url: change,
    });
  };

  return (
    <>
      <Section title="Proposal">
        <TextField
          testID="decisionProposal-proposalId-input"
          label="proposalId (base58)"
          value={proposalId}
          onChangeText={setProposalId}
        />
      </Section>

      <Action
        call="fetchDecisionProposal"
        note="Uses managerId. null when there is no such proposal."
        run={() => fetchDecisionProposal(managerId, proposalId)}
        onSuccess={setProposal}
      >
        {proposal === null || proposal === undefined ? null : (
          <Rows
            testID="fetchDecisionProposal"
            rows={[
              { title: proposal.title, detail: proposal.description },
              {
                title: `Owner ${proposal.ownerId}`,
                detail: proposal.url ?? 'no url',
              },
              {
                title: `Ends ${dateText(proposal.endDateMs)}`,
                detail: `pass above ${proposal.passPercent}% · turnout ${proposal.minimumTurnoutPercent}%`,
              },
            ]}
          />
        )}
      </Action>

      <Action
        call="decisionProposalVotePollState"
        note="Uses managerId. Voting power counts a masternode 1 and an evonode 4; null when the poll was never opened."
        run={() => decisionProposalVotePollState(managerId, proposalId)}
        onSuccess={setPoll}
      >
        {poll === null || poll === undefined ? null : (
          <Rows testID="decisionProposalVotePollState" rows={pollRows(poll)} />
        )}
      </Action>

      <Action
        call="decisionProposalVotePollId"
        note="Uses managerId. The id votePollsByEndDate lists the poll under."
        run={() => decisionProposalVotePollId(managerId, proposalId)}
      />

      <VoterFields
        call="castDecisionProposalVote"
        voter={voter}
        onChange={setVoter}
      />

      <Action
        call="decisionProposalMasternodeVote"
        note="Uses managerId and the voter's proTxHash only: any masternode's answer can be read."
        run={() =>
          decisionProposalMasternodeVote(managerId, proposalId, voter.proTxHash)
        }
      />

      <Action
        call="castDecisionProposalVote"
        note="Uses managerId and the voter above, signed with its stored voting key. A masternode may vote 5 times, never repeating its answer."
        run={() =>
          castDecisionProposalVote(
            managerId,
            proposalId,
            choice,
            voterArg(voter),
          )
        }
      >
        <ChoiceField
          testID="castDecisionProposalVote-choice"
          label="choice"
          options={CHOICES}
          value={choice}
          onChange={setChoice}
        />
      </Action>

      <Action
        call="castDecisionProposalVoteWithWaitResult"
        note="The same vote with the choice and the voter above, returning the evidence of its wait: kind available with what the SDK verified (the receipt, the proof's guarantee and the state before the block), or the reason there is none, notWritten or unreadable. Either way the vote went through: do not vote again for it. It is a vote of its own: press one of the two."
        run={() =>
          castDecisionProposalVoteWithWaitResult(
            managerId,
            proposalId,
            choice,
            voterArg(voter),
          )
        }
      />

      <Action
        call="editDecisionProposal"
        note="Uses managerId, walletId and identityId (the owner). Empty fields keep their value; Platform takes an edit for a day after the create."
        run={() =>
          editDecisionProposal(
            managerId,
            walletId,
            identityId,
            proposalId,
            edit(),
          )
        }
      >
        <TextField
          testID="editDecisionProposal-title-input"
          label="title (empty: kept)"
          value={title}
          onChangeText={setTitle}
        />
        <TextField
          testID="editDecisionProposal-description-input"
          label="description (empty: kept)"
          value={description}
          onChangeText={setDescription}
        />
        <ChoiceField
          testID="editDecisionProposal-urlChange"
          label="url"
          options={URL_CHANGES}
          value={urlChange}
          onChange={setUrlChange}
        />
        <TextField
          testID="editDecisionProposal-url-input"
          label="url (for set)"
          value={url}
          onChangeText={setUrl}
        />
      </Action>

      <Action
        call="editDecisionProposalWithWaitResult"
        note="The same edit with the fields above, returning the document's JSON with the evidence of its wait (one step, document_replace). Press one of the two."
        run={() => editDecisionProposalWithWaitResult(managerId, walletId, identityId, proposalId, edit())}
      />
    </>
  );
}
