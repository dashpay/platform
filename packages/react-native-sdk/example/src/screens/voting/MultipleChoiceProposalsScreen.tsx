/**
 * Multiple choice proposals (protocol version 15), listed as both reference
 * apps list them (SwiftExampleApp `MultipleChoiceProposalsView`,
 * KotlinExampleApp `MultipleChoiceProposalsScreen`): the session identity's
 * own, or the newest, with the processing fee a new one costs. A row opens
 * the proposal, and "New proposal" opens the create form.
 */
import React, { useState } from 'react';
import {
  listMultipleChoiceProposalsByCreatedAt,
  listMultipleChoiceProposalsByOwner,
  multipleChoiceProposalProcessingFee,
} from '@dashevo/react-native-sdk';
import type {
  MultipleChoiceProposal,
  ProposalPageArgs,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Button, Section, TextField } from '../../components/fields';
import { numberArg, optionalText, withoutOmitted } from '../../inputs';
import { useNavigation } from '../../navigation/Navigator';
import { useSession } from '../../session';
import { Rows } from './Rows';
import { base58FromHex } from './support';

export function MultipleChoiceProposalsScreen() {
  const { managerId, identityId } = useSession();
  const { push } = useNavigation();
  const [limit, setLimit] = useState('');
  const [startAfter, setStartAfter] = useState('');
  const [ownerId, setOwnerId] = useState('');
  const [proposals, setProposals] = useState<readonly MultipleChoiceProposal[]>(
    [],
  );

  const page = (): ProposalPageArgs =>
    withoutOmitted<ProposalPageArgs>({
      limit: numberArg(limit),
      startAfter: optionalText(startAfter),
    });
  const show = (list: MultipleChoiceProposal[] | null) =>
    setProposals(list ?? []);

  return (
    <>
      <Section
        title="Paging"
        note="Shared by both listings. A page shorter than the limit is the last."
      >
        <TextField
          testID="multipleChoiceProposals-limit-input"
          label="limit (empty: Platform's cap)"
          value={limit}
          onChangeText={setLimit}
        />
        <TextField
          testID="multipleChoiceProposals-startAfter-input"
          label="startAfter (base58; empty: first page)"
          value={startAfter}
          onChangeText={setStartAfter}
        />
        <Button
          testID="multipleChoiceProposals-new-button"
          title="New proposal"
          onPress={() => push('multipleChoiceProposalCreate')}
        />
      </Section>

      <Action
        call="listMultipleChoiceProposalsByOwner"
        note="Uses managerId. ownerId empty: the session identity, in base58."
        run={() =>
          listMultipleChoiceProposalsByOwner(
            managerId,
            ownerId === '' ? base58FromHex(identityId) : ownerId,
            page(),
          )
        }
        onSuccess={show}
      >
        <TextField
          testID="listMultipleChoiceProposalsByOwner-ownerId-input"
          label="ownerId (base58; empty: the session identity)"
          value={ownerId}
          onChangeText={setOwnerId}
        />
      </Action>

      <Action
        call="listMultipleChoiceProposalsByCreatedAt"
        note="Uses managerId. Every proposal, newest first."
        run={() => listMultipleChoiceProposalsByCreatedAt(managerId, page())}
        onSuccess={show}
      />

      <Action
        call="multipleChoiceProposalProcessingFee"
        note="Uses managerId. Credits a new proposal adds to its processing fee, charged to the proposer."
        run={() => multipleChoiceProposalProcessingFee(managerId)}
      />

      <Section
        title="Proposals"
        note="The last listing's rows. Tap one to open it."
      >
        <Rows
          testID="multipleChoiceProposals"
          rows={proposals.map(proposal => ({
            title: proposal.title,
            detail: `${proposal.id} · ${
              proposal.open ? 'open to anyone' : 'owner enters choices'
            }`,
          }))}
          onPress={index =>
            push('multipleChoiceProposal', { proposalId: proposals[index].id })
          }
        />
      </Section>
    </>
  );
}
