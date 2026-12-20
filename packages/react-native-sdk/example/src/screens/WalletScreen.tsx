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
  lockWallet,
  openManager,
  unlockWallet,
  walletIdentityIds,
} from '@dashevo/react-native-sdk';
import type {
  AndroidKeySecurityPolicy,
  ContextProvider,
  CreateWalletOptions,
  MnemonicStorage,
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
const MNEMONIC_STORAGES = ['omitted', 'stored', 'hostHeld'] as const;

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
  const [mnemonicStorage, setMnemonicStorage] =
    useState<(typeof MNEMONIC_STORAGES)[number]>('omitted');

  const [unlockMnemonic, setUnlockMnemonic] = useState('');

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
        note="Uses managerId. Fills walletId. Use a disposable test mnemonic only, never one that holds real funds: this is a development app."
        run={() =>
          createWallet(
            managerId,
            withoutOmitted<CreateWalletOptions>({
              mnemonic,
              mnemonicStorage: chosen<MnemonicStorage>(mnemonicStorage),
              name: optionalText(walletName),
              birthHeight: numberArg(birthHeight),
            }),
          )
        }
        onSuccess={createdWalletId => {
          setWalletId(createdWalletId);
          // The SDK keeps its own encrypted copy, or the native module holds
          // the phrase for a host-held wallet; either way it leaves the
          // screen as soon as the wallet exists. A failed call keeps it, to
          // try again.
          setMnemonic('');
        }}
      >
        <TextField
          testID="createWallet-mnemonic-input"
          label="mnemonic (masked; cleared once the call succeeds)"
          value={mnemonic}
          onChangeText={setMnemonic}
          secret
        />
        <ChoiceField
          testID="createWallet-mnemonicStorage"
          label="mnemonicStorage (hostHeld: nothing is stored; unlockWallet after each start)"
          options={MNEMONIC_STORAGES}
          value={mnemonicStorage}
          onChange={setMnemonicStorage}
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
        call="unlockWallet"
        note="Uses managerId and walletId. Hands a hostHeld wallet's mnemonic over again after loadWallets; a mnemonic of another wallet is refused. Disposable test mnemonics only."
        run={() => unlockWallet(managerId, walletId, unlockMnemonic)}
        onSuccess={() => setUnlockMnemonic('')}
      >
        <TextField
          testID="unlockWallet-mnemonic-input"
          label="mnemonic (masked; cleared once the call succeeds)"
          value={unlockMnemonic}
          onChangeText={setUnlockMnemonic}
          secret
        />
      </Action>

      <Action
        call="lockWallet"
        note="Uses managerId and walletId. Wipes the mnemonic held in memory; a stored one stays."
        run={() => lockWallet(managerId, walletId)}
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
