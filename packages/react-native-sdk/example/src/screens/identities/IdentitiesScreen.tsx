/**
 * The Identities tab's list, as the reference apps' identities home: the
 * identities the SDK stored for the wallet (tap one for its detail), the
 * tracked asset locks a registration or top-up can resume from, and the
 * registrations started in this session with their progress.
 */
import React, { useState } from 'react';
import {
  storedIdentities,
  trackedAssetLocks,
} from '@dashevo/react-native-sdk';
import type { TrackedAssetLock } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Section } from '../../components/fields';
import { useNavigation } from '../../navigation/Navigator';
import { useSession } from '../../session';
import { isResumable, lockLabel, shortId } from './format';
import { Link, RowList } from './rows';
import { identitiesStore, useIdentitiesState } from './state';
import { RegistrationsList } from './RegistrationsList';

export function IdentitiesScreen() {
  const { managerId, walletId, setIdentityId } = useSession();
  const { push } = useNavigation();
  const { identities, aliases } = useIdentitiesState();
  const [locks, setLocks] = useState<TrackedAssetLock[]>([]);

  return (
    <>
      <Section
        title="Identities"
        note="Create, load or find identities. The lists below are read only when their button is pressed."
      >
        <Link
          testID="identities-open-create"
          title="Create identity"
          screen="identity-create"
        />
        <Link
          testID="identities-open-load"
          title="Load identity"
          screen="identity-load"
        />
        <Link
          testID="identities-open-search"
          title="Search wallets for identities"
          screen="identity-search"
        />
      </Section>

      <Action
        call="storedIdentities"
        note="Uses managerId and walletId. The identity rows the SDK stored; tap one for its detail (it also becomes the session's identityId)."
        run={() => storedIdentities(managerId, walletId)}
        onSuccess={rows => identitiesStore.setIdentities(Array.isArray(rows) ? rows : [])}
      />
      <RowList
        list="identities"
        title="Stored identities"
        empty="None read yet."
        rows={identities.map(row => ({
          title:
            aliases[row.identityId] ??
            row.mainDpnsName ??
            row.dpnsName ??
            shortId(row.identityId),
          detail: `index ${row.identityIndex} · ${row.balance} credits · ${shortId(row.identityId)}`,
          onPress: () => {
            setIdentityId(row.identityId);
            push('identity-detail', {
              identityId: row.identityId,
              walletId: row.walletId ?? undefined,
              // The manager the row was listed under, kept if the session's changes.
              managerId,
            });
          },
        }))}
      />

      <Action
        call="trackedAssetLocks"
        note="Uses managerId and walletId. Tap a resumable lock to resume its registration or top-up. iOS lists every tracked lock, Android only the resumable ones."
        run={() => trackedAssetLocks(managerId, walletId)}
        onSuccess={rows => setLocks(Array.isArray(rows) ? rows : [])}
      />
      <RowList
        list="assetLocks"
        title="Tracked asset locks"
        empty="None read yet."
        rows={locks.map(lock => ({
          title: lockLabel(lock),
          detail: isResumable(lock) ? 'resumable' : undefined,
          onPress: isResumable(lock)
            ? () =>
                push(lock.fundingType === 0 ? 'identity-create' : 'identity-top-up', {
                  outPointTxid: lock.outPointTxid,
                  outPointVout: String(lock.outPointVout),
                  identityIndex: String(lock.registrationIndex),
                  identityId: lock.identityRecipient ?? undefined,
                })
            : undefined,
        }))}
      />

      <RegistrationsList />
    </>
  );
}
