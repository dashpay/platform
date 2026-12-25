/**
 * The DAPI address ban list, as the reference apps' Settings show it: each
 * address, whether it is banned, how often, until when and why. An empty
 * list means no address is banned, or the SDK has no address list yet.
 */
import React, { useState } from 'react';
import { addressBanInfo } from '@dashevo/react-native-sdk';
import type { AddressBanInfo } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Section } from '../../components/fields';
import { useSession } from '../../session';
import { StatusRow } from './syncShared';

/** One row's text, as the reference apps word it. */
export function banSummary(entry: AddressBanInfo): string {
  const parts = [entry.banned ? 'Banned' : 'Active'];
  if (entry.banCount > 0) {
    parts.push(`${entry.banCount} ban(s)`);
  }
  if (entry.bannedUntilMs !== null) {
    parts.push(`until ${new Date(Number(entry.bannedUntilMs)).toISOString()}`);
  }
  if (entry.reason !== null && entry.reason !== '') {
    parts.push(entry.reason);
  }
  return parts.join(' · ');
}

export function BannedAddressesScreen() {
  const { managerId } = useSession();
  const [entries, setEntries] = useState<AddressBanInfo[] | null>(null);

  return (
    <>
      <Action
        call="addressBanInfo"
        note="Uses managerId."
        run={() => addressBanInfo(managerId)}
        onSuccess={setEntries}
      />

      <Section title="Addresses" testID="bannedAddresses-list">
        {entries === null ? null : entries.length === 0 ? (
          <StatusRow testID="bannedAddresses-empty" label="None" value="no address banned, or no address list yet" />
        ) : (
          entries.map((entry, index) => (
            <StatusRow
              key={`${entry.address}-${index}`}
              testID={`bannedAddresses-row-${index}`}
              label={entry.address}
              value={banSummary(entry)}
            />
          ))
        )}
      </Section>
    </>
  );
}
