/**
 * The wallet's post-quantum (P2PQKH) Platform addresses, as SwiftExampleApp's
 * `PostQuantumAddressesView` shows them: the stored records, their proven
 * balance, the next receive address, how many are missing and their
 * derivation, and asking Platform what they hold. iOS only: Android rejects
 * every call (the Kotlin SDK has no P2PQKH API). On iOS the manager stores
 * these addresses only when `openManager` was given
 * `iosStoresPostQuantumAddresses: true`, so the screen says so.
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
import { Field, Rows } from './common';

export function PostQuantumAddressesScreen() {
  const { managerId, walletId } = useSession();
  const navigation = useNavigation();
  const [records, setRecords] = useState<PostQuantumAddressRecord[]>([]);
  const [receive, setReceive] = useState<PostQuantumAddress | null>(null);
  const [accountIndex, setAccountIndex] = useState('');
  const [keyType, setKeyType] = useState('');

  const keyTypeOption = () => withoutOmitted({ keyType: numberArg(keyType) });

  return (
    <>
      <Section
        title="Options"
        note="iOS only. Open the manager with iosStoresPostQuantumAddresses true first (Wallets > Manager and wallets > openManager); otherwise the lists are empty and deriving rejects."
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
