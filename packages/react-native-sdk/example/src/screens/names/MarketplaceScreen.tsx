/**
 * The DPNS username marketplace, as the reference apps' Name Marketplace
 * screens show it: the wallet's tracked names (a tap opens one, to set its
 * price, delist it, transfer it or read its history), a search of names on
 * Platform (a tap opens one, to buy it), and the wallet's marketplace sync.
 * The manager-wide background sync is the DPNS sync screen, next to this
 * one. While trades are on hold (`state.ts`) this screen shows the hold.
 */
import React, { useState } from 'react';
import {
  myDpnsMarketplaceNames,
  searchDpnsMarketplace,
  syncDpnsMarketplace,
} from '@dashevo/react-native-sdk';
import type {
  DpnsMarketplaceName,
  DpnsMarketplaceSyncSummary,
  DpnsNameState,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Section, TextField } from '../../components/fields';
import { numberArg, optionalText } from '../../inputs';
import { useNavigation } from '../../navigation/Navigator';
import type { ScreenProps } from '../../navigation/types';
import { useSession } from '../../session';
import { usePalette } from '../../theme';
import { Rows, creditsAsDash, shortId } from './Rows';
import { TradeHoldNotice } from './TradeHoldNotice';
import { useTradeHold } from './state';
import { IdText } from '../../components/identified';

function syncText(summary: DpnsMarketplaceSyncSummary): string {
  const at = /^\d+$/.test(summary.syncUnixMs) ? new Date(Number(summary.syncUnixMs)).toISOString() : '?';
  return (
    `Synced at ${at}: ${summary.tracked} tracked, ${summary.added.length} added, ` +
    `${summary.departed.length} left, ${summary.pricesChanged.length} re-priced.`
  );
}

export function MarketplaceScreen({ params }: ScreenProps) {
  const palette = usePalette();
  const { push } = useNavigation();
  const { managerId, walletId, identityId: sessionIdentityId } = useSession();
  const [identityId, setIdentityId] = useState(params.identityId ?? sessionIdentityId);
  const [prefix, setPrefix] = useState('');
  const [limit, setLimit] = useState('');
  const [startAfter, setStartAfter] = useState('');
  const [tracked, setTracked] = useState<DpnsNameState[]>();
  const [results, setResults] = useState<DpnsMarketplaceName[]>();
  const [summary, setSummary] = useState<DpnsMarketplaceSyncSummary>();
  const hold = useTradeHold();

  return (
    <>
      <TradeHoldNotice hold={hold} />

      <Section
        title="Identity"
        note="The session's identity unless changed here: whose tracked names are listed (empty: every identity of the wallet), and who buys."
      >
        <TextField
          testID="marketplace-identityId-input"
          label="identityId"
          value={identityId}
          onChangeText={setIdentityId}
        />
      </Section>

      <Action
        call="syncDpnsMarketplace"
        note="Uses managerId and walletId. Re-reads the wallet's tracked names from Platform."
        run={() => syncDpnsMarketplace(managerId, walletId)}
        onSuccess={result => setSummary(result?.syncUnixMs === undefined ? undefined : result)}
      >
        {summary === undefined ? null : (
          <IdText testID="marketplace-sync-summary" style={{ color: palette.text }}>
            {syncText(summary)}
          </IdText>
        )}
      </Action>

      <Action
        call="myDpnsMarketplaceNames"
        note="Uses managerId and walletId. A local read of the wallet's tracked names, names that left included."
        run={() => myDpnsMarketplaceNames(managerId, walletId, optionalText(identityId))}
        onSuccess={rows => setTracked(Array.isArray(rows) ? rows : undefined)}
      >
        <Rows
          testID="myDpnsMarketplaceNames"
          empty="No marketplace state yet: sync first."
          rows={tracked?.map(row => ({
            title: `${row.label}.dash (${row.status})`,
            detail:
              row.status === 'owned'
                ? creditsAsDash(row.priceCredits)
                : `to ${shortId(row.counterpartyId)}`,
            onPress: () =>
              push('dpns-marketplace-name', {
                name: row.label,
                ownerIdentityId: row.walletIdentityId,
                priceCredits: row.priceCredits ?? undefined,
              }),
          }))}
        />
      </Action>

      <Action
        call="searchDpnsMarketplace"
        note="Uses managerId and walletId. An empty prefix browses all names; tap a result to buy it."
        run={() =>
          searchDpnsMarketplace(managerId, walletId, prefix, numberArg(limit), optionalText(startAfter))
        }
        onSuccess={rows => setResults(Array.isArray(rows) ? rows : undefined)}
      >
        <TextField
          testID="searchDpnsMarketplace-prefix-input"
          label="prefix (empty browses all)"
          value={prefix}
          onChangeText={setPrefix}
        />
        <TextField
          testID="searchDpnsMarketplace-limit-input"
          label="limit (empty: the SDK's page size)"
          value={limit}
          onChangeText={setLimit}
        />
        <TextField
          testID="searchDpnsMarketplace-startAfter-input"
          label="startAfter (documentId of the last name of the previous page)"
          value={startAfter}
          onChangeText={setStartAfter}
        />
        <Rows
          testID="searchDpnsMarketplace"
          empty="No names found."
          rows={results?.map(row => ({
            title: `${row.label}.dash`,
            detail: `${creditsAsDash(row.priceCredits)}, owner ${shortId(row.ownerId)}`,
            onPress: () =>
              push('dpns-marketplace-name', {
                name: row.label,
                purchaserIdentityId: identityId,
                priceCredits: row.priceCredits ?? undefined,
              }),
          }))}
        />
      </Action>
    </>
  );
}
