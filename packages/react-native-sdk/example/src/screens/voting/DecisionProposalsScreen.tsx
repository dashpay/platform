/**
 * Decision proposals (protocol version 15), listed as both reference apps
 * list them (SwiftExampleApp `DecisionProposalsView`, KotlinExampleApp
 * `DecisionProposalsScreen`): open ones by end date from now, the session
 * identity's own, or the newest. Each listing pages with `startAfter`; a row
 * opens the proposal, and "New proposal" opens the create form.
 */
import React, { useState } from 'react';
import {
  listDecisionProposalsByCreatedAt,
  listDecisionProposalsByEndDate,
  listDecisionProposalsByOwner,
} from '@dashevo/react-native-sdk';
import type {
  DecisionProposal,
  ProposalPageArgs,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Button, Section, TextField } from '../../components/fields';
import { numberArg, optionalText, withoutOmitted } from '../../inputs';
import { useNavigation } from '../../navigation/Navigator';
import { useSession } from '../../session';
import { Rows } from './Rows';
import { base58FromHex, dateText, nowMs } from './support';

export function DecisionProposalsScreen() {
  const { managerId, identityId } = useSession();
  const { push } = useNavigation();
  const [limit, setLimit] = useState('');
  const [startAfter, setStartAfter] = useState('');
  const [fromMs, setFromMs] = useState('');
  const [toMs, setToMs] = useState('');
  const [ownerId, setOwnerId] = useState('');
  const [proposals, setProposals] = useState<readonly DecisionProposal[]>([]);

  const page = (): ProposalPageArgs =>
    withoutOmitted<ProposalPageArgs>({
      limit: numberArg(limit),
      startAfter: optionalText(startAfter),
    });
  const show = (list: DecisionProposal[] | null) => setProposals(list ?? []);

  return (
    <>
      <Section
        title="Paging"
        note="Shared by the three listings. A page shorter than the limit is the last; to read the next, put the last row's id in startAfter."
      >
        <TextField
          testID="decisionProposals-limit-input"
          label="limit (empty: Platform's cap)"
          value={limit}
          onChangeText={setLimit}
        />
        <TextField
          testID="decisionProposals-startAfter-input"
          label="startAfter (base58; empty: first page)"
          value={startAfter}
          onChangeText={setStartAfter}
        />
        <Button
          testID="decisionProposals-new-button"
          title="New proposal"
          onPress={() => push('decisionProposalCreate')}
        />
      </Section>

      <Action
        call="listDecisionProposalsByEndDate"
        note="Uses managerId. Open proposals: fromMs now (empty: no bound), closing soonest first."
        run={() =>
          listDecisionProposalsByEndDate(
            managerId,
            withoutOmitted({
              ...page(),
              fromMs: optionalText(fromMs),
              toMs: optionalText(toMs),
            }),
          )
        }
        onSuccess={show}
      >
        <TextField
          testID="listDecisionProposalsByEndDate-fromMs-input"
          label="fromMs (ms since 1970; empty: no lower bound)"
          value={fromMs}
          onChangeText={setFromMs}
        />
        <Button
          testID="listDecisionProposalsByEndDate-now-button"
          title="fromMs: now (the open proposals)"
          onPress={() => setFromMs(nowMs())}
        />
        <TextField
          testID="listDecisionProposalsByEndDate-toMs-input"
          label="toMs (empty: no upper bound)"
          value={toMs}
          onChangeText={setToMs}
        />
      </Action>

      <Action
        call="listDecisionProposalsByOwner"
        note="Uses managerId. ownerId empty: the session identity, in base58."
        run={() =>
          listDecisionProposalsByOwner(
            managerId,
            ownerId === '' ? base58FromHex(identityId) : ownerId,
            page(),
          )
        }
        onSuccess={show}
      >
        <TextField
          testID="listDecisionProposalsByOwner-ownerId-input"
          label="ownerId (base58; empty: the session identity)"
          value={ownerId}
          onChangeText={setOwnerId}
        />
      </Action>

      <Action
        call="listDecisionProposalsByCreatedAt"
        note="Uses managerId. Every proposal, newest first."
        run={() => listDecisionProposalsByCreatedAt(managerId, page())}
        onSuccess={show}
      />

      <Section
        title="Proposals"
        note="The last listing's rows. Tap one to open it."
      >
        <Rows
          testID="decisionProposals"
          rows={proposals.map(proposal => ({
            title: proposal.title,
            detail: `${proposal.id} · ends ${dateText(
              proposal.endDateMs,
            )} · pass ${proposal.passPercent}% · turnout ${
              proposal.minimumTurnoutPercent
            }%`,
          }))}
          onPress={index =>
            push('decisionProposal', { proposalId: proposals[index].id })
          }
        />
      </Section>
    </>
  );
}
