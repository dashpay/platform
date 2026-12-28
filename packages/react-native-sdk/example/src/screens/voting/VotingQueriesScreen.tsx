/**
 * The voting rows of Settings > Platform queries in both reference apps:
 * contested resources, a poll's vote state and the voters for a contender,
 * a masternode identity's votes, and vote polls by end date. The poll fields
 * start at the DPNS name poll; a contest screen opens this one with its
 * normalized label (`label`). Results are the SDK's JSON text (`null` on
 * Android when the SDK has no data), shown as it came.
 */
import React, { useState } from 'react';
import {
  contestedResourceIdentityVotes,
  contestedResourceVotersForIdentity,
  contestedResourceVoteState,
  contestedResources,
  votePollsByEndDate,
} from '@dashevo/react-native-sdk';
import type {
  ContestedResourceIdentityVotesArgs,
  ContestedResourceResultType,
  ContestedResourcesArgs,
  ContestedResourceVotersForIdentityArgs,
  ContestedResourceVoteStateArgs,
  VotePollsByEndDateArgs,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { ChoiceField, Section, TextField } from '../../components/fields';
import { jsonArg, numberArg, optionalText, withoutOmitted } from '../../inputs';
import type { ScreenProps } from '../../navigation/types';
import { useSession } from '../../session';
import { DPNS_POLL } from './support';

const ORDERS = ['ascending', 'descending'] as const;
const RESULT_TYPES: readonly ContestedResourceResultType[] = [
  'documents',
  'vote_tally',
  'documents_and_vote_tally',
];
const YES_NO = ['yes', 'no'] as const;

export function VotingQueriesScreen({ params }: ScreenProps) {
  const { managerId } = useSession();
  const [contractId, setContractId] = useState<string>(
    DPNS_POLL.dataContractId,
  );
  const [documentType, setDocumentType] = useState<string>(
    DPNS_POLL.documentTypeName,
  );
  const [indexName, setIndexName] = useState<string>(DPNS_POLL.indexName);
  const [indexValues, setIndexValues] = useState(
    JSON.stringify(
      params.label === undefined
        ? [DPNS_POLL.parentDomain]
        : [DPNS_POLL.parentDomain, params.label],
    ),
  );
  const [order, setOrder] = useState<(typeof ORDERS)[number]>('ascending');
  const [limit, setLimit] = useState('');
  const [startIndexValues, setStartIndexValues] = useState(
    JSON.stringify([DPNS_POLL.parentDomain]),
  );
  const [endIndexValues, setEndIndexValues] = useState('');
  const [resultType, setResultType] = useState<ContestedResourceResultType>(
    'documents_and_vote_tally',
  );
  const [lockedAndAbstaining, setLockedAndAbstaining] =
    useState<(typeof YES_NO)[number]>('yes');
  const [contestantId, setContestantId] = useState('');
  const [identityId, setIdentityId] = useState('');
  const [startAfter, setStartAfter] = useState('');
  const [startTimeMs, setStartTimeMs] = useState('');
  const [endTimeMs, setEndTimeMs] = useState('');

  const orderAscending = order === 'ascending';
  const poll = {
    dataContractId: contractId,
    documentTypeName: documentType,
    indexName,
    indexValues: jsonArg(indexValues) as string[],
  };

  return (
    <>
      <Section
        title="Poll and paging"
        note="Shared by the queries below. Index values are a JSON array of strings, each encoded as the SDKs read them: a text value starting with 0x or a backslash gets one backslash in front (contestedIndexValueText)."
      >
        <TextField
          testID="votingQueries-dataContractId-input"
          label="dataContractId (base58; DPNS)"
          value={contractId}
          onChangeText={setContractId}
        />
        <TextField
          testID="votingQueries-documentTypeName-input"
          label="documentTypeName"
          value={documentType}
          onChangeText={setDocumentType}
        />
        <TextField
          testID="votingQueries-indexName-input"
          label="indexName"
          value={indexName}
          onChangeText={setIndexName}
        />
        <TextField
          testID="votingQueries-indexValues-input"
          label='indexValues (JSON; a DPNS poll: ["dash", "<normalized label>"])'
          value={indexValues}
          onChangeText={setIndexValues}
        />
        <ChoiceField
          testID="votingQueries-order"
          label="order"
          options={ORDERS}
          value={order}
          onChange={setOrder}
        />
        <TextField
          testID="votingQueries-limit-input"
          label="limit or count (empty: the SDK's default)"
          value={limit}
          onChangeText={setLimit}
        />
      </Section>

      <Action
        call="contestedResources"
        note={
          'Uses managerId. The values of the first index property startIndexValues leaves open; for DPNS names start at ["dash"].'
        }
        run={() =>
          contestedResources(
            managerId,
            withoutOmitted<ContestedResourcesArgs>({
              dataContractId: contractId,
              documentTypeName: documentType,
              indexName,
              startIndexValues: jsonArg(startIndexValues) as
                | string[]
                | undefined,
              endIndexValues: jsonArg(endIndexValues) as string[] | undefined,
              limit: numberArg(limit),
              orderAscending,
            }),
          )
        }
      >
        <TextField
          testID="contestedResources-startIndexValues-input"
          label="startIndexValues (JSON; empty: left out)"
          value={startIndexValues}
          onChangeText={setStartIndexValues}
        />
        <TextField
          testID="contestedResources-endIndexValues-input"
          label="endIndexValues (JSON; empty: left out)"
          value={endIndexValues}
          onChangeText={setEndIndexValues}
        />
      </Action>

      <Action
        call="contestedResourceVoteState"
        note="Uses managerId and the poll above. A finished contest's record is read only with a tally-bearing result type."
        run={() =>
          contestedResourceVoteState(
            managerId,
            withoutOmitted<ContestedResourceVoteStateArgs>({
              ...poll,
              resultType,
              allowIncludeLockedAndAbstainingVoteTally:
                lockedAndAbstaining === 'yes',
              count: numberArg(limit),
            }),
          )
        }
      >
        <ChoiceField
          testID="contestedResourceVoteState-resultType"
          label="resultType"
          options={RESULT_TYPES}
          value={resultType}
          onChange={setResultType}
        />
        <ChoiceField
          testID="contestedResourceVoteState-allowIncludeLockedAndAbstainingVoteTally"
          label="allowIncludeLockedAndAbstainingVoteTally"
          options={YES_NO}
          value={lockedAndAbstaining}
          onChange={setLockedAndAbstaining}
        />
      </Action>

      <Action
        call="contestedResourceVotersForIdentity"
        note="Uses managerId and the poll above. Live votes only: a finished contest returns none."
        run={() =>
          contestedResourceVotersForIdentity(
            managerId,
            withoutOmitted<ContestedResourceVotersForIdentityArgs>({
              ...poll,
              contestantId,
              count: numberArg(limit),
              orderAscending,
            }),
          )
        }
      >
        <TextField
          testID="contestedResourceVotersForIdentity-contestantId-input"
          label="contestantId (base58)"
          value={contestantId}
          onChangeText={setContestantId}
        />
      </Action>

      <Action
        call="contestedResourceIdentityVotes"
        note="Uses managerId. The votes a masternode's voter identity cast."
        run={() =>
          contestedResourceIdentityVotes(
            managerId,
            withoutOmitted<ContestedResourceIdentityVotesArgs>({
              identityId,
              limit: numberArg(limit),
              startAfter: optionalText(startAfter),
              orderAscending,
            }),
          )
        }
      >
        <TextField
          testID="contestedResourceIdentityVotes-identityId-input"
          label="identityId (base58)"
          value={identityId}
          onChangeText={setIdentityId}
        />
        <TextField
          testID="contestedResourceIdentityVotes-startAfter-input"
          label="startAfter (the last vote_poll_id; empty: first page)"
          value={startAfter}
          onChangeText={setStartAfter}
        />
      </Action>

      <Action
        call="votePollsByEndDate"
        note="Uses managerId. Bounds included; empty: no bound. Next page: the last timestamp as startTimeMs (endTimeMs when descending); its polls come again. A page of that timestamp alone: raise the limit, up to 100."
        run={() =>
          votePollsByEndDate(
            managerId,
            withoutOmitted<VotePollsByEndDateArgs>({
              startTimeMs: optionalText(startTimeMs),
              endTimeMs: optionalText(endTimeMs),
              limit: numberArg(limit),
              orderAscending,
            }),
          )
        }
      >
        <TextField
          testID="votePollsByEndDate-startTimeMs-input"
          label="startTimeMs (ms since 1970; empty: left out)"
          value={startTimeMs}
          onChangeText={setStartTimeMs}
        />
        <TextField
          testID="votePollsByEndDate-endTimeMs-input"
          label="endTimeMs (empty: left out)"
          value={endTimeMs}
          onChangeText={setEndTimeMs}
        />
      </Action>
    </>
  );
}
