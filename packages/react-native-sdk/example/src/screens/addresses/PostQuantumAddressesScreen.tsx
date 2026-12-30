/**
 * The wallet's post-quantum (P2PQKH) Platform addresses, as SwiftExampleApp's
 * `PostQuantumAddressesView` shows them: the stored records, their proven
 * balance, the next receive address, how many are missing and their
 * derivation, asking Platform what they hold, and the search that finds every
 * address that holds or held credits. The app also runs that search by itself
 * (`postQuantumSearches.ts`); how the last one ended is shown first. The
 * manager stores these addresses only when `openManager` was given
 * `storesPostQuantumAddresses: true`, so the screen says so.
 */
import React, { useState } from 'react';
import {
  derivePostQuantumAddresses,
  postQuantumAddresses,
  postQuantumAddressesAwaitingStorage,
  postQuantumAddressesToDerive,
  postQuantumBalance,
  postQuantumReceiveAddress,
  refreshPostQuantumAddresses,
} from '@dashevo/react-native-sdk';
import type { PostQuantumAddress, PostQuantumAddressRecord } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Button, Section, TextField } from '../../components/fields';
import { numberArg, withoutOmitted } from '../../inputs';
import { useNavigation } from '../../navigation/Navigator';
import { useSession } from '../../session';
import { usePalette } from '../../theme';
import { IdText } from '../../components/identified';
import { StatusRow } from '../sync/syncShared';
import { Field, Rows } from './common';
import {
  postQuantumSearches,
  searchNote,
  searchStatus,
  searchWarning,
  usePostQuantumSearch,
} from './postQuantumSearches';

export function PostQuantumAddressesScreen() {
  const { managerId, walletId } = useSession();
  const navigation = useNavigation();
  const palette = usePalette();
  const search = usePostQuantumSearch(managerId, walletId);
  const warning = searchWarning(search);
  const searchedNote = searchNote(search);
  const [records, setRecords] = useState<PostQuantumAddressRecord[]>([]);
  const [receive, setReceive] = useState<PostQuantumAddress | null>(null);
  const [accountIndex, setAccountIndex] = useState('');
  const [keyType, setKeyType] = useState('');

  const keyTypeOption = () => withoutOmitted({ keyType: numberArg(keyType) });

  return (
    <>
      <Section
        title="Options"
        note="Open the manager with storesPostQuantumAddresses true first (Wallets > Manager and wallets > openManager); otherwise the lists are empty and deriving rejects."
        testID="postQuantum-form"
      >
        <TextField
          testID="postQuantum-accountIndex-input"
          label="accountIndex (receive address; empty: the SDK's default)"
          value={accountIndex}
          onChangeText={setAccountIndex}
        />
        <TextField
          testID="postQuantum-keyType-input"
          label="keyType (empty: the SDK's default)"
          value={keyType}
          onChangeText={setKeyType}
        />
      </Section>

      <Section
        title="Address search"
        note="How the last search of the session's wallet ended. The app searches each wallet once when loadWallets, createWallet or unlockWalletWithMnemonic returns, on a manager that stores these addresses. A search covers its keyType and those the wallet holds addresses of; a restored wallet holds only the default one. If it received at another key type, search with that keyType too: until then Complete does not cover it."
        testID="postQuantum-search"
      >
        <StatusRow testID="postQuantum-search-status" label="Last search" value={searchStatus(search)} />
        {warning === null ? null : (
          <IdText testID="postQuantum-search-warning" style={{ color: palette.error }}>
            {warning}
          </IdText>
        )}
        {searchedNote === null ? null : (
          <IdText testID="postQuantum-search-note" style={{ color: palette.muted }}>
            {searchedNote}
          </IdText>
        )}
      </Section>

      <Action
        call="discoverPostQuantumAddresses"
        note="Uses managerId, walletId and keyType. Derives what the wallet lacks and asks Platform until no further address is used. Reads the mnemonic only when an address is missing. Can take minutes; stopping waits for the balance pass under way."
        run={() => postQuantumSearches.search(managerId, walletId, keyTypeOption())}
      >
        <Button
          testID="discoverPostQuantumAddresses-stop-button"
          title="Stop the search"
          onPress={() => postQuantumSearches.stop(managerId, walletId)}
        />
      </Action>

      <Action
        call="postQuantumAddresses"
        note="Uses managerId and walletId. No network call and no mnemonic."
        run={() => postQuantumAddresses(managerId, walletId)}
        onSuccess={value => setRecords(value ?? [])}
      >
        <Rows
          testID="postQuantumAddresses-rows"
          rows={records.map(record => ({
            key: record.address.hash,
            title: record.address.bech32m,
            detail: `account ${record.accountIndex} key type ${record.keyType} index ${record.addressIndex}: ${
              record.funds === null ? 'not proven yet' : `${record.funds.balance} credits`
            }${record.isUsed ? ', used' : ''}`,
          }))}
        />
      </Action>

      <Action
        call="postQuantumBalance"
        note="Uses managerId and walletId."
        run={() => postQuantumBalance(managerId, walletId)}
      />

      <Action
        call="postQuantumAddressesAwaitingStorage"
        note="Uses managerId and walletId. Addresses whose last write failed; ask Platform to write them again."
        run={() => postQuantumAddressesAwaitingStorage(managerId, walletId)}
      />

      <Action
        call="postQuantumReceiveAddress"
        note="Uses managerId, walletId, accountIndex and keyType."
        run={() =>
          postQuantumReceiveAddress(
            managerId,
            walletId,
            withoutOmitted({ accountIndex: numberArg(accountIndex), keyType: numberArg(keyType) }),
          )
        }
        onSuccess={setReceive}
      >
        <Field label="bech32m" value={receive?.bech32m ?? ''} testID="postQuantumReceiveAddress-bech32m" />
        <Button
          testID="postQuantumReceiveAddress-transfer-button"
          title="Transfer to this address"
          onPress={() => navigation.push('transferPlatformCredits', { destination: receive?.destination })}
        />
      </Action>

      <Action
        call="postQuantumAddressesToDerive"
        note="Uses managerId, walletId and keyType. No mnemonic."
        run={() => postQuantumAddressesToDerive(managerId, walletId, keyTypeOption())}
      />

      <Action
        call="derivePostQuantumAddresses"
        note="Uses managerId, walletId and keyType. Reads the mnemonic: the device must be unlocked."
        run={() => derivePostQuantumAddresses(managerId, walletId, keyTypeOption())}
      />

      <Action
        call="refreshPostQuantumAddresses"
        note="Asks Platform, with a proof, what the addresses listed above hold."
        run={() => refreshPostQuantumAddresses(managerId, walletId, records.map(record => record.address))}
      />
    </>
  );
}
