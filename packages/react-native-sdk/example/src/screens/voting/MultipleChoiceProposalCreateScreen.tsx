/**
 * A new multiple choice proposal, as both reference apps' create forms: the
 * question, a description document and a url (Platform wants at least one),
 * and whether anyone may enter choices. The proposer is the session
 * identity, held by the session wallet; Platform charges the processing fee.
 */
import React, { useState } from 'react';
import { createMultipleChoiceProposal, createMultipleChoiceProposalWithWaitResult } from '@dashevo/react-native-sdk';
import type {
  CreatedProposalDocument,
  MultipleChoiceProposalParams,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import {
  Button,
  ChoiceField,
  Section,
  TextField,
} from '../../components/fields';
import { optionalText, withoutOmitted } from '../../inputs';
import { useNavigation } from '../../navigation/Navigator';
import { useSession } from '../../session';

const OPEN = ['anyone', 'ownerOnly'] as const;

export function MultipleChoiceProposalCreateScreen() {
  const { managerId, walletId, identityId } = useSession();
  const { push } = useNavigation();
  const [title, setTitle] = useState('');
  const [url, setUrl] = useState('');
  const [documentId, setDocumentId] = useState('');
  const [contractId, setContractId] = useState('');
  const [documentType, setDocumentType] = useState('');
  const [open, setOpen] = useState<(typeof OPEN)[number]>('anyone');
  const [created, setCreated] = useState<CreatedProposalDocument | null>(null);

  const params = (): MultipleChoiceProposalParams =>
    withoutOmitted<MultipleChoiceProposalParams>({
      title,
      descriptionDocument:
        documentId === '' && contractId === '' && documentType === ''
          ? undefined
          : { id: documentId, contractId, documentType },
      url: optionalText(url),
      open: open === 'anyone',
    });

  return (
    <>
      <Action
        call="createMultipleChoiceProposal"
        note="Uses managerId, walletId and identityId (the proposer). Platform charges the processing fee on top of the fees."
        run={() =>
          createMultipleChoiceProposal(
            managerId,
            walletId,
            identityId,
            params(),
          )
        }
        onSuccess={setCreated}
      >
        <TextField
          testID="createMultipleChoiceProposal-title-input"
          label="title: the question, in one line"
          value={title}
          onChangeText={setTitle}
        />
        <TextField
          testID="createMultipleChoiceProposal-url-input"
          label="url (empty: left out)"
          value={url}
          onChangeText={setUrl}
        />
        <TextField
          testID="createMultipleChoiceProposal-documentId-input"
          label="descriptionDocument.id (base58; all three empty: left out)"
          value={documentId}
          onChangeText={setDocumentId}
        />
        <TextField
          testID="createMultipleChoiceProposal-contractId-input"
          label="descriptionDocument.contractId (base58)"
          value={contractId}
          onChangeText={setContractId}
        />
        <TextField
          testID="createMultipleChoiceProposal-documentType-input"
          label="descriptionDocument.documentType"
          value={documentType}
          onChangeText={setDocumentType}
        />
        <ChoiceField
          testID="createMultipleChoiceProposal-open"
          label="who enters choices (never changes)"
          options={OPEN}
          value={open}
          onChange={setOpen}
        />
      </Action>

      <Action
        call="createMultipleChoiceProposalWithWaitResult"
        note="The same create with the fields above, returning the proposal with the evidence of its wait (one step, document_create). It is a proposal of its own and pays again: press one of the two."
        run={() => createMultipleChoiceProposalWithWaitResult(managerId, walletId, identityId, params())}
        onSuccess={written => setCreated(written.value)}
      />

      {created === null || created === undefined ? null : (
        <Section title="Proposal created">
          <Button
            testID="createMultipleChoiceProposal-show-button"
            title={`Open ${created.id}`}
            onPress={() =>
              push('multipleChoiceProposal', { proposalId: created.id })
            }
          />
        </Section>
      )}
    </>
  );
}
