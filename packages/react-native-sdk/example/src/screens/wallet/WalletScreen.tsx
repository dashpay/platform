/**
 * Setup and wallets: the manager's life cycle, the shielded store,
 * mnemonics, wallets and their identities. The native event stream is on the
 * Sync tab's home.
 */
import React, { useRef, useState } from 'react';
import {
  closeManager,
  configureShielded,
  createWallet,
  deleteWallet,
  discoverIdentities,
  generateMnemonic,
  loadWallets,
  lockWallet,
  openManager,
  unlockWalletWithMnemonic,
  validateMnemonic,
  walletIdentityIds,
} from '@dashevo/react-native-sdk';
import type {
  AndroidKeySecurityPolicy,
  ContextProvider,
  CreateWalletOptions,
  DevnetOptions,
  MnemonicStorage,
  Network,
  OpenManagerOptions,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { ChoiceField, TextField } from '../../components/fields';
import {
  numberArg,
  optionalText,
  requiredNumberArg,
  withoutOmitted,
} from '../../inputs';
import { NETWORKS, storeName } from '../../networks';
import { useSession } from '../../session';
import { postQuantumSearches } from '../addresses/postQuantumSearches';
import { contactRequestReads } from '../dashpay/contactRequestReads';
import { contactRequests } from '../dashpay/contactRequests';
import { ShieldedTransferHoldNotice } from '../shielded/ShieldedTransferHoldNotice';
import { readHold, useWalletHold } from '../shielded/shieldedTransferHolds';

const KEY_POLICIES = ['omitted', 'deviceBound', 'authGated'] as const;
const CONTEXT_PROVIDERS = ['omitted', 'adaptive', 'trusted'] as const;
const STORES_POST_QUANTUM = ['omitted', 'true', 'false'] as const;
const MNEMONIC_STORAGES = ['omitted', 'stored', 'hostHeld'] as const;

/** `'omitted'` leaves the option out of the call, so the SDK's default applies. */
function chosen<T extends string>(choice: T | 'omitted'): T | undefined {
  return choice === 'omitted' ? undefined : (choice as T);
}

/** `'omitted'` leaves the flag out of the call; `'true'` and `'false'` pass the boolean. */
function chosenFlag(
  choice: (typeof STORES_POST_QUANTUM)[number],
): boolean | undefined {
  return choice === 'omitted' ? undefined : choice === 'true';
}

/** The suggested shielded store: one file per network, and per devnet, in the app's files folder. */
function suggestedShieldedPath(filesDirectory: string, store: string): string {
  return filesDirectory === '' ? '' : `${filesDirectory}/shielded-${store}.db`;
}

export function WalletScreen() {
  const session = useSession();
  const {
    managerId,
    walletId,
    setManagerId,
    setWalletId,
    setIdentityId,
    managerStoreNames,
    recordManagerNetwork,
    forgetManagerNetwork,
    filesDirectory,
  } = session;
  const walletHold = useWalletHold(managerId, walletId);

  const [network, setNetwork] = useState<Network>('testnet');
  const [devnetName, setDevnetName] = useState('');
  const [devnetQuorumUrl, setDevnetQuorumUrl] = useState('');
  const [keyPolicy, setKeyPolicy] =
    useState<(typeof KEY_POLICIES)[number]>('omitted');
  const [contextProvider, setContextProvider] =
    useState<(typeof CONTEXT_PROVIDERS)[number]>('omitted');
  const [iosStorePath, setIosStorePath] = useState('');
  const [storesPostQuantum, setStoresPostQuantum] =
    useState<(typeof STORES_POST_QUANTUM)[number]>('omitted');

  // Follows the network the session's manager was opened for (the session
  // keeps it across visits), else the network chosen for openManager, until
  // edited.
  const [editedDbPath, setEditedDbPath] = useState<string | null>(null);
  const dbPath =
    editedDbPath ??
    suggestedShieldedPath(
      filesDirectory,
      managerStoreNames[managerId] ?? storeName(network, devnetName),
    );
  // Bumped when createWallet succeeds: generateMnemonic's output drops the
  // phrase, as the mnemonic field does.
  const [generatedClears, setGeneratedClears] = useState(0);
  // Bumped in createWallet's success callback itself, before any render, so
  // a generateMnemonic settling in between is dropped.
  const generatedEpoch = useRef(0);

  const [wordCount, setWordCount] = useState('');
  const [phrase, setPhrase] = useState('');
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
        run={() => {
          // Each press records its own network for the id it gets back.
          const requested = network;
          const requestedDevnet = devnetName;
          const storesAddresses = chosenFlag(storesPostQuantum) === true;
          return openManager(
            withoutOmitted<OpenManagerOptions>({
              network,
              // As the form holds it: an empty name reaches the SDK, whose
              // refusal is what shows.
              devnet:
                network === 'devnet'
                  ? withoutOmitted<DevnetOptions>({
                      name: devnetName,
                      quorumUrl: optionalText(devnetQuorumUrl),
                    })
                  : undefined,
              androidKeySecurityPolicy:
                chosen<AndroidKeySecurityPolicy>(keyPolicy),
              contextProvider: chosen<ContextProvider>(contextProvider),
              iosStorePath: optionalText(iosStorePath),
              storesPostQuantumAddresses: chosenFlag(storesPostQuantum),
            }),
          ).then(id => {
            recordManagerNetwork(id, requested, requestedDevnet);
            if (storesAddresses) {
              postQuantumSearches.managerStoresAddresses(id);
            }
            return id;
          });
        }}
        onSuccess={setManagerId}
      >
        <ChoiceField
          testID="openManager-network"
          label="network"
          options={NETWORKS}
          value={network}
          onChange={setNetwork}
        />
        {network === 'devnet' ? (
          <>
            <TextField
              testID="openManager-devnetName-input"
              label="devnet.name (for example mezcal)"
              value={devnetName}
              onChangeText={setDevnetName}
            />
            <TextField
              testID="openManager-devnetQuorumUrl-input"
              label="devnet.quorumUrl (empty: left out)"
              value={devnetQuorumUrl}
              onChangeText={setDevnetQuorumUrl}
              placeholder="(left out: the SDK's URL for the name)"
            />
          </>
        ) : null}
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
        <ChoiceField
          testID="openManager-storesPostQuantumAddresses"
          label="storesPostQuantumAddresses (omitted: no post-quantum addresses are stored)"
          options={STORES_POST_QUANTUM}
          value={storesPostQuantum}
          onChange={setStoresPostQuantum}
        />
      </Action>

      <Action
        call="closeManager"
        note="Uses managerId."
        run={() => {
          const closing = managerId;
          // The result is shown as native returned it.
          return closeManager(closing).then(result => {
            forgetManagerNetwork(closing);
            postQuantumSearches.forgetManager(closing);
            return result;
          });
        }}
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
        note="Uses managerId. Fills walletId with the first id returned. On a manager that stores post-quantum addresses, each wallet is then searched for them once."
        run={() => loadWallets(managerId)}
        onSuccess={ids => {
          postQuantumSearches.searchLoaded(managerId, ids);
          if (ids.length > 0) {
            setWalletId(ids[0]);
            // Also where the id stood there already: only now can the wallet answer
            readHold(managerId, ids[0]);
          }
        }}
      />

      <Action
        call="generateMnemonic"
        note="Fills createWallet's mnemonic. The phrase is a secret: its output is masked until revealed."
        secret
        clearKey={generatedClears}
        clearEpoch={generatedEpoch}
        run={() => generateMnemonic(requiredNumberArg(wordCount))}
        onSuccess={setMnemonic}
      >
        <TextField
          testID="generateMnemonic-wordCount-input"
          label="wordCount (12, 15, 18, 21 or 24; empty: passed as undefined)"
          value={wordCount}
          onChangeText={setWordCount}
        />
      </Action>

      <Action
        call="validateMnemonic"
        note="Whether the phrase is a valid recovery phrase."
        run={() => validateMnemonic(phrase)}
      >
        <TextField
          testID="validateMnemonic-phrase-input"
          label="phrase (masked)"
          value={phrase}
          onChangeText={setPhrase}
          secret
        />
      </Action>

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
          // Added again, it can be held by a transfer from before it was deleted
          readHold(managerId, createdWalletId);
          // The phrase may have used more addresses than the wallet derived.
          postQuantumSearches.searchAgain(managerId, createdWalletId);
          // The SDK keeps its own encrypted copy, or the native module holds
          // the phrase for a host-held wallet; either way it leaves the
          // screen as soon as the wallet exists. A failed call keeps it, to
          // try again.
          generatedEpoch.current += 1;
          setMnemonic('');
          setGeneratedClears(count => count + 1);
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
          label="mnemonicStorage (hostHeld: nothing is stored; unlockWalletWithMnemonic after each start)"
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
        note="Uses managerId and walletId. It does not cancel a shielded transfer that is not settled: added again from its phrase, the wallet is still held (shieldedTransferHold)."
        run={() =>
          postQuantumSearches.withNoneRunning(managerId, () =>
            deleteWallet(managerId, walletId).then(result => {
              // Restored later, it is one nothing was read for yet.
              contactRequestReads.forgetWallet(managerId, walletId);
              contactRequests.forgetWallet(walletId);
              postQuantumSearches.forgetWallet(managerId, walletId);
              return result;
            }),
          )
        }
      >
        <ShieldedTransferHoldNotice
          name="deleteWallet"
          managerId={managerId}
          walletId={walletId}
          walletHold={walletHold}
        />
      </Action>

      <Action
        call="unlockWalletWithMnemonic"
        note="Uses managerId and walletId. Hands a hostHeld wallet's mnemonic over again after loadWallets; a mnemonic of another wallet is refused. Disposable test mnemonics only."
        run={() =>
          unlockWalletWithMnemonic(managerId, walletId, unlockMnemonic)
        }
        onSuccess={() => {
          setUnlockMnemonic('');
          postQuantumSearches.searchAgain(managerId, walletId);
        }}
      >
        <TextField
          testID="unlockWalletWithMnemonic-mnemonic-input"
          label="mnemonic (masked; cleared once the call succeeds)"
          value={unlockMnemonic}
          onChangeText={setUnlockMnemonic}
          secret
        />
      </Action>

      <Action
        call="lockWallet"
        note="Uses managerId and walletId. Wipes the mnemonic held in memory; a stored one stays. Ends the wallet's search for post-quantum addresses, and settles once that has returned, as it may hold the seed until then."
        run={() =>
          postQuantumSearches.locking(managerId, walletId, () =>
            lockWallet(managerId, walletId),
          )
        }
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
    </>
  );
}
