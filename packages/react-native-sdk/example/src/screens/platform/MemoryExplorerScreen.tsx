/**
 * Settings > Data > Wallet memory explorer (`WalletMemoryExplorerView`,
 * `WalletMemoryExplorerScreen.kt`): what the Rust wallet manager holds in
 * memory now, for the manager and for the session's wallet. Both SDKs
 * make every call here except the identity states (`inMemoryIdentityStates`),
 * which only the Kotlin SDK has.
 *
 * As SwiftExampleApp's explorer does, it also shows how each sync stands, the
 * identity token sync's cached rows, and the wallet's accounts with their
 * pools and outputs (`memoryAccounts.ts`). Those calls have their own buttons
 * on other areas' screens; here one button reads each group.
 *
 * testIDs: the flows `memorySync-read` (rows `memorySync-<call>`),
 * `memoryTokens-read` (`memoryTokens-row-<n>`) and `memoryAccounts-read`
 * (`memoryAccounts-row-<n>`; a tap opens the account).
 */
import React from 'react';
import {
  accountBalances,
  allIdentityTokenSyncRows,
  coreWalletState,
  identityManagerOutOfWalletIds,
  identityManagerWalletIdentities,
  identitySyncConfigSnapshot,
  identityWalletState,
  inMemoryIdentityIds,
  inMemoryIdentityStates,
  inMemorySummary,
  inMemoryWatchedIdentityIds,
  instantSendLockTxids,
  isDashPaySyncing,
  isDashPaySyncRunning,
  isIdentityTokenSyncing,
  isIdentityTokenSyncRunning,
  isPlatformAddressSyncing,
  isPlatformAddressSyncRunning,
  isShieldedSyncing,
  isShieldedSyncRunning,
  isSpvRunning,
  lastPlatformAddressSyncUnixSeconds,
  listWalletIdsAtomic,
  platformAddressProviderState,
  platformAddressSyncConfigSnapshot,
  trackedAssetLocksInMemory,
  walletAccounts,
  walletCoreAddresses,
  walletTxos,
} from '@dashevo/react-native-sdk';
import type {
  AccountBalance,
  IdentityTokenSyncRow,
  StoredAccount,
  StoredCoreAddress,
  StoredTxo,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Section } from '../../components/fields';
import { useNavigation } from '../../navigation/Navigator';
import { useScoped } from '../../scoped';
import { useSession } from '../../session';
import { ago } from '../sync/syncShared';
import { accountParams } from '../wallet/AccountsScreen';
import { Flow, rowsOf } from '../wallet/parts';
import { memoryAccounts } from './memoryAccounts';
import type { MemoryAccount } from './memoryAccounts';
import { Fields, Rows } from './parts';

/** What says how each sync stands. */
const SYNC_READS: readonly {
  call: string;
  read: (managerId: string) => Promise<unknown>;
}[] = [
  { call: 'isSpvRunning', read: isSpvRunning },
  { call: 'isPlatformAddressSyncRunning', read: isPlatformAddressSyncRunning },
  { call: 'isPlatformAddressSyncing', read: isPlatformAddressSyncing },
  {
    call: 'lastPlatformAddressSyncUnixSeconds',
    read: async managerId =>
      ago(await lastPlatformAddressSyncUnixSeconds(managerId)),
  },
  { call: 'isIdentityTokenSyncRunning', read: isIdentityTokenSyncRunning },
  { call: 'isIdentityTokenSyncing', read: isIdentityTokenSyncing },
  { call: 'isDashPaySyncRunning', read: isDashPaySyncRunning },
  { call: 'isDashPaySyncing', read: isDashPaySyncing },
  { call: 'isShieldedSyncRunning', read: isShieldedSyncRunning },
  { call: 'isShieldedSyncing', read: isShieldedSyncing },
];

/** Each read's result as text; one that fails says so and leaves the others shown. */
function readSyncs(managerId: string): Promise<(readonly [string, string])[]> {
  return Promise.all(
    SYNC_READS.map(async ({ call, read }) => {
      try {
        return [call, String(await read(managerId))] as const;
      } catch (error) {
        const reason = error instanceof Error ? error.message : String(error);
        return [call, `unavailable: ${reason}`] as const;
      }
    }),
  );
}

export function MemoryExplorerScreen() {
  const { managerId, walletId } = useSession();
  const { push } = useNavigation();
  const [flags, setFlags] = useScoped<(readonly [string, string])[]>(managerId);
  const [tokenRows, setTokenRows] = useScoped<IdentityTokenSyncRow[]>(managerId);
  const [accounts, setAccounts] = useScoped<MemoryAccount[]>(
    `${managerId}\n${walletId}`,
  );

  return (
    <>
      <Section title="Syncs" note="Uses managerId. How each sync stands now.">
        <Flow
          name="memorySync-read"
          title="Read the syncs"
          run={async () => {
            const read = await readSyncs(managerId);
            setFlags(read);
            return read.length;
          }}
        />
      </Section>
      {flags === null ? null : (
        <Fields title="Syncs" testID="memorySync" values={flags} />
      )}

      <Section
        title="Identity token sync"
        note="Uses managerId. The rows the token sync holds in memory, one per identity and token."
      >
        <Flow
          name="memoryTokens-read"
          title="Read the token rows"
          run={async () => {
            const read = rowsOf<IdentityTokenSyncRow>(
              await allIdentityTokenSyncRows(managerId),
            );
            setTokenRows(read);
            return read.length;
          }}
        />
      </Section>
      {tokenRows === null ? null : (
        <Rows
          title="Token rows"
          testID="memoryTokens"
          empty="No rows cached."
          rows={tokenRows.map((row, index) => ({
            testID: `memoryTokens-row-${index}`,
            title: `balance ${row.balance}, nonce ${row.identityContractNonce}`,
            subtitle: `identity ${row.identityId}\ntoken ${row.tokenId}`,
          }))}
        />
      )}

      <Section
        title="Manager"
        note="The wallet manager's own state."
      />
      <Action
        call="listWalletIdsAtomic"
        note="Every wallet registered in the Rust manager, read in one step."
        run={() => listWalletIdsAtomic(managerId)}
      />
      <Action
        call="platformAddressSyncConfigSnapshot"
        run={() => platformAddressSyncConfigSnapshot(managerId)}
      />
      <Action
        call="identitySyncConfigSnapshot"
        run={() => identitySyncConfigSnapshot(managerId)}
      />
      <Section
        title="Wallet"
        note="The session's walletId, loaded in the manager."
      />
      <Section
        title="Accounts"
        note="Balances and key counts from memory; address pools and unspent outputs from the SDK's stored rows. Tap an account to open it."
      >
        <Flow
          name="memoryAccounts-read"
          title="Read the accounts"
          run={async () => {
            const [balances, stored, addresses, txos] = await Promise.all([
              accountBalances(managerId, walletId),
              walletAccounts(managerId, walletId),
              walletCoreAddresses(managerId, walletId),
              walletTxos(managerId, walletId),
            ]);
            const read = memoryAccounts(
              rowsOf<AccountBalance>(balances),
              rowsOf<StoredAccount>(stored),
              rowsOf<StoredCoreAddress>(addresses),
              rowsOf<StoredTxo>(txos),
            );
            setAccounts(read);
            return read.length;
          }}
        />
      </Section>
      {accounts === null ? null : (
        <Rows
          title="Accounts"
          testID="memoryAccounts"
          empty="No accounts in memory."
          rows={accounts.map(({ title, lines, stored }, index) => ({
            testID: `memoryAccounts-row-${index}`,
            title,
            subtitle: lines.join('\n'),
            onPress:
              stored === null
                ? undefined
                : () =>
                    push('walletAccountDetail', accountParams(walletId, stored)),
          }))}
        />
      )}
      <Action
        call="inMemorySummary"
        run={() => inMemorySummary(managerId, walletId)}
      />
      <Action
        call="inMemoryIdentityIds"
        note="Managed (signing) identities."
        run={() => inMemoryIdentityIds(managerId, walletId)}
      />
      <Action
        call="inMemoryWatchedIdentityIds"
        note="Watched (read-only) identities."
        run={() => inMemoryWatchedIdentityIds(managerId, walletId)}
      />
      <Action
        call="inMemoryIdentityStates"
        note="Every identity with its index and status. Android only."
        run={() => inMemoryIdentityStates(managerId, walletId)}
      />
      <Action
        call="coreWalletState"
        note="The session's wallet, in the Rust manager."
        run={() => coreWalletState(managerId, walletId)}
      />
      <Action
        call="identityWalletState"
        note="The session's wallet, in the Rust manager."
        run={() => identityWalletState(managerId, walletId)}
      />
      <Action
        call="platformAddressProviderState"
        note="The session's wallet, in the Rust manager."
        run={() => platformAddressProviderState(managerId, walletId)}
      />
      <Action
        call="trackedAssetLocksInMemory"
        note="The asset locks the wallet holds in memory now."
        run={() => trackedAssetLocksInMemory(managerId, walletId)}
      />
      <Action
        call="instantSendLockTxids"
        note="The session's wallet, in the Rust manager."
        run={() => instantSendLockTxids(managerId, walletId)}
      />
      <Action
        call="identityManagerOutOfWalletIds"
        note="The session's wallet, in the Rust manager."
        run={() => identityManagerOutOfWalletIds(managerId, walletId)}
      />
      <Action
        call="identityManagerWalletIdentities"
        note="The session's wallet, in the Rust manager."
        run={() => identityManagerWalletIdentities(managerId, walletId)}
      />
    </>
  );
}
