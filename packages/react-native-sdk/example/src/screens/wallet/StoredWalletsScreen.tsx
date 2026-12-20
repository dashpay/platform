/**
 * The stored wallets (the reference apps' wallet list) and the orphan
 * mnemonics: a mnemonic stored on the device with no stored wallet row,
 * which the reference apps offer to recover (create the wallet again from
 * it) or delete after a reinstall. Finding orphans and the recover and
 * delete steps are app logic (`walletLogic.ts`); on iOS they also read and
 * delete the Swift SDK's Keychain metadata, which Android does not have.
 *
 * testIDs: the rows `walletStored-row-<walletId>` (tap: make it the session
 * wallet and open its detail), the orphans `walletStored-orphan-<walletId>`
 * and their flows `walletStored-recover-<walletId>` and
 * `walletStored-delete-<walletId>`.
 */
import React, { useState } from 'react';
import { Platform } from 'react-native';
import {
  createWallet,
  deleteWalletKeychainMetadata,
  deleteWalletMnemonic,
  storedWallets,
  walletIdsWithMnemonic,
  walletKeychainMetadata,
  walletMnemonic,
} from '@dashevo/react-native-sdk';
import type { StoredWallet, WalletId } from '@dashevo/react-native-sdk';
import { Action } from '../../components/Action';
import { Section, TextField } from '../../components/fields';
import { withoutOmitted } from '../../inputs';
import { useNavigation } from '../../navigation/Navigator';
import { useSession } from '../../session';
import { Flow, Row, rowsOf, short } from './parts';
import { orphanWalletIds } from './walletLogic';

const NETWORK_NAMES = ['mainnet', 'testnet', 'devnet', 'regtest'];

export function StoredWalletsScreen() {
  const { managerId, walletId, setWalletId } = useSession();
  const { push } = useNavigation();
  const [rows, setRows] = useState<StoredWallet[]>([]);
  const [withMnemonic, setWithMnemonic] = useState<WalletId[]>([]);
  const [deleteId, setDeleteId] = useState<string | null>(null);
  const orphans = orphanWalletIds(withMnemonic, rows);

  return (
    <>
      <Action
        call="storedWallets"
        note="The stored wallet rows of every network. Tap a row to make it the session wallet and open it."
        run={() => storedWallets(managerId)}
        onSuccess={value => setRows(rowsOf<StoredWallet>(value))}
      >
        {rows.map(row => (
          <Row
            key={row.walletId}
            testID={`walletStored-row-${row.walletId}`}
            title={row.name ?? short(row.walletId)}
            detail={`${
              NETWORK_NAMES[row.networkRaw ?? -1] ?? 'network unknown'
            }, synced to ${row.syncedHeight}`}
            onPress={() => {
              setWalletId(row.walletId);
              push('walletDetail', { walletId: row.walletId });
            }}
          />
        ))}
      </Action>

      <Action
        call="walletIdsWithMnemonic"
        note="Every wallet id with a stored mnemonic. Load the stored wallets first: an id without a row is an orphan."
        run={() => walletIdsWithMnemonic(managerId)}
        onSuccess={value => setWithMnemonic(rowsOf<WalletId>(value))}
      />

      <Section
        title="Orphan mnemonics"
        note="Recover creates the wallet again from its mnemonic on this manager's network (on iOS with its stored name). Delete removes the mnemonic (and on iOS its metadata)."
      >
        {orphans.map(id => (
          <React.Fragment key={id}>
            <Row testID={`walletStored-orphan-${id}`} title={short(id)} />
            <Flow
              name={`walletStored-recover-${id}`}
              title="Recover"
              run={async () => {
                const mnemonic = await walletMnemonic(managerId, id);
                if (mnemonic === null) {
                  throw new Error('no mnemonic is stored for this id');
                }
                const metadata =
                  Platform.OS === 'ios'
                    ? await walletKeychainMetadata(managerId, id)
                    : null;
                const created = await createWallet(
                  managerId,
                  withoutOmitted({
                    mnemonic,
                    name: metadata?.name ?? undefined,
                    birthHeight: metadata?.birthHeight ?? undefined,
                  }),
                );
                // A recovered wallet can get a new id (ids are per network):
                // the old entry is then dropped, as both reference apps do.
                if (created.toLowerCase() !== id.toLowerCase()) {
                  await deleteWalletMnemonic(managerId, id);
                }
                return created;
              }}
            />
            <Flow
              name={`walletStored-delete-${id}`}
              title="Delete"
              run={async () => {
                await deleteWalletMnemonic(managerId, id);
                if (Platform.OS === 'ios') {
                  await deleteWalletKeychainMetadata(managerId, id);
                }
                setWithMnemonic(ids => ids.filter(other => other !== id));
                return id;
              }}
            />
          </React.Fragment>
        ))}
      </Section>

      <Action
        call="deleteWalletMnemonic"
        note="Deletes one stored mnemonic. A wallet without it cannot sign."
        run={() => deleteWalletMnemonic(managerId, deleteId ?? walletId)}
      >
        <TextField
          testID="deleteWalletMnemonic-walletId-input"
          label="walletId"
          value={deleteId ?? walletId}
          onChangeText={setDeleteId}
        />
      </Action>
    </>
  );
}
