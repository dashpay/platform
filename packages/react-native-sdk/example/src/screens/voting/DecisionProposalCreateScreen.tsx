/**
 * A new decision proposal, as both reference apps' create forms: the
 * question, its rule, and an end date the SDK adjusts first
 * (`decisionProposalEndDate`, whose answer fills `endDateMs`). The proposer
 * is the session identity, held by the session wallet; the create pays the
 * decision proposal fund (0.5 Dash) on top of the fees.
 */
import React, { useState } from 'react';
import {
  createDecisionProposal,
  createDecisionProposalWithWaitResult,
  decisionProposalEndDate,
} from '@dashevo/react-native-sdk';
import type {
  CreatedProposalDocument,
  DecisionProposalParams,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Button, Section, TextField } from '../../components/fields';
import { optionalText, requiredNumberArg, withoutOmitted } from '../../inputs';
import { useNavigation } from '../../navigation/Navigator';
import { useSession } from '../../session';
import { dateText, daysFromNowMs } from './support';

export function DecisionProposalCreateScreen() {
  const { managerId, walletId, identityId } = useSession();
  const { push } = useNavigation();
  const [days, setDays] = useState('14');
  const [requestedMs, setRequestedMs] = useState('');
  const [title, setTitle] = useState('');
  const [description, setDescription] = useState('');
  const [url, setUrl] = useState('');
  const [passPercent, setPassPercent] = useState('60');
  const [turnoutPercent, setTurnoutPercent] = useState('10');
  const [endDateMs, setEndDateMs] = useState('');
  const [created, setCreated] = useState<CreatedProposalDocument | null>(null);

  /** The proposal the fields describe, for both create buttons. */
  const params = () =>
    withoutOmitted<DecisionProposalParams>({
      title,
      description,
      url: optionalText(url),
      passPercent: requiredNumberArg(passPercent),
      minimumTurnoutPercent: requiredNumberArg(turnoutPercent),
      endDateMs,
    });

  return (
    <>
      <Action
        call="decisionProposalEndDate"
        note="Uses managerId. Platform takes an end date one to four weeks after the creating block; rs-sdk moves one near either edge inside. Fills endDateMs below."
        run={() => decisionProposalEndDate(managerId, requestedMs)}
        onSuccess={value => setEndDateMs(value ?? '')}
      >
        <TextField
          testID="decisionProposalEndDate-days-input"
          label="ends in days (app only: fills requestedEndDateMs)"
          value={days}
          onChangeText={setDays}
        />
        <Button
          testID="decisionProposalEndDate-fill-button"
          title="requestedEndDateMs: that many days from now"
          onPress={() => setRequestedMs(daysFromNowMs(days))}
        />
        <TextField
          testID="decisionProposalEndDate-requestedEndDateMs-input"
          label="requestedEndDateMs (ms since 1970)"
          value={requestedMs}
          onChangeText={setRequestedMs}
        />
      </Action>

      <Action
        call="createDecisionProposal"
        note="Uses managerId, walletId and identityId (the proposer). Pays the decision proposal fund (0.5 Dash) on top of the fees."
        run={() =>
          createDecisionProposal(
            managerId,
            walletId,
            identityId,
            params(),
          )
        }
        onSuccess={setCreated}
      >
        <TextField
          testID="createDecisionProposal-title-input"
          label="title: the question, in one line"
          value={title}
          onChangeText={setTitle}
        />
        <TextField
          testID="createDecisionProposal-description-input"
          label="description: what a yes and a no mean"
          value={description}
          onChangeText={setDescription}
        />
        <TextField
          testID="createDecisionProposal-url-input"
          label="url (empty: left out)"
          value={url}
          onChangeText={setUrl}
        />
        <TextField
          testID="createDecisionProposal-passPercent-input"
          label="passPercent (Platform takes 50 to 80)"
          value={passPercent}
          onChangeText={setPassPercent}
        />
        <TextField
          testID="createDecisionProposal-minimumTurnoutPercent-input"
          label="minimumTurnoutPercent (Platform takes 0 to 50)"
          value={turnoutPercent}
          onChangeText={setTurnoutPercent}
        />
        <TextField
          testID="createDecisionProposal-endDateMs-input"
          label={`endDateMs ${
            endDateMs === '' ? '' : `(${dateText(endDateMs)})`
          }`}
          value={endDateMs}
          onChangeText={setEndDateMs}
        />
      </Action>

      <Action
        call="createDecisionProposalWithWaitResult"
        note="The same create with the fields above, returning the proposal with the evidence of its wait (one step, document_create). It is a proposal of its own and pays its fund again: press one of the two."
        run={() => createDecisionProposalWithWaitResult(managerId, walletId, identityId, params())}
        onSuccess={written => setCreated(written.value)}
      />

      {created === null || created === undefined ? null : (
        <Section
          title="Proposal created"
          note="A create that rejects with delivery maybeSent may still have gone through, with the fund paid: do not create it again."
        >
          <Button
            testID="createDecisionProposal-show-button"
            title={`Open ${created.id}`}
            onPress={() => push('decisionProposal', { proposalId: created.id })}
          />
        </Section>
      )}
    </>
  );
}
