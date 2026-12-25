/**
 * Restarting sync for a wallet, as the Resync section of the reference apps'
 * Sync tab does for every wallet of the network.
 */
import React from 'react';
import { resyncWallet } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { useSession } from '../../session';

export function ResyncScreen() {
  const { managerId, walletId } = useSession();

  return (
    <Action
      call="resyncWallet"
      note="Uses managerId and walletId. Reads the chain again for this wallet: Core from its birth height, Platform addresses and the shielded pools from the start. Deletes nothing. Running syncs start over on their next pass."
      run={() => resyncWallet(managerId, walletId)}
    />
  );
}
