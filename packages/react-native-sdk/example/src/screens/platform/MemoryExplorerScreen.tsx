/**
 * Settings > Data > Wallet memory explorer (`WalletMemoryExplorerView`,
 * `WalletMemoryExplorerScreen.kt`): what the Rust wallet manager holds in
 * memory now, for the manager and for the session's wallet. Both SDKs
 * make every call here except the identity states (`inMemoryIdentityStates`),
 * which only the Kotlin SDK has.
 */
import React from 'react';
import {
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
  listWalletIdsAtomic,
  platformAddressProviderState,
  platformAddressSyncConfigSnapshot,
  trackedAssetLocksInMemory,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Section } from '../../components/fields';
import { useSession } from '../../session';

export function MemoryExplorerScreen() {
  const { managerId, walletId } = useSession();

  return (
    <>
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
