/**
 * Register a DPNS name for one of the wallet's identities, as the reference
 * apps' Register Name screens do: check the name, read the fund a contested
 * name pays to join its contest, then register it, paying at most that fund.
 *
 * Register is guarded as in the reference apps (`registration.ts`): it
 * refuses, without calling the SDK, until the last check of the name now
 * entered found it available and, on iOS, its fund to join is read
 * (KotlinExampleApp registers without reading it, so Android does not wait
 * for it). The
 * reference apps check while the user types; here each check is a press, so
 * every press is one SDK call. The unguarded `registerDpnsName` call, which
 * submits whatever is typed, is on Settings > State transitions > DPNS
 * transitions.
 */
import React, { useState } from 'react';
import { Platform } from 'react-native';
import {
  dpnsCheckAvailability,
  dpnsContestFundToJoin,
  registerDpnsName,
} from '@dashevo/react-native-sdk';
import type { DpnsAvailability } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Section, TextField } from '../../components/fields';
import type { ScreenProps } from '../../navigation/types';
import { useSession } from '../../session';
import { usePalette } from '../../theme';
import { Flow } from './Flow';
import { creditsAsDash } from './Rows';
import { registerCap, registerRefusal } from './registration';
import type { ReadFor } from './registration';
import { IdText } from '../../components/identified';

/** What the last check said about the name, in the reference apps' words. */
function availabilityText(result: DpnsAvailability): string {
  if (result.available) {
    return 'Available';
  }
  if (result.valid === false) {
    return 'Invalid label';
  }
  return result.message ?? 'Taken';
}

export function RegisterNameScreen({ params }: ScreenProps) {
  const palette = usePalette();
  const { managerId, walletId, identityId: sessionIdentityId } = useSession();
  const [identityId, setIdentityId] = useState(params.identityId ?? sessionIdentityId);
  const [name, setName] = useState(params.name ?? '');
  const [checked, setChecked] = useState<ReadFor<DpnsAvailability>>();
  const [fund, setFund] = useState<ReadFor<string | null>>();
  const [registered, setRegistered] = useState<string>();

  // Results read for another name than the one entered say nothing about it.
  const availability = checked?.name === name ? checked.value : undefined;
  const fundNow = fund?.name === name ? fund.value : undefined;
  // A name joins a contest when the check says so (Android) or when it has a
  // fund to join (iOS); until either has answered, nothing is shown.
  const contested = availability?.isContested ?? (fundNow === undefined ? undefined : fundNow !== null);
  const refusal = registerRefusal(name, checked, fund, Platform.OS === 'ios');

  return (
    <>
      <Section title="Name" note="The identity is the session's unless changed here.">
        <TextField
          testID="registerName-identityId-input"
          label="identityId"
          value={identityId}
          onChangeText={setIdentityId}
        />
        <TextField
          testID="registerName-name-input"
          label="name (label, without .dash)"
          value={name}
          onChangeText={text => {
            setName(text);
            setRegistered(undefined);
          }}
        />
        {availability === undefined ? null : (
          <IdText testID="registerName-availability" style={{ color: palette.text }}>
            {availabilityText(availability)}
            {availability.normalizedLabel === null ? '' : ` (stored as ${availability.normalizedLabel}.dash)`}
          </IdText>
        )}
        {contested === undefined ? null : (
          <IdText testID="registerName-contest-status" style={{ color: palette.muted }}>
            {contested
              ? 'Contested: this name needs a masternode vote contest to register.'
              : 'Regular name: no contest.'}
          </IdText>
        )}
      </Section>

      <Action
        call="dpnsCheckAvailability"
        note="Uses managerId. iOS returns the available flag only."
        run={() => {
          const checking = name;
          return dpnsCheckAvailability(managerId, checking).then(result => {
            if (result?.available !== undefined) {
              setChecked({ name: checking, value: result });
            }
            return result;
          });
        }}
      />

      <Action
        call="dpnsContestFundToJoin"
        note="Uses managerId. The most Register pays into the contest."
        run={() => {
          const reading = name;
          return dpnsContestFundToJoin(managerId, reading).then(credits => {
            setFund({ name: reading, value: credits ?? null });
            return credits;
          });
        }}
      >
        {fundNow === undefined ? null : (
          <IdText testID="registerName-fund" style={{ color: palette.text }}>
            Fund to join: {fundNow === null ? 'none (no contest)' : `${fundNow} credits (${creditsAsDash(fundNow)})`}
          </IdText>
        )}
      </Action>

      <Flow
        name="registerName-register"
        title="Register"
        note="Uses managerId and walletId; signs with the identity's key. Refused until the last check of this name found it available and, on iOS, its fund to join is read; a contested name then pays at most that fund."
        run={() => {
          if (refusal !== undefined) {
            return Promise.reject(new Error(refusal));
          }
          return registerDpnsName(managerId, walletId, identityId, name, registerCap(name, fund));
        }}
        onSuccess={fullName => setRegistered(typeof fullName === 'string' ? fullName : undefined)}
      >
        {refusal === undefined ? null : (
          <IdText testID="registerName-refusal" style={{ color: palette.muted }}>
            {`Not yet: ${refusal}.`}
          </IdText>
        )}
        {registered === undefined ? null : (
          <IdText testID="registerName-success" style={{ color: palette.ok }}>
            {contested
              ? `Started or joined the contest for ${name}. It is not owned until the masternode vote ends.`
              : `Registered ${registered}`}
          </IdText>
        )}
      </Flow>
    </>
  );
}
