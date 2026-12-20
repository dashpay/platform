/**
 * A token's history, as SwiftExampleApp's token history screen (iOS only:
 * the Kotlin SDK has no token history): events of one kind by date, by an
 * identity that caused or is named by them, pauses and resumptions, and the
 * updates of one configuration item; and which reads the contract has an
 * index for. A page's `nextStartAfter` fills `startAfter` for the next page.
 */
import React, { useState } from 'react';
import {
  tokenConfigUpdateHistory,
  tokenEmergencyActionHistory,
  tokenHistory,
  tokenHistoryByIdentity,
  tokenHistoryKindIndexes,
} from '@dashevo/react-native-sdk';
import type {
  TokenHistoryKind,
  TokenHistoryPage,
  TokenHistoryRole,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { ChoiceField, Section, TextField } from '../../components/fields';
import { numberArg, optionalText, requiredNumberArg } from '../../inputs';
import type { ScreenProps } from '../../navigation/types';
import { useSession } from '../../session';
import { Rows, short } from './shared';

const KINDS: readonly TokenHistoryKind[] = [
  'mint',
  'burn',
  'transfer',
  'claim',
  'directPricing',
  'directPurchase',
  'freeze',
  'unfreeze',
  'destroyFrozenFunds',
  'emergencyAction',
  'configUpdate',
];
const ROLES: readonly TokenHistoryRole[] = ['actor', 'subject'];

export function TokenHistoryScreen({ params }: ScreenProps) {
  const { managerId, walletId, identityId } = useSession();
  const [tokenId, setTokenId] = useState(params.tokenId ?? '');
  const [kind, setKind] = useState<TokenHistoryKind>('transfer');
  const [role, setRole] = useState<TokenHistoryRole>('actor');
  const [action, setAction] = useState<'pause' | 'resume'>('pause');
  const [changeItemType, setChangeItemType] = useState('');
  const [startAfter, setStartAfter] = useState('');
  const [limit, setLimit] = useState('');
  const [page, setPage] = useState<TokenHistoryPage | null>(null);

  const paging = () => ({
    startAfter: optionalText(startAfter),
    limit: numberArg(limit),
  });
  const show = (result: TokenHistoryPage | null) => {
    setPage(result);
    setStartAfter(result?.nextStartAfter ?? '');
  };

  return (
    <>
      <Section
        title="Every read"
        note="Uses managerId and walletId. iOS only."
        testID="tokenHistory-section"
      >
        <TextField
          testID="tokenHistory-tokenId-input"
          label="tokenId (hex, as calculateTokenId gives it)"
          value={tokenId}
          onChangeText={setTokenId}
        />
        <ChoiceField
          testID="tokenHistory-kind"
          label="kind"
          options={KINDS}
          value={kind}
          onChange={setKind}
        />
        <TextField
          testID="tokenHistory-startAfter-input"
          label="startAfter (empty: the newest page)"
          value={startAfter}
          onChangeText={setStartAfter}
        />
        <TextField
          testID="tokenHistory-limit-input"
          label="limit (empty: the SDK's default)"
          value={limit}
          onChangeText={setLimit}
        />
      </Section>

      <Action
        call="tokenHistory"
        run={() => tokenHistory(managerId, walletId, { tokenId, kind, ...paging() })}
        onSuccess={show}
      />
      <Action
        call="tokenHistoryByIdentity"
        note="Uses the session's identityId."
        run={() =>
          tokenHistoryByIdentity(managerId, walletId, {
            tokenId,
            kind,
            role,
            identityId,
            ...paging(),
          })
        }
        onSuccess={show}
      >
        <ChoiceField
          testID="tokenHistoryByIdentity-role"
          label="role"
          options={ROLES}
          value={role}
          onChange={setRole}
        />
      </Action>
      <Action
        call="tokenEmergencyActionHistory"
        run={() =>
          tokenEmergencyActionHistory(managerId, walletId, {
            tokenId,
            action,
            ...paging(),
          })
        }
        onSuccess={show}
      >
        <ChoiceField
          testID="tokenEmergencyActionHistory-action"
          label="action"
          options={['pause', 'resume'] as const}
          value={action}
          onChange={setAction}
        />
      </Action>
      <Action
        call="tokenConfigUpdateHistory"
        run={() =>
          tokenConfigUpdateHistory(managerId, walletId, {
            tokenId,
            changeItemType: requiredNumberArg(changeItemType),
            ...paging(),
          })
        }
        onSuccess={show}
      >
        <TextField
          testID="tokenConfigUpdateHistory-changeItemType-input"
          label="changeItemType (rs-dpp's item number, as an entry carries it)"
          value={changeItemType}
          onChangeText={setChangeItemType}
        />
      </Action>
      <Action
        call="tokenHistoryKindIndexes"
        note="For the kind chosen above."
        run={() => tokenHistoryKindIndexes(kind)}
      />

      <Rows
        testID="tokenHistory-list"
        title={`Entries (${page?.entries?.length ?? 0})`}
        rows={(page?.entries ?? []).map(entry => ({
          key: entry.documentId,
          title: `${entry.event.kind} at height ${entry.blockHeight}`,
          subtitle: `by ${short(entry.actorId)}: ${JSON.stringify(entry.event)}`,
        }))}
      />
    </>
  );
}
