/**
 * DashPay profiles: the cached reads, the network read, address rendering,
 * and the DashPay sync that refreshes the cache the cached reads return.
 */
import React, { useState } from 'react';
import {
  dashPaySyncNow,
  fetchProfile,
  getContactProfile,
  getOwnProfile,
  paymentAddressString,
  setDashPaySyncInterval,
  startDashPaySync,
  stopDashPaySync,
} from '@dashevo/react-native-sdk';
import type { Network, PaymentAddressKind } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { ChoiceField, Section, TextField } from '../../components/fields';
import { NETWORKS } from '../../networks';
import { useSession } from '../../session';
import { thenAskShown } from './contactRequestWatch';

const ADDRESS_KINDS = ['core', 'platform', 'shielded'] as const;

export function ProfilesScreen() {
  const { managerId, walletId, identityId } = useSession();
  const [contactIdentityId, setContactIdentityId] = useState('');
  const [fetchIdentityId, setFetchIdentityId] = useState('');
  const [addressKind, setAddressKind] = useState<PaymentAddressKind>('core');
  const [addressBytes, setAddressBytes] = useState('');
  const [addressNetwork, setAddressNetwork] = useState<Network>('testnet');
  const [syncSeconds, setSyncSeconds] = useState('');

  return (
    <>
      <Section
        title="Cached profiles"
        note="getOwnProfile and getContactProfile read the SDK's cache: the last known profiles, which loadWallets brings back and the DashPay sync below refreshes."
      />

      <Action
        call="getOwnProfile"
        note="Uses managerId, walletId and identityId."
        run={() => getOwnProfile(managerId, walletId, identityId)}
      />

      <Action
        call="getContactProfile"
        note="Uses managerId, walletId and identityId (the owner)."
        run={() =>
          getContactProfile(managerId, walletId, identityId, contactIdentityId)
        }
      >
        <TextField
          testID="getContactProfile-contactIdentityId-input"
          label="contactIdentityId"
          value={contactIdentityId}
          onChangeText={setContactIdentityId}
        />
      </Action>

      <Action
        call="fetchProfile"
        note="Uses managerId. Reads the network, with proof; needs no wallet."
        run={() => fetchProfile(managerId, fetchIdentityId)}
      >
        <TextField
          testID="fetchProfile-identityId-input"
          label="identityId (any identity)"
          value={fetchIdentityId}
          onChangeText={setFetchIdentityId}
        />
      </Action>

      <Action
        call="paymentAddressString"
        note="Takes no handle: the address bytes of a profile, rendered as text."
        run={() =>
          paymentAddressString(addressKind, addressBytes, addressNetwork)
        }
      >
        <ChoiceField
          testID="paymentAddressString-kind"
          label="kind"
          options={ADDRESS_KINDS}
          value={addressKind}
          onChange={setAddressKind}
        />
        <TextField
          testID="paymentAddressString-bytes-input"
          label="bytes (hex)"
          value={addressBytes}
          onChangeText={setAddressBytes}
        />
        <ChoiceField
          testID="paymentAddressString-network"
          label="network"
          options={NETWORKS}
          value={addressNetwork}
          onChange={setAddressNetwork}
        />
      </Action>

      <Section
        title="DashPay sync"
        note="Fills and refreshes the cached profiles and contact lists of every loaded wallet. Its dashPaySyncing events show in addListener on the Wallet tab."
      />

      <Action
        call="startDashPaySync"
        note="Uses managerId."
        run={() => startDashPaySync(managerId)}
      />

      <Action
        call="stopDashPaySync"
        note="Uses managerId."
        run={() => stopDashPaySync(managerId)}
      />

      <Action
        call="setDashPaySyncInterval"
        note="Uses managerId."
        run={() => setDashPaySyncInterval(managerId, syncSeconds)}
      >
        <TextField
          testID="setDashPaySyncInterval-seconds-input"
          label="seconds (a decimal string, passed as typed)"
          value={syncSeconds}
          onChangeText={setSyncSeconds}
        />
      </Action>

      <Action
        call="dashPaySyncNow"
        note="Uses managerId. Resolves when the pass ends."
        run={() => thenAskShown(() => dashPaySyncNow(managerId))}
      />
    </>
  );
}
