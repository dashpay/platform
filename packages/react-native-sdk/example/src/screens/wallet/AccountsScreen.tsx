/**
 * The wallet's accounts (the reference apps' account list): the stored
 * account rows, and every account's balance from memory. Tapping an account
 * opens its detail (addresses, outputs, extended public key).
 *
 * The wallet is the `walletId` param, else the session's. testIDs of the
 * rows: `walletAccounts-row-<n>`, in the order of the rows.
 */
import React, { useState } from 'react';
import { walletAccounts } from '@dashevo/react-native-sdk';
import type { StoredAccount } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Section, TextField } from '../../components/fields';
import { useNavigation } from '../../navigation/Navigator';
import type { ScreenProps } from '../../navigation/types';
import { useSession } from '../../session';
import { Row, rowsOf } from './parts';
import { duffsToDash } from './walletLogic';

/** The params that name one account, for its detail screen. */
export function accountParams(
  walletId: string,
  account: StoredAccount,
): Record<string, string> {
  return {
    walletId,
    accountType: String(account.accountType),
    accountIndex: String(account.accountIndex),
    standardTag: String(account.standardTag),
    registrationIndex: String(account.registrationIndex),
    keyClass: String(account.keyClass),
    userIdentityId: account.userIdentityId ?? '',
    friendIdentityId: account.friendIdentityId ?? '',
    extendedPublicKeyBytes: account.extendedPublicKeyBytes ?? '',
    title: account.accountTypeName,
  };
}

export function AccountsScreen({ params }: ScreenProps) {
  const session = useSession();
  const { managerId } = session;
  const { push } = useNavigation();
  const [walletId, setWalletId] = useState(params.walletId ?? session.walletId);
  const [rows, setRows] = useState<StoredAccount[]>([]);

  return (
    <>
      <Section title="Wallet">
        <TextField
          testID="walletAccounts-walletId-input"
          label="walletId"
          value={walletId}
          onChangeText={setWalletId}
        />
      </Section>
      <Action
        call="walletAccounts"
        note="The stored account rows, with the balances the last sync stored. Tap one to open it. Live balances: accountBalances on the wallet's detail."
        run={() => walletAccounts(managerId, walletId)}
        onSuccess={value => setRows(rowsOf<StoredAccount>(value))}
      >
        {rows.map((row, index) => (
          <Row
            key={index}
            testID={`walletAccounts-row-${index}`}
            title={`${row.accountTypeName} #${row.accountIndex}`}
            detail={`confirmed ${duffsToDash(
              row.balanceConfirmed,
            )} DASH, unconfirmed ${duffsToDash(row.balanceUnconfirmed)} DASH`}
            onPress={() =>
              push('walletAccountDetail', accountParams(walletId, row))
            }
          />
        ))}
      </Action>
    </>
  );
}
