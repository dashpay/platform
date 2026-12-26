/**
 * The Identities tab's list, as the reference apps' identities home: the
 * identities the SDK stored for the wallet (tap one for its detail), the
 * tracked asset locks a registration or top-up can resume from, and the
 * registrations started in this session with their progress.
 *
 * Each list keeps the manager and wallet it was read under: a row opens its
 * screen with those, so a row read under one manager is never sent to
 * another after the session's manager changes.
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
import type { ListedUnder } from './state';
import {
  identitiesStore,
  listedParams,
  listedUnder,
  useIdentitiesState,
} from './state';
import { RegistrationsList } from './RegistrationsList';

export function IdentitiesScreen() {
  const { managerId, walletId, managerNetworks, setIdentityId } = useSession();
  const { push } = useNavigation();
  const { identities, aliases } = useIdentitiesState();
  const [locks, setLocks] = useState<{
    under: ListedUnder;
    rows: TrackedAssetLock[];
  } | null>(null);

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

      <Section
        title="Masternodes"
        note="Follow a masternode no wallet here owns. Needs no identity and no wallet masternode."
      >
        <Link
          testID="identities.trackedMasternodes"
          title="Tracked Masternodes"
          screen="trackedMasternodes"
        />
      </Section>

      <Action
        call="storedIdentities"
        note="Uses managerId and walletId. The identity rows the SDK stored; tap one for its detail (it also becomes the session's identityId)."
        run={() => {
          // The rows keep the manager and wallet of this press.
          const under = listedUnder(managerId, walletId, managerNetworks);
          return storedIdentities(managerId, walletId).then(rows => {
            identitiesStore.setIdentities(under, Array.isArray(rows) ? rows : []);
            return rows;
          });
        }}
      />
      <RowList
        list="identities"
        title="Stored identities"
        empty="None read yet."
        rows={identities.map(listed => {
          const { row } = listed;
          return {
            title:
              aliases[row.identityId] ??
              row.mainDpnsName ??
              row.dpnsName ??
              shortId(row.identityId),
            detail: `index ${row.identityIndex} · ${row.balance} credits · ${shortId(row.identityId)} · manager ${listed.managerId}`,
            onPress: () => {
              setIdentityId(row.identityId);
              // The manager and wallet the row was read under, not the
              // session's current ones.
              push('identity-detail', {
                ...listedParams(listed),
                identityId: row.identityId,
                walletId: row.walletId ?? listed.walletId,
              });
            },
          };
        })}
      />

      <Action
        call="trackedAssetLocks"
        note="Uses managerId and walletId. Tap a resumable lock to resume its registration or top-up. iOS lists every tracked lock, Android only the resumable ones."
        run={() => {
          const under = listedUnder(managerId, walletId, managerNetworks);
          return trackedAssetLocks(managerId, walletId).then(rows => {
            setLocks({ under, rows: Array.isArray(rows) ? rows : [] });
            return rows;
          });
        }}
      />
      <RowList
        list="assetLocks"
        title="Tracked asset locks"
        empty="None read yet."
        rows={(locks?.rows ?? []).map(lock => ({
          title: lockLabel(lock),
          detail: isResumable(lock) ? 'resumable' : undefined,
          onPress: isResumable(lock) && locks !== null
            ? () =>
                push(lock.fundingType === 0 ? 'identity-create' : 'identity-top-up', {
                  ...listedParams(locks.under),
                  outPointTxid: lock.outPointTxid,
                  outPointVout: String(lock.outPointVout),
                  identityIndex: String(lock.registrationIndex),
                  // A lock that records no recipient starts with none, never
                  // the session's identity (which may be another wallet's).
                  identityId: lock.identityRecipient ?? '',
                })
            : undefined,
        }))}
      />

      <RegistrationsList />
    </>
  );
}
