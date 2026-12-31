/**
 * The stored wallets (the reference apps' wallet list) and the orphan
 * mnemonics: a mnemonic stored on the device with no stored wallet row,
 * which the reference apps offer to recover (create the wallet again from
 * it) or delete after a reinstall. Finding orphans and the recover and
 * delete steps are app logic (`walletLogic.ts`); on iOS they also read and
 * delete the wallet metadata, as SwiftExampleApp does (KotlinExampleApp
 * keeps none).
 *
 * Deleting a mnemonic cannot be undone, so the orphan list is shown only
 * from two reads that succeeded for the session's current manager (a list
 * not read yet, or read for another manager, is unknown, not empty), and
 * Delete checks again, just before it deletes, that no manager this app
 * opened stores a wallet with that id. Recover never deletes anything: it
 * creates the wallet on the manager of the network the iOS metadata names
 * (`recoveryManager`), scanning from the stored birth height or from 0, and
 * reads both lists again.
 *
 * testIDs: the rows `walletStored-row-<walletId>` (tap: make it the session
 * wallet and open its detail), the orphans `walletStored-orphan-<walletId>`
 * (tap: choose it), `walletStored-orphans-unknown` while the orphans cannot
 * be told, and the flows `walletStored-recover` and `walletStored-delete`
 * of the chosen orphan.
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
import { postQuantumSearches } from '../addresses/postQuantumSearches';
import { usePalette } from '../../theme';
import { Flow, Row, rowsOf, short } from './parts';
import { orphanWalletIds, recoveryManager } from './walletLogic';
import { IdText } from '../../components/identified';

const NETWORK_NAMES = ['mainnet', 'testnet', 'devnet', 'regtest'];

/** A list as read for one manager; `null` while no read of it has succeeded. */
type Read<T> = { managerId: string; values: T[] } | null;

export function StoredWalletsScreen() {
  const palette = usePalette();
  const { managerId, setWalletId, managerNetworks } = useSession();
  const { push } = useNavigation();
  const [rows, setRows] = useState<Read<StoredWallet>>(null);
  const [withMnemonic, setWithMnemonic] = useState<Read<WalletId>>(null);
  const [chosenId, setChosenId] = useState<WalletId | null>(null);
  const [deleteId, setDeleteId] = useState('');

  // Only a read of the session's current manager counts.
  const storedRows =
    rows !== null && rows.managerId === managerId ? rows.values : null;
  const mnemonicIds =
    withMnemonic !== null && withMnemonic.managerId === managerId
      ? withMnemonic.values
      : null;
  const orphans =
    storedRows === null || mnemonicIds === null
      ? null
      : orphanWalletIds(mnemonicIds, storedRows);
  // The chosen orphan, while it still is one.
  const chosen =
    chosenId !== null && orphans !== null && orphans.includes(chosenId)
      ? chosenId
      : null;

  /** The chosen orphan, or a refusal to act without one. */
  const orphanToActOn = (): WalletId => {
    if (chosen === null) {
      throw new Error(
        'choose an orphan first: read both lists for this manager, then tap one',
      );
    }
    return chosen;
  };

  /**
   * Reads both lists of `reading` again after a flow changed them; on a
   * failed read both are unknown again. Whether both reads succeeded.
   */
  const reread = async (reading: string): Promise<boolean> => {
    try {
      const [stored, ids] = await Promise.all([
        storedWallets(reading),
        walletIdsWithMnemonic(reading),
      ]);
      setRows({ managerId: reading, values: rowsOf<StoredWallet>(stored) });
      setWithMnemonic({ managerId: reading, values: rowsOf<WalletId>(ids) });
      return true;
    } catch {
      setRows(null);
      setWithMnemonic(null);
      return false;
    }
  };

  return (
    <>
      <Action
        call="storedWallets"
        note="The stored wallet rows of every network. Tap a row to make it the session wallet and open it."
        run={() => {
          const reading = managerId;
          setRows(null);
          return storedWallets(reading).then(value => {
            setRows({ managerId: reading, values: rowsOf<StoredWallet>(value) });
            return value;
          });
        }}
      >
        {(storedRows ?? []).map(row => (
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
        note="Every wallet id with a stored mnemonic. With the stored wallets of the same manager read too, an id without a row is an orphan."
        run={() => {
          const reading = managerId;
          setWithMnemonic(null);
          return walletIdsWithMnemonic(reading).then(value => {
            setWithMnemonic({
              managerId: reading,
              values: rowsOf<WalletId>(value),
            });
            return value;
          });
        }}
      />

      <Section
        title="Orphan mnemonics"
        note="Recover creates the wallet again from its mnemonic, on a manager this app opened for the network its iOS metadata names (else this manager), scanning from its stored birth height or from 0. Delete removes the mnemonic (and on iOS its metadata) once no opened manager stores that wallet."
      >
        {orphans === null ? (
          <IdText
            testID="walletStored-orphans-unknown"
            style={{ color: palette.muted }}
          >
            Read the stored wallets and the ids with a mnemonic for this
            manager first.
          </IdText>
        ) : null}
        {(orphans ?? []).map(id => (
          <Row
            key={id}
            testID={`walletStored-orphan-${id}`}
            title={short(id)}
            detail={id === chosen ? 'chosen' : 'tap to choose'}
            onPress={() => setChosenId(id)}
          />
        ))}
        <Flow
          name="walletStored-recover"
          title="Recover the chosen orphan"
          run={async () => {
            const id = orphanToActOn();
            const session = managerId;
            const mnemonic = await walletMnemonic(session, id);
            if (mnemonic === null) {
              throw new Error('no mnemonic is stored for this id');
            }
            const metadata =
              Platform.OS === 'ios'
                ? await walletKeychainMetadata(session, id)
                : null;
            const target = recoveryManager(
              session,
              managerNetworks,
              metadata?.networks,
            );
            if ('refusal' in target) {
              throw new Error(target.refusal);
            }
            const created = await createWallet(
              target.managerId,
              withoutOmitted({
                mnemonic,
                name: metadata?.name ?? undefined,
                // An existing wallet may have history: without a stored
                // height it scans from genesis, as both apps recover.
                birthHeight: metadata?.birthHeight ?? 0,
              }),
            );
            postQuantumSearches.searchAgain(target.managerId, created);
            const listsRead = await reread(session);
            const sameId = created.toLowerCase() === id.toLowerCase();
            return {
              walletId: created,
              managerId: target.managerId,
              sameId,
              listsRead,
              ...(sameId
                ? {}
                : {
                    note: 'recovered under another id: the old entry is kept, delete it here once the wallet is checked',
                  }),
            };
          }}
        />
        <Flow
          name="walletStored-delete"
          title="Delete the chosen orphan"
          run={async () => {
            const id = orphanToActOn();
            const session = managerId;
            // Checked now, not from the lists read earlier.
            const managers = [
              ...new Set([session, ...Object.keys(managerNetworks)]),
            ];
            for (const manager of managers) {
              const stored = rowsOf<StoredWallet>(await storedWallets(manager));
              if (orphanWalletIds([id], stored).length === 0) {
                throw new Error(
                  'a manager this app opened stores a wallet with this id: not an orphan, nothing deleted',
                );
              }
            }
            await deleteWalletMnemonic(session, id);
            if (Platform.OS === 'ios') {
              await deleteWalletKeychainMetadata(session, id);
            }
            setWithMnemonic(read =>
              read === null
                ? null
                : {
                    ...read,
                    values: read.values.filter(other => other !== id),
                  },
            );
            return id;
          }}
        />
      </Section>

      <Action
        call="deleteWalletMnemonic"
        note="Deletes the stored mnemonic of the id typed here, whatever wallet it belongs to (no check). A wallet without it cannot sign."
        run={() => deleteWalletMnemonic(managerId, deleteId)}
      >
        <TextField
          testID="deleteWalletMnemonic-walletId-input"
          label="walletId"
          value={deleteId}
          onChangeText={setDeleteId}
        />
      </Action>
    </>
  );
}
