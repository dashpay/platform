/**
 * One account (the reference apps' account detail): its addresses by pool,
 * its unspent outputs and its extended public key. The account comes in the
 * params the account list pushes (`accountParams`); its addresses and
 * outputs are read for the whole wallet and shown for this account.
 *
 * testIDs: `walletAccountDetail-address-<address>` (tap: open the address),
 * `walletAccountDetail-utxo-<n>`.
 */
import React, { useState } from 'react';
import {
  accountExtendedPublicKey,
  walletCoreAddresses,
  walletTxos,
} from '@dashevo/react-native-sdk';
import type {
  StoredAccountKey,
  StoredCoreAddress,
  StoredTxo,
} from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Section, TextField } from '../../components/fields';
import { useNavigation } from '../../navigation/Navigator';
import type { ScreenParams, ScreenProps } from '../../navigation/types';
import { useSession } from '../../session';
import { Line, Row, rowsOf } from './parts';
import { duffsToDash, sameAccount } from './walletLogic';

const POOLS = ['External', 'Internal', 'Additional', 'Additional (hardened)'];

/** The account the params name; a missing number reads as 0, a missing id as none. */
function accountOf(params: ScreenParams): StoredAccountKey {
  const number = (key: string) => Number(params[key] ?? '0');
  const id = (key: string) =>
    params[key] === undefined || params[key] === ''
      ? null
      : (params[key] as string);
  return {
    accountType: number('accountType'),
    accountIndex: number('accountIndex'),
    standardTag: number('standardTag'),
    registrationIndex: number('registrationIndex'),
    keyClass: number('keyClass'),
    userIdentityId: id('userIdentityId'),
    friendIdentityId: id('friendIdentityId'),
  };
}

export function AccountDetailScreen({ params }: ScreenProps) {
  const session = useSession();
  const { managerId } = session;
  const { push } = useNavigation();
  const walletId = params.walletId ?? session.walletId;
  const account = accountOf(params);
  const [addresses, setAddresses] = useState<StoredCoreAddress[]>([]);
  const [txos, setTxos] = useState<StoredTxo[]>([]);
  const [xpubBytes, setXpubBytes] = useState(
    params.extendedPublicKeyBytes ?? '',
  );

  const own = addresses.filter(row => sameAccount(row.account, account));
  const ownAddresses = new Set(own.map(row => row.address));
  const unspent = txos.filter(
    txo => !txo.isSpent && ownAddresses.has(txo.address),
  );

  return (
    <>
      <Section title={params.title ?? 'Account'}>
        <Line label="walletId" value={walletId} />
        <Line
          label="type, index"
          value={`${account.accountType}, ${account.accountIndex}`}
        />
      </Section>

      <Action
        call="walletCoreAddresses"
        note="The wallet's stored Core addresses; this account's are listed by pool. Tap one to open it."
        run={() => walletCoreAddresses(managerId, walletId)}
        onSuccess={value => setAddresses(rowsOf<StoredCoreAddress>(value))}
      >
        {own.map(row => (
          <Row
            key={row.address}
            testID={`walletAccountDetail-address-${row.address}`}
            title={row.address}
            detail={`${POOLS[row.poolTypeTag] ?? `pool ${row.poolTypeTag}`} #${
              row.addressIndex
            }${row.isUsed ? ', used' : ''}`}
            onPress={() =>
              push('walletCoreAddressDetail', {
                walletId,
                address: row.address,
                derivationPath: row.derivationPath,
                publicKey: row.publicKey ?? '',
              })
            }
          />
        ))}
      </Action>

      <Action
        call="walletTxos"
        note="The wallet's stored outputs; this account's unspent ones are listed."
        run={() => walletTxos(managerId, walletId)}
        onSuccess={value => setTxos(rowsOf<StoredTxo>(value))}
      >
        {unspent.map((txo, index) => (
          <Row
            key={txo.outpoint}
            testID={`walletAccountDetail-utxo-${index}`}
            title={`${duffsToDash(txo.amount)} DASH`}
            detail={`${txo.address}, height ${txo.height}${
              txo.isInstantLocked ? ', InstantSend locked' : ''
            }`}
          />
        ))}
      </Action>

      <Action
        call="accountExtendedPublicKey"
        note="iOS: the account's xpub or tpub. Android rejects: the Kotlin SDK has no such conversion."
        run={() => accountExtendedPublicKey(xpubBytes)}
      >
        <TextField
          testID="accountExtendedPublicKey-extendedPublicKeyBytes-input"
          label="extendedPublicKeyBytes (hex)"
          value={xpubBytes}
          onChangeText={setXpubBytes}
        />
      </Action>
    </>
  );
}
