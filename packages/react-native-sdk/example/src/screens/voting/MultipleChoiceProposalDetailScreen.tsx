/**
 * One multiple choice proposal, as both reference apps' detail screens: the
 * proposal, the vote among its choices (tap a choice to vote for it), the
 * kept choice, the fund a new choice pays, entering a choice, the owner's
 * edit, a masternode's answer and the vote. Opened from the listing with
 * `proposalId`; the field stays editable.
 */
import React, { useState } from 'react';
import {
  castMultipleChoiceProposalVote,
  castMultipleChoiceProposalVoteWithWaitResult,
  editMultipleChoiceProposal,
  editMultipleChoiceProposalWithWaitResult,
  enterMultipleChoiceProposalChoice,
  enterMultipleChoiceProposalChoiceWithWaitResult,
  fetchMultipleChoiceProposal,
  multipleChoiceProposalChoiceFundToJoin,
  multipleChoiceProposalKeptChoice,
  multipleChoiceProposalMasternodeVote,
  multipleChoiceProposalVote,
} from '@dashevo/react-native-sdk';
import type {
  MultipleChoiceProposal,
  MultipleChoiceProposalEdit,
  MultipleChoiceProposalVote,
  MultipleChoiceVoteChoice,
  ProposalChoiceParams,
  ProposalDescriptionDocument,
  ProposalFieldChange,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { ChoiceField, Section, TextField } from '../../components/fields';
import { optionalText, withoutOmitted } from '../../inputs';
import type { ScreenProps } from '../../navigation/types';
import { useSession } from '../../session';
import { Rows } from './Rows';
import { dateText } from './support';
import { EMPTY_VOTER, VoterFields, voterArg } from './voters';

const ANSWERS = ['choice', 'noneOfTheChoices', 'abstain'] as const;
const CHANGES = ['keep', 'set', 'remove'] as const;
type Change = (typeof CHANGES)[number];

/** A field change as typed: `set` carries the value. */
function changeOf<T>(kind: Change, value: T): ProposalFieldChange<T> {
  return kind === 'set' ? { kind: 'set', value } : { kind };
}

export function MultipleChoiceProposalDetailScreen({ params }: ScreenProps) {
  const { managerId, walletId, identityId } = useSession();
  const [proposalId, setProposalId] = useState(params.proposalId ?? '');
  const [proposal, setProposal] = useState<MultipleChoiceProposal | null>(null);
  const [vote, setVote] = useState<MultipleChoiceProposalVote | null>(null);
  const [answer, setAnswer] = useState<(typeof ANSWERS)[number]>('choice');
  const [choiceId, setChoiceId] = useState('');
  const [voter, setVoter] = useState(EMPTY_VOTER);
  const [choiceTitle, setChoiceTitle] = useState('');
  const [choiceDescription, setChoiceDescription] = useState('');
  const [editTitle, setEditTitle] = useState('');
  const [documentChange, setDocumentChange] = useState<Change>('keep');
  const [documentId, setDocumentId] = useState('');
  const [documentContractId, setDocumentContractId] = useState('');
  const [documentType, setDocumentType] = useState('');
  const [urlChange, setUrlChange] = useState<Change>('keep');
  const [url, setUrl] = useState('');

  const voteChoice = (): MultipleChoiceVoteChoice =>
    answer === 'choice' ? { kind: 'choice', choiceId } : { kind: answer };

  const edit = (): MultipleChoiceProposalEdit => {
    const document: ProposalDescriptionDocument = {
      id: documentId,
      contractId: documentContractId,
      documentType,
    };
    return withoutOmitted<MultipleChoiceProposalEdit>({
      title: optionalText(editTitle),
      descriptionDocument: changeOf(documentChange, document),
      url: changeOf(urlChange, url),
    });
  };

  const entered = (): ProposalChoiceParams =>
    withoutOmitted<ProposalChoiceParams>({
      title: choiceTitle,
      description: optionalText(choiceDescription),
    });

  return (
    <>
      <Section title="Proposal">
        <TextField
          testID="multipleChoiceProposal-proposalId-input"
          label="proposalId (base58)"
          value={proposalId}
          onChangeText={setProposalId}
        />
      </Section>

      <Action
        call="fetchMultipleChoiceProposal"
        note="Uses managerId. null when there is no such proposal."
        run={() => fetchMultipleChoiceProposal(managerId, proposalId)}
        onSuccess={setProposal}
      >
        {proposal === null || proposal === undefined ? null : (
          <Rows
            testID="fetchMultipleChoiceProposal"
            rows={[
              { title: proposal.title, detail: proposal.url ?? 'no url' },
              {
                title: proposal.open
                  ? 'Anyone may enter choices'
                  : 'Only the owner enters choices',
                detail: `owner ${proposal.ownerId}`,
              },
              ...(proposal.descriptionDocument === null
                ? []
                : [
                    {
                      title: `Describes: ${proposal.descriptionDocument.documentType}`,
                      detail: `${proposal.descriptionDocument.id} in ${proposal.descriptionDocument.contractId}`,
                    },
                  ]),
            ]}
          />
        )}
      </Action>

      <Action
        call="multipleChoiceProposalVote"
        note="Uses managerId. Every choice with its tally while the vote runs; tap one to vote for it below."
        run={() => multipleChoiceProposalVote(managerId, proposalId)}
        onSuccess={setVote}
      >
        {vote === null || vote === undefined ? null : (
          <>
            <Rows
              testID="multipleChoiceProposalVote"
              rows={vote.choices.map(entry => ({
                title: entry.choice?.title ?? entry.id,
                detail: `${entry.id} · votes ${
                  entry.voteTally ?? 'not reported'
                }`,
              }))}
              onPress={index => {
                setAnswer('choice');
                setChoiceId(vote.choices[index].id);
              }}
            />
            <Rows
              testID="multipleChoiceProposalVote-totals"
              rows={[
                {
                  title: `None of the choices ${
                    vote.noneOfTheChoicesVoteTally ?? '-'
                  } · abstain ${vote.abstainVoteTally ?? '-'}`,
                  detail:
                    vote.result === null
                      ? 'The vote runs'
                      : `Ended ${vote.result.outcome}${
                          vote.result.keptChoiceId === null
                            ? ''
                            : ` (${vote.result.keptChoiceId})`
                        } at ${dateText(vote.result.finalizationBlock.timeMs)}`,
                },
              ]}
            />
          </>
        )}
      </Action>

      <Action
        call="multipleChoiceProposalKeptChoice"
        note="Uses managerId. null while the vote runs, when it kept none, and when no choice was entered."
        run={() => multipleChoiceProposalKeptChoice(managerId, proposalId)}
      />

      <Action
        call="multipleChoiceProposalChoiceFundToJoin"
        note="Uses managerId. Credits a choice entered now pays; entering one reads and states it itself."
        run={() =>
          multipleChoiceProposalChoiceFundToJoin(managerId, proposalId)
        }
      />

      <Action
        call="enterMultipleChoiceProposalChoice"
        note="Uses managerId, walletId and identityId (the choice's owner). Pays the choice fund on top of the fees; the first choice opens the vote."
        run={() =>
          enterMultipleChoiceProposalChoice(
            managerId,
            walletId,
            identityId,
            proposalId,
            entered(),
          )
        }
      >
        <TextField
          testID="enterMultipleChoiceProposalChoice-title-input"
          label="title: the answer, in one line"
          value={choiceTitle}
          onChangeText={setChoiceTitle}
        />
        <TextField
          testID="enterMultipleChoiceProposalChoice-description-input"
          label="description (empty: left out)"
          value={choiceDescription}
          onChangeText={setChoiceDescription}
        />
      </Action>

      <Action
        call="enterMultipleChoiceProposalChoiceWithWaitResult"
        note="The same choice with the fields above, returning it with the evidence of its wait (one step, document_create). It is a choice of its own and pays the choice fund again: press one of the two."
        run={() => enterMultipleChoiceProposalChoiceWithWaitResult(managerId, walletId, identityId, proposalId, entered())}
      />

      <Action
        call="editMultipleChoiceProposal"
        note="Uses managerId, walletId and identityId (the owner). Platform takes an edit for two hours after the create, and never one that leaves neither a description document nor a url."
        run={() =>
          editMultipleChoiceProposal(
            managerId,
            walletId,
            identityId,
            proposalId,
            edit(),
          )
        }
      >
        <TextField
          testID="editMultipleChoiceProposal-title-input"
          label="title (empty: kept)"
          value={editTitle}
          onChangeText={setEditTitle}
        />
        <ChoiceField
          testID="editMultipleChoiceProposal-documentChange"
          label="descriptionDocument"
          options={CHANGES}
          value={documentChange}
          onChange={setDocumentChange}
        />
        <TextField
          testID="editMultipleChoiceProposal-documentId-input"
          label="descriptionDocument.id (base58, for set)"
          value={documentId}
          onChangeText={setDocumentId}
        />
        <TextField
          testID="editMultipleChoiceProposal-contractId-input"
          label="descriptionDocument.contractId (base58, for set)"
          value={documentContractId}
          onChangeText={setDocumentContractId}
        />
        <TextField
          testID="editMultipleChoiceProposal-documentType-input"
          label="descriptionDocument.documentType (for set)"
          value={documentType}
          onChangeText={setDocumentType}
        />
        <ChoiceField
          testID="editMultipleChoiceProposal-urlChange"
          label="url"
          options={CHANGES}
          value={urlChange}
          onChange={setUrlChange}
        />
        <TextField
          testID="editMultipleChoiceProposal-url-input"
          label="url (for set)"
          value={url}
          onChangeText={setUrl}
        />
      </Action>

      <Action
        call="editMultipleChoiceProposalWithWaitResult"
        note="The same edit with the fields above, returning the document's JSON with the evidence of its wait (one step, document_replace). Press one of the two."
        run={() => editMultipleChoiceProposalWithWaitResult(managerId, walletId, identityId, proposalId, edit())}
      />

      <VoterFields
        call="castMultipleChoiceProposalVote"
        voter={voter}
        onChange={setVoter}
      />

      <Action
        call="multipleChoiceProposalMasternodeVote"
        note="Uses managerId and the voter's proTxHash only: any masternode's answer can be read."
        run={() =>
          multipleChoiceProposalMasternodeVote(
            managerId,
            proposalId,
            voter.proTxHash,
          )
        }
      />

      <Action
        call="castMultipleChoiceProposalVote"
        note="Uses managerId and the voter above, signed with its stored voting key."
        run={() =>
          castMultipleChoiceProposalVote(
            managerId,
            proposalId,
            voteChoice(),
            voterArg(voter),
          )
        }
      >
        <ChoiceField
          testID="castMultipleChoiceProposalVote-answer"
          label="answer"
          options={ANSWERS}
          value={answer}
          onChange={setAnswer}
        />
        <TextField
          testID="castMultipleChoiceProposalVote-choiceId-input"
          label="choiceId (base58, for choice)"
          value={choiceId}
          onChangeText={setChoiceId}
        />
      </Action>

      <Action
        call="castMultipleChoiceProposalVoteWithWaitResult"
        note="The same vote with the answer and the voter above, returning the evidence of its wait: kind available with what the SDK verified (the receipt, the proof's guarantee and the state before the block), or the reason there is none, notWritten or unreadable. Either way the vote went through: do not vote again for it. It is a vote of its own: press one of the two."
        run={() =>
          castMultipleChoiceProposalVoteWithWaitResult(
            managerId,
            proposalId,
            voteChoice(),
            voterArg(voter),
          )
        }
      />
    </>
  );
}
