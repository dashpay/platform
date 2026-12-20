/**
 * Settings > Data: what the SDK keeps on the device (`StorageExplorerView`,
 * `KeychainExplorerView`, `OptionsView`'s data management; `ui/storage/*`,
 * `KeystoreExplorerScreen.kt`, `DataManagementScreen.kt`). Everything here
 * reads, except the clears of Data management, which only the Kotlin SDK
 * has.
 */
import React, { useState } from 'react';
import {
  clearAllData,
  clearDataCategory,
  countDataCategory,
  getDataStatistics,
  keychainService,
  listKeychainItems,
  listWalletStorageEntryNames,
  storageCounts,
} from '@dashevo/react-native-sdk';
import type {
  DataCategory,
  KeychainItem,
  StorageCount,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { ChoiceField, TextField } from '../../components/fields';
import { useNavigation } from '../../navigation/Navigator';
import type { ScreenProps } from '../../navigation/types';
import { useSession } from '../../session';
import { Fields, isoTime, jsonParam, Rows } from './parts';

export function StorageExplorerScreen() {
  const { managerId } = useSession();
  const [counts, setCounts] = useState<StorageCount[] | null>(null);

  return (
    <>
      <Action
        call="storageCounts"
        note="How many rows each stored model holds, on every network: SwiftData models on iOS, Room tables on Android."
        run={() => storageCounts(managerId)}
        onSuccess={value => setCounts(value ?? [])}
      />
      {counts === null ? null : (
        <Rows
          title={`Stored models (${counts.length})`}
          testID="storage-models"
          empty="The SDK reported no models."
          rows={counts.map(row => ({
            testID: `storage-model-${row.model}`,
            title: row.model,
            subtitle: `${row.count} record${row.count === '1' ? '' : 's'}`,
          }))}
        />
      )}
    </>
  );
}

export function KeychainExplorerScreen() {
  const { managerId } = useSession();
  const navigation = useNavigation();
  const [service, setService] = useState('');
  const [items, setItems] = useState<KeychainItem[] | null>(null);
  const [entryNames, setEntryNames] = useState<string[] | null>(null);

  return (
    <>
      <Action
        call="keychainService"
        note="iOS: the Keychain service the Swift SDK files every item under. Fills service."
        run={() => keychainService()}
        onSuccess={value => {
          if (typeof value === 'string') {
            setService(value);
          }
        }}
      />
      <Action
        call="listKeychainItems"
        note="iOS: the metadata of every item under the service, never a stored value."
        run={() => listKeychainItems(service)}
        onSuccess={value => setItems(value ?? [])}
      >
        <TextField
          testID="listKeychainItems-service-input"
          label="service"
          value={service}
          onChangeText={setService}
        />
      </Action>
      {items === null ? null : (
        <Rows
          title={`Keychain items (${items.length})`}
          testID="keychain-items"
          empty="No items under this service."
          rows={items.map(item => ({
            testID: `keychain-item-${item.account}`,
            title: item.account,
            subtitle: `created ${isoTime(item.createdAtMs)}`,
            onPress: () =>
              navigation.push('platformKeychainItem', {
                item: JSON.stringify(item),
              }),
          }))}
        />
      )}
      <Action
        call="listWalletStorageEntryNames"
        note="Android: the names of the Kotlin SDK's wallet storage entries, never a value."
        run={() => listWalletStorageEntryNames(managerId)}
        onSuccess={value => setEntryNames(value ?? [])}
      />
      {entryNames === null ? null : (
        <Rows
          title={`Wallet storage entries (${entryNames.length})`}
          testID="storage-entries"
          empty="The wallet storage holds no entries."
          rows={entryNames.map(name => ({
            testID: `storage-entry-${name}`,
            title: name,
          }))}
        />
      )}
    </>
  );
}

export function KeychainItemScreen({ params }: ScreenProps) {
  const item = jsonParam<KeychainItem>(params.item);
  if (item === undefined) {
    return (
      <Fields
        title="Keychain item"
        testID="keychain-item"
        values={[['item', 'none: open one from the Keychain explorer']]}
      />
    );
  }
  return (
    <>
      <Fields
        title="Keychain item"
        testID="keychain-item"
        values={[
          ['service', item.service],
          ['account', item.account],
          ['created', isoTime(item.createdAtMs)],
          ['modified', isoTime(item.modifiedAtMs)],
          ['accessibleLevel', item.accessibleLevel],
          ['synchronizable', item.synchronizable],
          ['label', item.label],
          ['itemDescription', item.itemDescription],
          ['comment', item.comment],
          ['creator', item.creator],
          ['genericDataBytes', item.genericDataBytes],
        ]}
      />
      <Fields
        title="Generic metadata"
        testID="keychain-item-metadata"
        values={[['genericMetadata', item.genericMetadata]]}
      />
    </>
  );
}

const CATEGORIES = [
  'wallets',
  'transactions',
  'identities',
  'dpns',
  'dashpay',
  'contracts',
  'tokens',
  'platformAddresses',
  'shielded',
  'assetLocks',
] as const satisfies readonly DataCategory[];

export function DataManagementScreen() {
  const { managerId } = useSession();
  const [countCategory, setCountCategory] = useState<DataCategory>('wallets');
  const [clearCategory, setClearCategory] = useState<DataCategory>('tokens');

  return (
    <>
      <Action
        call="getDataStatistics"
        note="iOS: identities, documents, contracts and token balances stored, on every network."
        run={() => getDataStatistics(managerId)}
      />
      <Action
        call="countDataCategory"
        note="Android: the stored rows of a category."
        run={() => countDataCategory(managerId, countCategory)}
      >
        <ChoiceField
          testID="countDataCategory-category"
          label="category"
          options={CATEGORIES}
          value={countCategory}
          onChange={setCountCategory}
        />
      </Action>
      <Action
        call="clearDataCategory"
        note="Android: deletes the stored rows of the category on every network, now, with no confirmation; clearing identities also deletes imported voting keys. Data on the network is unaffected. The Swift SDK has no clear, as the Swift app's buttons do nothing."
        run={() => clearDataCategory(managerId, clearCategory)}
      >
        <ChoiceField
          testID="clearDataCategory-category"
          label="category"
          options={CATEGORIES}
          value={clearCategory}
          onChange={setClearCategory}
        />
      </Action>
      <Action
        call="clearAllData"
        note="Android: deletes every stored row of every category, now, with no confirmation. Cannot be undone."
        run={() => clearAllData(managerId)}
      />
    </>
  );
}
