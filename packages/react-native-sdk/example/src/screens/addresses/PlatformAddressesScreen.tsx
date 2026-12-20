/**
 * The wallet's Platform addresses: the stored rows (each opens its detail),
 * the balances the address wallet holds, and the total. The reference apps
 * show these on the wallet detail and its receive sheet. Each is what the
 * last Platform address sync found, which the Sync tab runs, so the screen
 * says so.
 */
import React, { useState } from 'react';
import {
  platformAddressBalances,
  platformAddresses,
  platformAddressTotalCredits,
} from '@dashevo/react-native-sdk';
import type { PlatformAddressBalance, PlatformAddressRow } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Section } from '../../components/fields';
import { useNavigation } from '../../navigation/Navigator';
import { useSession } from '../../session';
import { Rows, SYNC_FIRST } from './common';

export function PlatformAddressesScreen() {
  const { managerId, walletId } = useSession();
  const navigation = useNavigation();
  const [rows, setRows] = useState<PlatformAddressRow[]>([]);
  const [balances, setBalances] = useState<PlatformAddressBalance[]>([]);

  return (
    <>
      <Section title="Balances come from the last sync" note={SYNC_FIRST} testID="platformAddresses-sync" />

      <Action
        call="platformAddresses"
        note="Uses managerId and walletId. The stored rows; tap one for its detail."
        run={() => platformAddresses(managerId, walletId)}
        onSuccess={value => setRows(value ?? [])}
      >
        <Rows
          testID="platformAddresses-rows"
          rows={rows.map(row => ({
            key: row.addressHash,
            title: row.address,
            detail: `account ${row.accountIndex} index ${row.addressIndex}: ${row.balance} credits${
              row.isUsed ? ', used' : ''
            }`,
            onPress: () =>
              navigation.push('platformAddressDetail', {
                address: row.address,
                addressType: String(row.addressType),
                addressHash: row.addressHash,
                publicKey: row.publicKey,
                accountIndex: String(row.accountIndex),
                addressIndex: String(row.addressIndex),
                derivationPath: row.derivationPath,
                isUsed: String(row.isUsed),
                balance: row.balance,
                nonce: String(row.nonce),
                firstSeenHeight: String(row.firstSeenHeight),
                lastSeenHeight: row.lastSeenHeight,
              }),
          }))}
        />
      </Action>

      <Action
        call="platformAddressBalances"
        note="Uses managerId and walletId. P2PKH addresses only. Android lists only those holding credits."
        run={() => platformAddressBalances(managerId, walletId)}
        onSuccess={value => setBalances(value ?? [])}
      >
        <Rows
          testID="platformAddressBalances-rows"
          rows={balances.map(balance => ({
            key: balance.hash,
            title: balance.hash,
            detail: `type ${balance.addressType}: ${balance.credits} credits`,
          }))}
        />
      </Action>

      <Action
        call="platformAddressTotalCredits"
        note="Uses managerId and walletId. iOS only: Android rejects, the Kotlin SDK has no total."
        run={() => platformAddressTotalCredits(managerId, walletId)}
      />
    </>
  );
}
