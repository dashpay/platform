/**
 * Register a DPNS name for one of the wallet's identities, as the reference
 * apps' Register Name screens do: check the name, read the fund a contested
 * name pays to join its contest (iOS only: the Kotlin SDK has no such read),
 * then register it, paying at most that fund.
 *
 * The reference apps check while the user types; here each check is a press,
 * so every press is one SDK call.
 */
import React, { useState } from 'react';
import { Text } from 'react-native';
import {
  dpnsCheckAvailability,
  dpnsContestFundToJoin,
  registerDpnsName,
} from '@dashevo/react-native-sdk';
import type { DpnsAvailability } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Section, TextField } from '../../components/fields';
import { optionalText } from '../../inputs';
import type { ScreenProps } from '../../navigation/types';
import { useSession } from '../../session';
import { usePalette } from '../../theme';
import { creditsAsDash } from './Rows';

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
  const [maxContestFund, setMaxContestFund] = useState('');
  const [availability, setAvailability] = useState<DpnsAvailability>();
  const [fund, setFund] = useState<string | null>();
  const [registered, setRegistered] = useState<string>();

  // A name joins a contest when the check says so (Android) or when it has a
  // fund to join (iOS); until either has answered, nothing is shown.
  const contested = availability?.isContested ?? (fund === undefined ? undefined : fund !== null);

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
            setAvailability(undefined);
            setFund(undefined);
            setRegistered(undefined);
          }}
        />
        {availability === undefined ? null : (
          <Text testID="registerName-availability" style={{ color: palette.text }}>
            {availabilityText(availability)}
            {availability.normalizedLabel === null ? '' : ` (stored as ${availability.normalizedLabel}.dash)`}
          </Text>
        )}
        {contested === undefined ? null : (
          <Text testID="registerName-contest-status" style={{ color: palette.muted }}>
            {contested
              ? 'Contested: this name needs a masternode vote contest to register.'
              : 'Regular name: no contest.'}
          </Text>
        )}
      </Section>

      <Action
        call="dpnsCheckAvailability"
        note="Uses managerId. iOS returns the available flag only."
        run={() => dpnsCheckAvailability(managerId, name)}
        onSuccess={result => setAvailability(result ?? undefined)}
      />

      <Action
        call="dpnsContestFundToJoin"
        note="Uses managerId. Fills maxContestFund below. iOS only: Android rejects."
        run={() => dpnsContestFundToJoin(managerId, name)}
        onSuccess={credits => {
          setFund(credits ?? null);
          setMaxContestFund(credits ?? '');
        }}
      >
        {fund === undefined ? null : (
          <Text testID="registerName-fund" style={{ color: palette.text }}>
            Fund to join: {fund === null ? 'none (no contest)' : `${fund} credits (${creditsAsDash(fund)})`}
          </Text>
        )}
      </Action>

      <Action
        call="registerDpnsName"
        note="Uses managerId and walletId; signs with the identity's key."
        run={() => registerDpnsName(managerId, walletId, identityId, name, optionalText(maxContestFund))}
        onSuccess={fullName => setRegistered(typeof fullName === 'string' ? fullName : undefined)}
      >
        <TextField
          testID="registerDpnsName-maxContestFund-input"
          label="maxContestFund (credits; empty: the SDK states the current fund)"
          value={maxContestFund}
          onChangeText={setMaxContestFund}
        />
        {registered === undefined ? null : (
          <Text testID="registerName-success" style={{ color: palette.ok }}>
            {contested
              ? `Started or joined the contest for ${name}. It is not owned until the masternode vote ends.`
              : `Registered ${registered}`}
          </Text>
        )}
      </Action>
    </>
  );
}
