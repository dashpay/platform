/**
 * The wallet memory explorer's account rows, as SwiftExampleApp's
 * `WalletMemoryExplorerView` shows an account: its balance from memory, its
 * keys, its address pools and its unspent outputs.
 *
 * The balances and key counts are the wallet manager's memory
 * (`accountBalances`). The pools and outputs are the SDK's stored rows
 * (`walletCoreAddresses`, `walletTxos`): the package has no call for the
 * ones in memory, so a pool's gap limit is not shown.
 */
import type {
  AccountBalance,
  StoredAccount,
  StoredAccountKey,
  StoredCoreAddress,
  StoredTxo,
} from '@dashevo/react-native-sdk';
import { duffsToDash, sameAccount } from '../wallet/walletLogic';

const POOLS = ['external', 'internal', 'additional', 'additional (hardened)'];

/** One account of the explorer. */
export interface MemoryAccount {
  title: string;
  lines: string[];
  /** The stored row, which opens the account's detail; `null` when none is stored. */
  stored: StoredAccount | null;
}

/** An account's id as the stored rows write it: `null` for the all-zero id of none. */
function idOrNull(hex: string): string | null {
  return /^0*$/.test(hex) ? null : hex;
}

function keyOf(balance: AccountBalance): StoredAccountKey {
  return {
    accountType: balance.typeTag,
    accountIndex: balance.index,
    standardTag: balance.standardTag,
    registrationIndex: balance.registrationIndex,
    keyClass: balance.keyClass,
    userIdentityId: idOrNull(balance.userIdentityId),
    friendIdentityId: idOrNull(balance.friendIdentityId),
  };
}

export function memoryAccounts(
  balances: readonly AccountBalance[],
  accounts: readonly StoredAccount[],
  addresses: readonly StoredCoreAddress[],
  txos: readonly StoredTxo[],
): MemoryAccount[] {
  return balances.map(balance => {
    const key = keyOf(balance);
    const stored = accounts.find(row => sameAccount(row, key)) ?? null;
    const own = addresses.filter(row => sameAccount(row.account, key));
    const ownAddresses = new Set(own.map(row => row.address));
    const unspent = txos.filter(
      txo => !txo.isSpent && ownAddresses.has(txo.address),
    );
    const pools = [...new Set(own.map(row => row.poolTypeTag))].sort(
      (a, b) => a - b,
    );
    return {
      title: `${stored?.accountTypeName ?? `type ${balance.typeTag}`} #${
        balance.index
      }`,
      lines: [
        `confirmed ${duffsToDash(balance.confirmed)}, unconfirmed ${duffsToDash(
          balance.unconfirmed,
        )}, immature ${duffsToDash(balance.immature)}, locked ${duffsToDash(
          balance.locked,
        )} DASH`,
        `keys used ${balance.keysUsed} of ${balance.keysTotal}`,
        ...pools.map(pool => {
          const rows = own.filter(row => row.poolTypeTag === pool);
          const used = rows
            .filter(row => row.isUsed)
            .map(row => row.addressIndex);
          return `pool ${POOLS[pool] ?? pool}: ${
            rows.length
          } addresses, last used ${
            used.length === 0 ? 'none' : Math.max(...used)
          }`;
        }),
        `unspent outputs: ${unspent.length}${
          unspent.length === 0
            ? ''
            : ` (${unspent
                .map(txo => duffsToDash(txo.amount))
                .join(', ')} DASH)`
        }`,
      ],
      stored,
    };
  });
}
