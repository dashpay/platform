/**
 * The token queries of the reference apps' query lists (Settings > Platform
 * queries). Each resolves with the SDK's JSON as text, shown as it came.
 * Ids are typed as hex; lists are comma-separated.
 */
import React, { useState } from 'react';
import {
  getIdentitiesTokenBalances,
  getIdentitiesTokenInfos,
  getIdentityTokenBalances,
  getIdentityTokenInfos,
  getTokenDirectPurchasePrices,
  getTokenPerpetualDistributionLastClaim,
  getTokenPreProgrammedDistributions,
  getTokenStatuses,
  getTokenTotalSupply,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { ChoiceField, Section, TextField } from '../../components/fields';
import { numberArg, optionalText } from '../../inputs';
import { useSession } from '../../session';

/** Comma-separated ids; empty text is the empty list. */
function idList(text: string): string[] {
  return text.trim() === '' ? [] : text.split(',').map(part => part.trim());
}

export function TokenQueriesScreen() {
  const { managerId, identityId } = useSession();
  const [tokenId, setTokenId] = useState('');
  const [tokenIds, setTokenIds] = useState('');
  const [identityIds, setIdentityIds] = useState('');
  const [infosTokenIds, setInfosTokenIds] = useState('');
  const [startTimeMs, setStartTimeMs] = useState('');
  const [startRecipient, setStartRecipient] = useState('');
  const [included, setIncluded] = useState<'omitted' | 'true' | 'false'>(
    'omitted',
  );
  const [limit, setLimit] = useState('');

  return (
    <>
      <Section
        title="Shared fields"
        note="Uses managerId; identity queries use the session's identityId."
        testID="tokenQueries-section"
      >
        <TextField
          testID="tokenQueries-tokenId-input"
          label="tokenId (hex): one token"
          value={tokenId}
          onChangeText={setTokenId}
        />
        <TextField
          testID="tokenQueries-tokenIds-input"
          label="tokenIds (comma-separated hex): several tokens"
          value={tokenIds}
          onChangeText={setTokenIds}
        />
        <TextField
          testID="tokenQueries-identityIds-input"
          label="identityIds (comma-separated hex): several identities"
          value={identityIds}
          onChangeText={setIdentityIds}
        />
      </Section>

      <Action
        call="getIdentityTokenBalances"
        run={() => getIdentityTokenBalances(managerId, identityId, idList(tokenIds))}
      />
      <Action
        call="getIdentitiesTokenBalances"
        note="iOS leaves out identities that never held the token; Android gives them null."
        run={() => getIdentitiesTokenBalances(managerId, idList(identityIds), tokenId)}
      />
      <Action
        call="getIdentityTokenInfos"
        note="Both platforms refuse it without tokenIds, and with a limit or offset."
        run={() =>
          getIdentityTokenInfos(managerId, {
            identityId,
            tokenIds: infosTokenIds === '' ? undefined : idList(infosTokenIds),
          })
        }
      >
        <TextField
          testID="getIdentityTokenInfos-tokenIds-input"
          label="tokenIds (empty: left out)"
          value={infosTokenIds}
          onChangeText={setInfosTokenIds}
        />
      </Action>
      <Action
        call="getIdentitiesTokenInfos"
        run={() => getIdentitiesTokenInfos(managerId, idList(identityIds), tokenId)}
      />
      <Action
        call="getTokenStatuses"
        run={() => getTokenStatuses(managerId, idList(tokenIds))}
      />
      <Action
        call="getTokenDirectPurchasePrices"
        run={() => getTokenDirectPurchasePrices(managerId, idList(tokenIds))}
      />
      <Action
        call="getTokenPerpetualDistributionLastClaim"
        run={() =>
          getTokenPerpetualDistributionLastClaim(managerId, identityId, tokenId)
        }
      />
      <Action
        call="getTokenTotalSupply"
        run={() => getTokenTotalSupply(managerId, tokenId)}
      />
      <Action
        call="getTokenPreProgrammedDistributions"
        note="Empty fields are left out: the SDKs' defaults apply."
        run={() =>
          getTokenPreProgrammedDistributions(managerId, {
            tokenId,
            startTimeMs: optionalText(startTimeMs),
            startRecipient: optionalText(startRecipient),
            startRecipientIncluded:
              included === 'omitted' ? undefined : included === 'true',
            limit: numberArg(limit),
          })
        }
      >
        <TextField
          testID="getTokenPreProgrammedDistributions-startTimeMs-input"
          label="startTimeMs"
          value={startTimeMs}
          onChangeText={setStartTimeMs}
        />
        <TextField
          testID="getTokenPreProgrammedDistributions-startRecipient-input"
          label="startRecipient (hex)"
          value={startRecipient}
          onChangeText={setStartRecipient}
        />
        <ChoiceField
          testID="getTokenPreProgrammedDistributions-startRecipientIncluded"
          label="startRecipientIncluded"
          options={['omitted', 'true', 'false'] as const}
          value={included}
          onChange={setIncluded}
        />
        <TextField
          testID="getTokenPreProgrammedDistributions-limit-input"
          label="limit"
          value={limit}
          onChangeText={setLimit}
        />
      </Action>
    </>
  );
}
