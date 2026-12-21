/**
 * The registrations started in this session and their progress, the
 * reference apps' pending registrations list: `registering` while the call
 * runs, then `registered` with the new identity or `failed` with the error.
 * A registered identity's row opens its detail, under the manager and
 * wallet the registration was started with.
 */
import React from 'react';
import { useNavigation } from '../../navigation/Navigator';
import { shortId } from './format';
import { RowList } from './rows';
import { listedParams, useIdentitiesState } from './state';

export function RegistrationsList() {
  const { push } = useNavigation();
  const { registrations } = useIdentitiesState();
  return (
    <RowList
      list="registrations"
      title="Registrations this session"
      empty="No registration started yet."
      rows={registrations.map(entry => ({
        title: `#${entry.number} ${entry.funding}, slot ${entry.identityIndex}: ${entry.phase}`,
        detail:
          entry.identityId !== null
            ? shortId(entry.identityId)
            : entry.message ?? undefined,
        onPress:
          entry.identityId === null
            ? undefined
            : () =>
                push('identity-detail', {
                  ...listedParams(entry),
                  identityId: entry.identityId ?? undefined,
                }),
      }))}
    />
  );
}
