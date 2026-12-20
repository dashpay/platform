/**
 * Setup and wallets: the manager's life cycle, the shielded store, wallets,
 * their identities and the native event stream.
 */
import React, { useState } from 'react';
import {
  closeManager,
  configureShielded,
  createWallet,
  deleteWallet,
  discoverIdentities,
  loadWallets,
  openManager,
  walletIdentityIds,
} from '@dashevo/react-native-sdk';
import type {
  AndroidKeySecurityPolicy,
  ContextProvider,
  Network,
  OpenManagerOptions,
} from '@dashevo/react-native-sdk';
import { Action } from '../components/Action';
import { EventLog } from '../components/EventLog';
import { ChoiceField, TextField } from '../components/fields';
import { numberArg, optionalText, withoutOmitted } from '../inputs';
import { useSession } from '../session';

const NETWORKS = ['testnet', 'mainnet'] as const;
const KEY_POLICIES = ['omitted', 'deviceBound', 'authGated'] as const;
const CONTEXT_PROVIDERS = ['omitted', 'adaptive', 'trusted'] as const;

/** `'omitted'` leaves the option out of the call, so the SDK's default applies. */
function chosen<T extends string>(choice: T | 'omitted'): T | undefined {
  return choice === 'omitted' ? undefined : (choice as T);
}

/** The suggested shielded store: one file per network in the app's files folder. */
function suggestedShieldedPath(
  filesDirectory: string,
  network: Network,
): string {
  return filesDirectory === ''
    ? ''
    : `${filesDirectory}/shielded-${network}.db`;
}

export function WalletScreen() {
  const session = useSession();
  const {
    managerId,
    walletId,
    setManagerId,
    setWalletId,
    setIdentityId,
    filesDirectory,
  } = session;

  const [network, setNetwork] = useState<Network>('testnet');
  const [keyPolicy, setKeyPolicy] =
    useState<(typeof KEY_POLICIES)[number]>('omitted');
  const [contextProvider, setContextProvider] =
    useState<(typeof CONTEXT_PROVIDERS)[number]>('omitted');
  const [iosStorePath, setIosStorePath] = useState('');

  // Follows the network chosen for openManager until edited.
  const [editedDbPath, setEditedDbPath] = useState<string | null>(null);
  const dbPath = editedDbPath ?? suggestedShieldedPath(filesDirectory, network);

  const [mnemonic, setMnemonic] = useState('');
  const [walletName, setWalletName] = useState('');
  const [birthHeight, setBirthHeight] = useState('');

  const [startIndex, setStartIndex] = useState('');
  const [gapLimit, setGapLimit] = useState('');

  return (
    <>
      <Action
        call="openManager"
        note="Fills managerId."
        run={() =>
          openManager(
            withoutOmitted<OpenManagerOptions>({
              network,
              androidKeySecurityPolicy:
                chosen<AndroidKeySecurityPolicy>(keyPolicy),
              contextProvider: chosen<ContextProvider>(contextProvider),
              iosStorePath: optionalText(iosStorePath),
            }),
          )
        }
        onSuccess={setManagerId}
      >
        <ChoiceField
          testID="openManager-network"
          label="network"
          options={NETWORKS}
          value={network}
          onChange={setNetwork}
        />
        <ChoiceField
          testID="openManager-androidKeySecurityPolicy"
          label="androidKeySecurityPolicy (Android only; iOS ignores it)"
          options={KEY_POLICIES}
          value={keyPolicy}
          onChange={setKeyPolicy}
        />
        <ChoiceField
          testID="openManager-contextProvider"
          label="contextProvider"
          options={CONTEXT_PROVIDERS}
          value={contextProvider}
          onChange={setContextProvider}
        />
        <TextField
          testID="openManager-iosStorePath-input"
          label="iosStorePath (iOS only; empty: left out)"
          value={iosStorePath}
          onChangeText={setIosStorePath}
          placeholder="(left out: the Swift SDK's default store)"
        />
      </Action>

      <Action
        call="closeManager"
        note="Uses managerId."
        run={() => closeManager(managerId)}
      />

      <Action
        call="configureShielded"
        note="Uses managerId. Once per manager, before loadWallets."
        run={() => configureShielded(managerId, dbPath)}
      >
        <TextField
          testID="configureShielded-dbPath-input"
          label="dbPath"
          value={dbPath}
          onChangeText={setEditedDbPath}
        />
      </Action>

      <Action
        call="loadWallets"
        note="Uses managerId. Fills walletId with the first id returned."
        run={() => loadWallets(managerId)}
        onSuccess={ids => {
          if (ids.length > 0) {
            setWalletId(ids[0]);
          }
        }}
      />

      <Action
        call="createWallet"
        note="Uses managerId. Fills walletId."
        run={() =>
          createWallet(
            managerId,
            withoutOmitted({
              mnemonic,
              name: optionalText(walletName),
              birthHeight: numberArg(birthHeight),
            }),
          )
        }
        onSuccess={setWalletId}
      >
        <TextField
          testID="createWallet-mnemonic-input"
          label="mnemonic"
          value={mnemonic}
          onChangeText={setMnemonic}
          multiline
        />
        <TextField
          testID="createWallet-name-input"
          label="name (empty: left out)"
          value={walletName}
          onChangeText={setWalletName}
        />
        <TextField
          testID="createWallet-birthHeight-input"
          label="birthHeight (empty: left out; 0 scans from genesis)"
          value={birthHeight}
          onChangeText={setBirthHeight}
        />
      </Action>

      <Action
        call="deleteWallet"
        note="Uses managerId and walletId."
        run={() => deleteWallet(managerId, walletId)}
      />

      <Action
        call="walletIdentityIds"
        note="Uses managerId and walletId. Fills identityId with the first id returned."
        run={() => walletIdentityIds(managerId, walletId)}
        onSuccess={ids => {
          if (ids.length > 0) {
            setIdentityId(ids[0]);
          }
        }}
      />

      <Action
        call="discoverIdentities"
        note="Uses managerId and walletId. Fills identityId with the first id returned."
        run={() =>
          discoverIdentities(
            managerId,
            walletId,
            withoutOmitted({
              startIndex: numberArg(startIndex),
              gapLimit: numberArg(gapLimit),
            }),
          )
        }
        onSuccess={ids => {
          if (ids.length > 0) {
            setIdentityId(ids[0]);
          }
        }}
      >
        <TextField
          testID="discoverIdentities-startIndex-input"
          label="startIndex (empty: left out)"
          value={startIndex}
          onChangeText={setStartIndex}
        />
        <TextField
          testID="discoverIdentities-gapLimit-input"
          label="gapLimit (empty: left out)"
          value={gapLimit}
          onChangeText={setGapLimit}
        />
      </Action>

      <EventLog />
    </>
  );
}
