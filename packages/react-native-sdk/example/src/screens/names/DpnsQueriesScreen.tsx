/**
 * The DPNS queries of the reference apps' Platform Queries screens, with the
 * DPNS test screen's lookups (search by prefix and the usernames of an
 * identity; its availability check is the Register name screen's
 * `dpnsCheckAvailability`). Identity ids here are base58, as both SDKs take
 * and return them for these queries.
 *
 * The contest queries of any contested resource (identity votes, vote polls
 * by end date) are on the voting screens.
 */
import React, { useState } from 'react';
import {
  dpnsGetAllContestedUsernames,
  dpnsGetContestedVoteState,
  dpnsGetContestedVotersForIdentity,
  dpnsGetUsernames,
  dpnsResolve,
  dpnsSearch,
} from '@dashevo/react-native-sdk';
import type { DpnsUsername } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Section, TextField } from '../../components/fields';
import { numberArg, optionalText, requiredNumberArg } from '../../inputs';
import { useNavigation } from '../../navigation/Navigator';
import { useSession } from '../../session';
import { Rows, shortId } from './Rows';

function usernameRows(rows: DpnsUsername[] | undefined) {
  return rows?.map(row => ({
    title: row.fullName,
    detail: `owner ${shortId(row.ownerId)}${row.recordsIdentityId === null ? '' : `, resolves to ${shortId(row.recordsIdentityId)}`}`,
  }));
}

export function DpnsQueriesScreen() {
  const { managerId } = useSession();
  const { push } = useNavigation();

  const [usernamesIdentityId, setUsernamesIdentityId] = useState('');
  const [usernamesLimit, setUsernamesLimit] = useState('');
  const [usernames, setUsernames] = useState<DpnsUsername[]>();

  const [resolveName, setResolveName] = useState('');

  const [searchPrefix, setSearchPrefix] = useState('');
  const [searchLimit, setSearchLimit] = useState('');
  const [found, setFound] = useState<DpnsUsername[]>();

  const [contestedLimit, setContestedLimit] = useState('');
  const [contestedStartAfter, setContestedStartAfter] = useState('');
  const [contestedLabels, setContestedLabels] = useState<string[]>();

  const [voteStateName, setVoteStateName] = useState('');
  const [voteStateLimit, setVoteStateLimit] = useState('');

  const [votersName, setVotersName] = useState('');
  const [votersContestantId, setVotersContestantId] = useState('');
  const [votersLimit, setVotersLimit] = useState('');

  return (
    <>
      <Section
        title="DPNS queries"
        note="Read from Platform with proof; no wallet needed. Identity ids are base58."
      />

      <Action
        call="dpnsGetUsernames"
        note="Uses managerId. The names an identity owns or that point at it."
        run={() => dpnsGetUsernames(managerId, usernamesIdentityId, numberArg(usernamesLimit))}
        onSuccess={rows => setUsernames(Array.isArray(rows) ? rows : undefined)}
      >
        <TextField
          testID="dpnsGetUsernames-identityId-input"
          label="identityId (base58)"
          value={usernamesIdentityId}
          onChangeText={setUsernamesIdentityId}
        />
        <TextField
          testID="dpnsGetUsernames-limit-input"
          label="limit (empty: the SDK's default, 10)"
          value={usernamesLimit}
          onChangeText={setUsernamesLimit}
        />
        <Rows testID="dpnsGetUsernames" empty="No names." rows={usernameRows(usernames)} />
      </Action>

      <Action
        call="dpnsResolve"
        note="Uses managerId. The identity a name resolves to, in base58; an unregistered name is an error."
        run={() => dpnsResolve(managerId, resolveName)}
      >
        <TextField
          testID="dpnsResolve-name-input"
          label="name"
          value={resolveName}
          onChangeText={setResolveName}
          placeholder="alice or alice.dash"
        />
      </Action>

      <Action
        call="dpnsSearch"
        note="Uses managerId. Registered names starting with the prefix."
        run={() => dpnsSearch(managerId, searchPrefix, numberArg(searchLimit))}
        onSuccess={rows => setFound(Array.isArray(rows) ? rows : undefined)}
      >
        <TextField
          testID="dpnsSearch-prefix-input"
          label="prefix"
          value={searchPrefix}
          onChangeText={setSearchPrefix}
          placeholder="ali"
        />
        <TextField
          testID="dpnsSearch-limit-input"
          label="limit (empty: the SDK's default, 10)"
          value={searchLimit}
          onChangeText={setSearchLimit}
        />
        <Rows testID="dpnsSearch" empty="No names." rows={usernameRows(found)} />
      </Action>

      <Action
        call="dpnsGetAllContestedUsernames"
        note="Uses managerId. Tap a label for its contest and votes."
        run={() =>
          dpnsGetAllContestedUsernames(managerId, requiredNumberArg(contestedLimit), optionalText(contestedStartAfter))
        }
        onSuccess={labels => setContestedLabels(Array.isArray(labels) ? labels : undefined)}
      >
        <TextField
          testID="dpnsGetAllContestedUsernames-limit-input"
          label="limit (0: every label)"
          value={contestedLimit}
          onChangeText={setContestedLimit}
        />
        <TextField
          testID="dpnsGetAllContestedUsernames-startAfter-input"
          label="startAfter (a normalized label, exclusive)"
          value={contestedStartAfter}
          onChangeText={setContestedStartAfter}
        />
        <Rows
          testID="dpnsGetAllContestedUsernames"
          empty="No contested names."
          rows={contestedLabels?.map(label => ({
            title: label,
            onPress: () => push('contestDetail', { label }),
          }))}
        />
      </Action>

      <Action
        call="dpnsGetContestedVoteState"
        note="Uses managerId."
        run={() => dpnsGetContestedVoteState(managerId, voteStateName, numberArg(voteStateLimit))}
      >
        <TextField
          testID="dpnsGetContestedVoteState-name-input"
          label="name"
          value={voteStateName}
          onChangeText={setVoteStateName}
          placeholder="alice or alice.dash"
        />
        <TextField
          testID="dpnsGetContestedVoteState-limit-input"
          label="limit (empty: the SDK's default, 100; 0: every contender)"
          value={voteStateLimit}
          onChangeText={setVoteStateLimit}
        />
      </Action>

      <Action
        call="dpnsGetContestedVotersForIdentity"
        note="Uses managerId. Live contests only."
        run={() =>
          dpnsGetContestedVotersForIdentity(managerId, votersName, votersContestantId, numberArg(votersLimit))
        }
      >
        <TextField
          testID="dpnsGetContestedVotersForIdentity-name-input"
          label="name"
          value={votersName}
          onChangeText={setVotersName}
        />
        <TextField
          testID="dpnsGetContestedVotersForIdentity-contestantId-input"
          label="contestantId (base58)"
          value={votersContestantId}
          onChangeText={setVotersContestantId}
        />
        <TextField
          testID="dpnsGetContestedVotersForIdentity-limit-input"
          label="limit (empty or 0: every voter)"
          value={votersLimit}
          onChangeText={setVotersLimit}
        />
      </Action>
    </>
  );
}
