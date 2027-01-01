/**
 * One wallet, as the reference apps' wallet detail shows it: balances, the
 * unlock banner's status and the unlock, the seed phrase reveal, the
 * stored wallet metadata (the iOS app's rename), adding the wallet to
 * another network (iOS app feature; here it works where both managers are
 * open), and the way into its accounts, receive, send, transactions, pending
 * operations and key health.
 *
 * The wallet is the `walletId` param, else the session's. testIDs of the
 * links: `walletDetail-open-<screenKey>`; the flow
 * `walletDetail-addToNetwork`; `walletDetail-total` (the sum of the
 * accounts' confirmed balances).
 */
import React, { useState } from 'react';
import { Platform } from 'react-native';
import {
  accountBalances,
  createWallet,
  deleteWalletKeychainMetadata,
  setWalletKeychainMetadata,
  unlockWallet,
  walletBalance,
  walletKeychainMetadata,
  walletMnemonic,
  walletUnlockStatus,
} from '@dashevo/react-native-sdk';
import type {
  AccountBalance,
  Network,
  WalletKeychainMetadata,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import {
  Button,
  ChoiceField,
  Section,
  TextField,
} from '../../components/fields';
import type { ScreenProps } from '../../navigation/types';
import { useNavigation } from '../../navigation/Navigator';
import { optionalText, withoutOmitted } from '../../inputs';
import { NETWORKS } from '../../networks';
import { useSession } from '../../session';
import { postQuantumSearches } from '../addresses/postQuantumSearches';
import { Flow, Line, rowsOf } from './parts';
import { duffsToDash } from './walletLogic';

const LINKS = [
  ['walletAccounts', 'Accounts'],
  ['walletReceive', 'Receive'],
  ['walletSend', 'Send'],
  ['walletTransactions', 'Transactions'],
  ['walletPendingOperations', 'Pending operations'],
  ['walletKeyHealth', 'Key health'],
] as const;

export function WalletDetailScreen({ params }: ScreenProps) {
  const session = useSession();
  const { managerId } = session;
  const { push } = useNavigation();
  const [walletId, setWalletId] = useState(params.walletId ?? session.walletId);
  const [balances, setBalances] = useState<AccountBalance[] | null>(null);
  const [metadata, setMetadata] = useState<WalletKeychainMetadata | null>(null);
  const [name, setName] = useState('');
  const [targetManagerId, setTargetManagerId] = useState('');
  const [targetNetwork, setTargetNetwork] = useState<Network>('mainnet');

  const total =
    balances === null
      ? null
      : balances
          .reduce((sum, row) => sum + BigInt(row.confirmed), 0n)
          .toString();

  return (
    <>
      <Section title="Wallet">
        <TextField
          testID="walletDetail-walletId-input"
          label="walletId"
          value={walletId}
          onChangeText={setWalletId}
        />
        {LINKS.map(([key, title]) => (
          <Button
            key={key}
            testID={`walletDetail-open-${key}`}
            title={title}
            onPress={() => push(key, { walletId })}
          />
        ))}
      </Section>

      <Action
        call="walletBalance"
        note="The Core balance from memory."
        run={() => walletBalance(managerId, walletId)}
      />

      <Action
        call="accountBalances"
        note="Every account's balance from memory: what the account list and DashPay's received balance show."
        run={() => accountBalances(managerId, walletId)}
        onSuccess={value => setBalances(rowsOf<AccountBalance>(value))}
      >
        {total === null ? null : (
          <Line
            testID="walletDetail-total"
            label="Confirmed, all accounts (DASH)"
            value={duffsToDash(total)}
          />
        )}
      </Action>

      <Action
        call="walletUnlockStatus"
        note="What the unlock banner shows: pending account builds, a seed mismatch, a drain running."
        run={() => walletUnlockStatus(managerId, walletId)}
      />

      <Action
        call="unlockWallet"
        note="Verifies the stored seed and lets the SDK finish the DashPay work it deferred."
        run={() => unlockWallet(managerId, walletId)}
        onSuccess={unlocked => {
          if (unlocked === true) {
            postQuantumSearches.searchAgain(managerId, walletId);
          }
        }}
      />

      <Action
        call="walletMnemonic"
        secret
        note="Seed phrase reveal. A host app authenticates the device owner first; the phrase is masked until revealed and never logged."
        run={() => walletMnemonic(managerId, walletId)}
      />

      <Action
        call="walletKeychainMetadata"
        note="The stored record that names the wallet for recovery."
        run={() => walletKeychainMetadata(managerId, walletId)}
        onSuccess={value => setMetadata(value ?? null)}
      />

      <Action
        call="setWalletKeychainMetadata"
        note="Rename, as the iOS app does: writes the name into the stored metadata (the Keychain on iOS, the Kotlin SDK's wallet storage on Android), keeping its networks and birth height from the last read. The stored wallet row keeps its name: the module never writes the SDK's stores."
        run={() =>
          setWalletKeychainMetadata(
            managerId,
            walletId,
            withoutOmitted({
              name: optionalText(name),
              description: metadata?.description ?? undefined,
              networks: metadata?.networks ?? undefined,
              birthHeight: metadata?.birthHeight ?? undefined,
            }),
          )
        }
      >
        <TextField
          testID="setWalletKeychainMetadata-name-input"
          label="name"
          value={name}
          onChangeText={setName}
        />
      </Action>

      <Action
        call="deleteWalletKeychainMetadata"
        note="Deletes the stored record."
        run={() => deleteWalletKeychainMetadata(managerId, walletId)}
      />

      <Section
        title="Add to another network"
        note="Opens nothing: open a manager for the other network first and give its id. The wallet is created there from this wallet's stored mnemonic, scanning from height 0 (on iOS with a Keychain record naming that network)."
      >
        <ChoiceField
          testID="walletDetail-targetNetwork"
          label="its network"
          options={NETWORKS}
          value={targetNetwork}
          onChange={setTargetNetwork}
        />
        <TextField
          testID="walletDetail-targetManagerId-input"
          label="target managerId"
          value={targetManagerId}
          onChangeText={setTargetManagerId}
        />
        <Flow
          name="walletDetail-addToNetwork"
          title="Add to network"
          run={async () => {
            const mnemonic = await walletMnemonic(managerId, walletId);
            if (mnemonic === null) {
              throw new Error(
                "this wallet's mnemonic is not stored on this device",
              );
            }
            const created = await createWallet(
              targetManagerId,
              withoutOmitted({
                mnemonic,
                name: metadata?.name ?? undefined,
                birthHeight: 0,
              }),
            );
            postQuantumSearches.searchAgain(targetManagerId, created);
            if (Platform.OS === 'ios') {
              await setWalletKeychainMetadata(
                targetManagerId,
                created,
                withoutOmitted({
                  name: metadata?.name ?? undefined,
                  description: metadata?.description ?? undefined,
                  networks: [targetNetwork],
                  birthHeight: 0,
                }),
              );
            }
            return created;
          }}
        />
      </Section>
    </>
  );
}
