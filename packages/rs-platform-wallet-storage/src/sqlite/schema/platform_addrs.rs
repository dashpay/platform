//! `platform_addresses` + `platform_p2pqkh_addresses` +
//! `platform_address_sync` writers + readers.

use std::collections::BTreeMap;

use rusqlite::{params, Connection, OptionalExtension, Transaction};

use dash_sdk::platform::address_sync::AddressFunds;
use dpp::identity::KeyType;
use key_wallet::bip32::ExtendedPubKey;
use key_wallet::PlatformP2PKHAddress;
use platform_wallet::changeset::PlatformAddressChangeSet;
use platform_wallet::changeset::PlatformAddressSyncStartState;
use platform_wallet::wallet::platform_wallet::WalletId;
use platform_wallet::wallet::{
    P2pqkhAddressBook, P2pqkhAddressBranch, P2pqkhAddressEntry, P2pqkhAddressHash,
    P2pqkhAddressSlot, PerAccountPlatformAddressState, PerWalletPlatformAddressState,
};

use crate::sqlite::error::WalletStorageError;
use crate::sqlite::schema::accounts;
use crate::sqlite::schema::blob;
use crate::sqlite::util::safe_cast;

pub fn apply(
    tx: &Transaction<'_>,
    wallet_id: &WalletId,
    cs: &PlatformAddressChangeSet,
) -> Result<(), WalletStorageError> {
    if !cs.addresses.is_empty() {
        let mut stmt = tx.prepare_cached(
            "INSERT INTO platform_addresses \
                (wallet_id, account_index, address_index, address, balance, nonce, \
                 as_of_height) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) \
             ON CONFLICT(wallet_id, address) DO UPDATE SET \
                account_index = excluded.account_index, \
                address_index = excluded.address_index, \
                balance = excluded.balance, \
                nonce = excluded.nonce, \
                as_of_height = excluded.as_of_height",
        )?;
        for entry in &cs.addresses {
            // The row is keyed by the outer `wallet_id`; an entry that
            // names a different wallet would otherwise be mis-filed. The
            // native FK also rejects an unknown parent, but this typed
            // error pinpoints the mismatch instead of surfacing a raw
            // FOREIGN KEY failure.
            if entry.wallet_id != *wallet_id {
                return Err(WalletStorageError::WalletIdMismatch {
                    expected: *wallet_id,
                    found: entry.wallet_id,
                });
            }
            stmt.execute(params![
                wallet_id.as_slice(),
                i64::from(entry.account_index),
                i64::from(entry.address_index),
                entry.address.as_bytes(),
                safe_cast::u64_to_i64("platform_addresses.balance", entry.funds.balance)?,
                i64::from(entry.funds.nonce),
                safe_cast::u64_to_i64("platform_addresses.as_of_height", entry.funds.as_of_height)?,
            ])?;
        }
    }
    apply_p2pqkh(tx, wallet_id, &cs.p2pqkh_addresses)?;
    if cs.sync_height.is_some()
        || cs.sync_timestamp.is_some()
        || cs.last_known_recent_block.is_some()
    {
        let current: Option<(i64, i64, i64)> = tx
            .query_row(
                "SELECT sync_height, sync_timestamp, last_known_recent_block \
                 FROM platform_address_sync WHERE wallet_id = ?1",
                params![wallet_id.as_slice()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        let (cur_h, cur_t, cur_r) = match current {
            Some((h, t, r)) => (
                safe_cast::i64_to_u64("platform_address_sync.sync_height", h)?,
                safe_cast::i64_to_u64("platform_address_sync.sync_timestamp", t)?,
                safe_cast::i64_to_u64("platform_address_sync.last_known_recent_block", r)?,
            ),
            None => (0u64, 0u64, 0u64),
        };
        // A part the changeset carries is stored as given, also when it is
        // lower than the stored one or zero; a part it does not carry is
        // kept. The cursor is the wallet's, written under the lock its
        // passes hold, so the last one written is the newest. Keeping the
        // larger would leave the store with a cursor ahead of the balance
        // rows a pass wrote with a lower one, and would never store the
        // zero timestamp that says the next pass has to scan.
        let h = cs.sync_height.unwrap_or(cur_h);
        let t = cs.sync_timestamp.unwrap_or(cur_t);
        let r = cs.last_known_recent_block.unwrap_or(cur_r);
        tx.execute(
            "INSERT INTO platform_address_sync \
                (wallet_id, sync_height, sync_timestamp, last_known_recent_block) \
             VALUES (?1, ?2, ?3, ?4) \
             ON CONFLICT(wallet_id) DO UPDATE SET \
                sync_height = excluded.sync_height, \
                sync_timestamp = excluded.sync_timestamp, \
                last_known_recent_block = excluded.last_known_recent_block",
            params![
                wallet_id.as_slice(),
                safe_cast::u64_to_i64("platform_address_sync.sync_height", h)?,
                safe_cast::u64_to_i64("platform_address_sync.sync_timestamp", t)?,
                safe_cast::u64_to_i64("platform_address_sync.last_known_recent_block", r)?,
            ],
        )?;
    }
    Ok(())
}

/// Drop what the store holds of `wallet_id`'s platform address state: its
/// `P2pkh` balance rows, its sync watermark, and the proven state of each of
/// its `P2pqkh` addresses.
///
/// The `P2pqkh` rows stay, with their used markers: a stored wallet holds
/// nothing that derives such an address again, and the three columns going
/// back to NULL is how a load reads an address no proof has spoken for.
pub fn reset(tx: &Transaction<'_>, wallet_id: &WalletId) -> Result<(), WalletStorageError> {
    tx.execute(
        "DELETE FROM platform_addresses WHERE wallet_id = ?1",
        params![wallet_id.as_slice()],
    )?;
    tx.execute(
        "DELETE FROM platform_address_sync WHERE wallet_id = ?1",
        params![wallet_id.as_slice()],
    )?;
    tx.execute(
        "UPDATE platform_p2pqkh_addresses \
         SET balance = NULL, nonce = NULL, as_of_height = NULL \
         WHERE wallet_id = ?1",
        params![wallet_id.as_slice()],
    )?;
    Ok(())
}

/// Write `entries` to `platform_p2pqkh_addresses`.
///
/// An entry records its address, and its proven state when it carries one:
/// an entry without funds leaves the stored state of a row it finds as it
/// is, so a derivation recorded again never forgets a balance. The used
/// marker is only ever set: an entry that does not carry it leaves a stored
/// one as it is.
///
/// A row is one slot's one address for good. An entry that names another
/// address for a stored slot is refused with
/// [`WalletStorageError::P2pqkhAddressConflict`] and nothing of the
/// changeset is written; an address stored at another slot is refused by
/// the table's `UNIQUE (wallet_id, address)`.
fn apply_p2pqkh(
    tx: &Transaction<'_>,
    wallet_id: &WalletId,
    entries: &[P2pqkhAddressEntry],
) -> Result<(), WalletStorageError> {
    if entries.is_empty() {
        return Ok(());
    }
    let mut stmt = tx.prepare_cached(
        "INSERT INTO platform_p2pqkh_addresses \
            (wallet_id, account_index, key_class, key_type, address_index, address, \
             balance, nonce, as_of_height, used) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10) \
         ON CONFLICT(wallet_id, account_index, key_class, key_type, address_index) \
         DO UPDATE SET \
            balance = COALESCE(excluded.balance, balance), \
            nonce = COALESCE(excluded.nonce, nonce), \
            as_of_height = COALESCE(excluded.as_of_height, as_of_height), \
            used = MAX(used, excluded.used) \
         WHERE address = excluded.address",
    )?;
    for entry in entries {
        if entry.wallet_id != *wallet_id {
            return Err(WalletStorageError::WalletIdMismatch {
                expected: *wallet_id,
                found: entry.wallet_id,
            });
        }
        let funds = entry
            .funds
            .map(|funds| {
                Ok::<_, WalletStorageError>((
                    safe_cast::u64_to_i64("platform_p2pqkh_addresses.balance", funds.balance)?,
                    i64::from(funds.nonce),
                    safe_cast::u64_to_i64(
                        "platform_p2pqkh_addresses.as_of_height",
                        funds.as_of_height,
                    )?,
                ))
            })
            .transpose()?;
        let P2pqkhAddressSlot {
            branch:
                P2pqkhAddressBranch {
                    account_index,
                    key_class,
                    key_type,
                },
            address_index,
        } = entry.slot;
        let written = stmt.execute(params![
            wallet_id.as_slice(),
            i64::from(account_index),
            i64::from(key_class),
            i64::from(key_type as u8),
            i64::from(address_index),
            entry.hash.as_slice(),
            funds.map(|(balance, _, _)| balance),
            funds.map(|(_, nonce, _)| nonce),
            funds.map(|(_, _, as_of_height)| as_of_height),
            entry.used,
        ])?;
        // The upsert's `WHERE` skipped the row: the slot holds another address.
        if written == 0 {
            return Err(WalletStorageError::P2pqkhAddressConflict {
                account_index,
                address_index,
            });
        }
    }
    Ok(())
}

/// Row from `platform_addresses` keyed by wallet for tests/load.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlatformAddressRow {
    pub account_index: u32,
    pub address_index: u32,
    pub address: PlatformP2PKHAddress,
    pub funds: AddressFunds,
}

/// Decode every address row for one wallet, including unregistered accounts.
pub fn list_per_wallet(
    conn: &Connection,
    wallet_id: &WalletId,
) -> Result<Vec<PlatformAddressRow>, WalletStorageError> {
    let mut stmt = conn.prepare(
        "SELECT account_index, address_index, length(address), address, balance, nonce, as_of_height \
         FROM platform_addresses WHERE wallet_id = ?1 \
         ORDER BY account_index, address_index, address",
    )?;
    let mut rows = stmt.query(params![wallet_id.as_slice()])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        blob::check_fixed_width(
            row.get::<_, i64>(2)?,
            20,
            "platform_addresses.address is not 20 bytes",
        )?;
        let address_bytes: Vec<u8> = row.get(3)?;
        out.push(decode_address_row(
            row.get(0)?,
            row.get(1)?,
            &address_bytes,
            row.get(4)?,
            row.get(5)?,
            row.get(6)?,
        )?);
    }
    Ok(out)
}

/// Reassemble the per-account committed state for one wallet from its
/// `platform_payment` registrations (xpub per account index) and its
/// `platform_addresses` rows (the derived address set + known balances).
///
/// Each registration becomes one [`PerAccountPlatformAddressState`]; the
/// address rows whose `account_index` matches populate its `addresses`
/// bijection and `found` balance map via
/// [`PerAccountPlatformAddressState::insert_persisted_entry`]. Address
/// rows for an account with no registration are skipped — without the
/// xpub the provider can't extend that account's gap window, so there's
/// nothing to restore.
fn build_per_account(
    registrations: &[accounts::PlatformPaymentRegistration],
    address_rows: &[PlatformAddressRow],
) -> PerWalletPlatformAddressState {
    let mut per_account = PerWalletPlatformAddressState::new();
    for (account_index, xpub) in registrations {
        per_account.insert(
            *account_index,
            account_state_from_rows(*xpub, *account_index, address_rows),
        );
    }
    per_account
}

/// Build one account's state from its xpub and the address rows that
/// belong to it.
fn account_state_from_rows(
    xpub: ExtendedPubKey,
    account_index: u32,
    address_rows: &[PlatformAddressRow],
) -> PerAccountPlatformAddressState {
    let mut state = PerAccountPlatformAddressState::from_persisted(
        xpub,
        Default::default(),
        Default::default(),
    );
    for row in address_rows
        .iter()
        .filter(|r| r.account_index == account_index)
    {
        state.insert_persisted_entry(row.address_index, row.address, row.funds);
    }
    state
}

/// Build `PlatformAddressSyncStartState` for one wallet: its sync
/// cursor plus the per-account committed state
/// reconstructed from registrations + address rows.
#[cfg(any(test, feature = "__test-helpers"))]
pub fn load_state(
    conn: &Connection,
    wallet_id: &WalletId,
) -> Result<PlatformAddressSyncStartState, WalletStorageError> {
    load_entry(conn, wallet_id).map(|(state, _)| state)
}

/// Read one wallet inside the caller's snapshot, retaining the raw address count.
pub(crate) fn load_entry(
    conn: &Connection,
    wallet_id: &WalletId,
) -> Result<LoadAllEntry, WalletStorageError> {
    let row: Option<(i64, i64, i64)> = conn
        .query_row(
            "SELECT sync_height, sync_timestamp, last_known_recent_block \
             FROM platform_address_sync WHERE wallet_id = ?1",
            params![wallet_id.as_slice()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    let (h, t, r) = match row {
        Some((h, t, r)) => (
            safe_cast::i64_to_u64("platform_address_sync.sync_height", h)?,
            safe_cast::i64_to_u64("platform_address_sync.sync_timestamp", t)?,
            safe_cast::i64_to_u64("platform_address_sync.last_known_recent_block", r)?,
        ),
        None => (0u64, 0u64, 0u64),
    };
    let registrations = accounts::list_platform_payment_registrations(conn, wallet_id)?;
    let address_rows = list_per_wallet(conn, wallet_id)?;
    let p2pqkh = p2pqkh_rows(conn, Some(wallet_id))?
        .remove(wallet_id)
        .transpose()?
        .unwrap_or_default();
    let address_row_count = address_rows.len() + p2pqkh.len();
    Ok((
        PlatformAddressSyncStartState {
            per_account: build_per_account(&registrations, &address_rows),
            p2pqkh,
            sync_height: h,
            sync_timestamp: t,
            last_known_recent_block: r,
        },
        address_row_count,
    ))
}

/// Reject unattributable corrupt IDs before per-wallet isolation skips them.
pub(crate) fn validate_wallet_ids(conn: &Connection) -> Result<(), WalletStorageError> {
    for (sql, column) in [
        (
            "SELECT typeof(wallet_id), length(wallet_id), wallet_id FROM platform_address_sync \
             WHERE length(wallet_id) != 32 OR typeof(wallet_id) != 'blob' LIMIT 1",
            "platform_address_sync.wallet_id",
        ),
        (
            "SELECT typeof(wallet_id), length(wallet_id), wallet_id FROM platform_addresses \
             WHERE length(wallet_id) != 32 OR typeof(wallet_id) != 'blob' LIMIT 1",
            "platform_addresses.wallet_id",
        ),
        (
            "SELECT typeof(wallet_id), length(wallet_id), wallet_id FROM platform_p2pqkh_addresses \
             WHERE length(wallet_id) != 32 OR typeof(wallet_id) != 'blob' LIMIT 1",
            "platform_p2pqkh_addresses.wallet_id",
        ),
        (
            "SELECT typeof(wallet_id), length(wallet_id), wallet_id FROM account_registrations \
             WHERE account_type = 'platform_payment' \
             AND (length(wallet_id) != 32 OR typeof(wallet_id) != 'blob') LIMIT 1",
            "account_registrations.wallet_id",
        ),
    ] {
        let mut stmt = conn.prepare_cached(sql)?;
        let mut rows = stmt.query([])?;
        if let Some(row) = rows.next()? {
            let kind: String = row.get(0)?;
            if kind != "blob" {
                return Err(WalletStorageError::blob_decode(column));
            }
            let length: i64 = row.get(1)?;
            if column == "account_registrations.wallet_id" {
                blob::check_fixed_width(length, 32, column)?;
            } else if length != 32 {
                return Err(WalletStorageError::InvalidWalletIdLength {
                    column,
                    actual: usize::try_from(length).unwrap_or(usize::MAX),
                });
            }
            let bytes: Vec<u8> = row.get(2)?;
            super::id32(column, &bytes)?;
        }
    }
    Ok(())
}

/// Total `platform_addresses` row count per wallet — used by tests
/// that want a stable lower-bound check without re-deriving the
/// address.
#[cfg(any(test, feature = "__test-helpers"))]
pub fn count_per_wallet(
    conn: &Connection,
    wallet_id: &WalletId,
) -> Result<usize, WalletStorageError> {
    let n: i64 = conn.query_row(
        "SELECT COUNT(*) FROM platform_addresses WHERE wallet_id = ?1",
        params![wallet_id.as_slice()],
        |row| row.get(0),
    )?;
    Ok(usize::try_from(n).unwrap_or(usize::MAX))
}

/// One wallet's Platform address state, as [`load_entry`] reads it:
/// `(sync_state, address_row_count)`.
///
/// `address_row_count` is the number of `platform_addresses` and
/// `platform_p2pqkh_addresses` rows for the
/// wallet — `load()` uses it (with the watermark and per_account) to
/// decide whether the wallet carries any platform state worth surfacing.
/// That makes a silently skipped row change a DECISION, not just data,
/// which is half of why a failure here costs the whole wallet.
pub type LoadAllEntry = (PlatformAddressSyncStartState, usize);

/// Per-wallet scan outcome: a wallet's rows, or the first failure met in
/// them.
///
/// `platform_addresses` carries `balance`, so a skipped row would quietly
/// lower a reported balance. The unit of loss is therefore the whole wallet:
/// either every one of its rows was read, or none of its state is offered.
type PerWallet<T> = BTreeMap<WalletId, Result<T, WalletStorageError>>;

/// Record `err` against `wallet_id`, keeping the FIRST failure — a later row
/// cannot explain the wallet's loss better than the row that caused it.
fn fail_wallet<T>(out: &mut PerWallet<T>, wallet_id: WalletId, err: WalletStorageError) {
    match out.entry(wallet_id) {
        std::collections::btree_map::Entry::Occupied(mut slot) => {
            if slot.get().is_ok() {
                *slot.get_mut() = Err(err);
            }
        }
        std::collections::btree_map::Entry::Vacant(slot) => {
            slot.insert(Err(err));
        }
    }
}

/// Bulk reader. Cost is a fixed number of grouped scans —
/// one over `platform_address_sync`, one over `platform_addresses`, one
/// over `platform_p2pqkh_addresses`, and one over the `platform_payment`
/// `account_registrations` — regardless of wallet count, rather than a
/// per-wallet fan-out.
///
/// Driven by [`wallets::list_ids`](crate::sqlite::schema::wallets::list_ids):
/// orphaned `platform_addresses` / `platform_address_sync` rows whose
/// `wallet_id` is absent from `wallet_metadata` are intentionally NOT
/// surfaced. Native foreign keys prevent such orphans; a future re-wire
/// that needs them must restore the id-union over the area tables.
#[cfg(any(test, feature = "__test-helpers"))]
pub fn load_all(conn: &Connection) -> Result<PerWallet<LoadAllEntry>, WalletStorageError> {
    let mut sync_by_wallet = all_sync_state(conn)?;
    let mut addresses_by_wallet = all_address_rows(conn)?;
    let mut registrations_by_wallet = accounts::all_platform_payment_registrations(conn)?;
    let mut p2pqkh_by_wallet = p2pqkh_rows(conn, None)?;

    let mut out: PerWallet<LoadAllEntry> = BTreeMap::new();
    for wallet_id in crate::sqlite::schema::wallets::list_ids(conn)? {
        // A wallet with no rows in a table is not a failure: it maps to the
        // same empty defaults it always did.
        let sync = sync_by_wallet.remove(&wallet_id).unwrap_or(Ok((0, 0, 0)));
        let address_rows = addresses_by_wallet
            .remove(&wallet_id)
            .unwrap_or(Ok(Vec::new()));
        let registrations = registrations_by_wallet
            .remove(&wallet_id)
            .unwrap_or(Ok(Vec::new()));

        let p2pqkh = p2pqkh_by_wallet
            .remove(&wallet_id)
            .unwrap_or(Ok(P2pqkhAddressBook::default()));

        let entry = match (sync, address_rows, registrations, p2pqkh) {
            (Ok((h, t, r)), Ok(address_rows), Ok(registrations), Ok(p2pqkh)) => {
                let address_row_count = address_rows.len() + p2pqkh.len();
                Ok((
                    PlatformAddressSyncStartState {
                        per_account: build_per_account(&registrations, &address_rows),
                        p2pqkh,
                        sync_height: h,
                        sync_timestamp: t,
                        last_known_recent_block: r,
                    },
                    address_row_count,
                ))
            }
            // First failure across the four scans, in scan order.
            (Err(err), _, _, _)
            | (_, Err(err), _, _)
            | (_, _, Err(err), _)
            | (_, _, _, Err(err)) => Err(err),
        };
        out.insert(wallet_id, entry);
    }
    Ok(out)
}

/// One grouped scan of `platform_address_sync` → `(sync_height,
/// sync_timestamp, last_known_recent_block)` per wallet.
#[cfg(any(test, feature = "__test-helpers"))]
fn all_sync_state(conn: &Connection) -> Result<PerWallet<(u64, u64, u64)>, WalletStorageError> {
    let mut stmt = conn.prepare(
        "SELECT wallet_id, sync_height, sync_timestamp, last_known_recent_block \
         FROM platform_address_sync",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, Vec<u8>>(0)?,
            row.get::<_, i64>(1)?,
            row.get::<_, i64>(2)?,
            row.get::<_, i64>(3)?,
        ))
    })?;
    let mut out: PerWallet<(u64, u64, u64)> = BTreeMap::new();
    for r in rows {
        let (wid_bytes, h, t, recent) = r?;
        // A wallet id that is not 32 bytes belongs to no wallet, so there is
        // nobody to attribute it to: it stays file-fatal, like `list_ids`.
        let wallet_id = wallet_id_from_bytes("platform_address_sync.wallet_id", &wid_bytes)?;
        let watermarks = (|| {
            Ok((
                safe_cast::i64_to_u64("platform_address_sync.sync_height", h)?,
                safe_cast::i64_to_u64("platform_address_sync.sync_timestamp", t)?,
                safe_cast::i64_to_u64("platform_address_sync.last_known_recent_block", recent)?,
            ))
        })();
        match watermarks {
            Ok(watermarks) => {
                out.insert(wallet_id, Ok(watermarks));
            }
            Err(err) => fail_wallet(&mut out, wallet_id, err),
        }
    }
    Ok(out)
}

/// One grouped scan of `platform_addresses` → the decoded rows per
/// wallet, ordered for stable per-account grouping.
#[cfg(any(test, feature = "__test-helpers"))]
fn all_address_rows(
    conn: &Connection,
) -> Result<PerWallet<Vec<PlatformAddressRow>>, WalletStorageError> {
    // length(address) is read first (O(1)) so an oversize or wrong-width
    // address blob is caught before materializing the Vec.
    let mut stmt = conn.prepare(
        "SELECT wallet_id, account_index, address_index, length(address), address, balance, nonce, \
                as_of_height \
         FROM platform_addresses ORDER BY wallet_id, account_index, address_index, address",
    )?;
    let mut rows = stmt.query([])?;
    let mut out: PerWallet<Vec<PlatformAddressRow>> = BTreeMap::new();
    while let Some(row) = rows.next()? {
        let wid_bytes: Vec<u8> = row.get(0)?;
        let account_index: i64 = row.get(1)?;
        let address_index: i64 = row.get(2)?;
        let address_width: i64 = row.get(3)?;
        let address_bytes: Vec<u8> = row.get(4)?;
        let balance: i64 = row.get(5)?;
        let nonce: i64 = row.get(6)?;
        let as_of_height: i64 = row.get(7)?;
        // Same rule as the sync scan: an unattributable id stays file-fatal.
        let wallet_id = wallet_id_from_bytes("platform_addresses.wallet_id", &wid_bytes)?;
        let decoded = blob::check_fixed_width(
            address_width,
            20,
            "platform_addresses.address is not 20 bytes",
        )
        .and_then(|()| {
            decode_address_row(
                account_index,
                address_index,
                &address_bytes,
                balance,
                nonce,
                as_of_height,
            )
        });
        match decoded {
            // A wallet already recorded as failed keeps its first cause;
            // its remaining rows cannot change the outcome.
            Ok(decoded) => {
                if let Ok(rows) = out.entry(wallet_id).or_insert_with(|| Ok(Vec::new())) {
                    rows.push(decoded);
                }
            }
            Err(err) => fail_wallet(&mut out, wallet_id, err),
        }
    }
    Ok(out)
}

/// One grouped scan of `platform_p2pqkh_addresses` → each wallet's
/// [`P2pqkhAddressBook`]; `only` restricts the scan to one wallet.
///
/// A row that cannot be read fails its whole wallet, as a
/// `platform_addresses` row does: these rows carry a balance too, and a
/// skipped one would quietly lower what the wallet reports. It fails that
/// wallet only: the other wallets of the file load.
fn p2pqkh_rows(
    conn: &Connection,
    only: Option<&WalletId>,
) -> Result<PerWallet<P2pqkhAddressBook>, WalletStorageError> {
    // length(address) is read before the address (O(1)) so a wrong-width
    // address blob is caught before materializing the Vec.
    let mut stmt = conn.prepare(match only {
        None => {
            "SELECT wallet_id, account_index, key_class, key_type, address_index, length(address), \
                    address, balance, nonce, as_of_height, used \
             FROM platform_p2pqkh_addresses \
             ORDER BY wallet_id, account_index, key_class, key_type, address_index"
        }
        Some(_) => {
            "SELECT wallet_id, account_index, key_class, key_type, address_index, length(address), \
                    address, balance, nonce, as_of_height, used \
             FROM platform_p2pqkh_addresses WHERE wallet_id = ?1 \
             ORDER BY account_index, key_class, key_type, address_index"
        }
    })?;
    let mut rows = match only {
        None => stmt.query([])?,
        Some(wallet_id) => stmt.query(params![wallet_id.as_slice()])?,
    };
    let mut out: PerWallet<P2pqkhAddressBook> = BTreeMap::new();
    while let Some(row) = rows.next()? {
        // Only the id is read before the row has an owner: an unattributable
        // id stays file-fatal, as in the sync scan. Everything after it is
        // part of that wallet's result, so a column that does not read (text
        // in a number column, say) costs that wallet and no other.
        let wid_bytes: Vec<u8> = row.get(0)?;
        let wallet_id = wallet_id_from_bytes("platform_p2pqkh_addresses.wallet_id", &wid_bytes)?;
        let decoded = (|| {
            let account_index: i64 = row.get(1)?;
            let key_class: i64 = row.get(2)?;
            let key_type: i64 = row.get(3)?;
            let address_index: i64 = row.get(4)?;
            let address_width: i64 = row.get(5)?;
            blob::check_fixed_width(
                address_width,
                32,
                "platform_p2pqkh_addresses.address is not 32 bytes",
            )?;
            let address_bytes: Vec<u8> = row.get(6)?;
            let balance: Option<i64> = row.get(7)?;
            let nonce: Option<i64> = row.get(8)?;
            let as_of_height: Option<i64> = row.get(9)?;
            let used: bool = row.get(10)?;
            let (slot, hash, funds) = decode_p2pqkh_row(
                account_index,
                key_class,
                key_type,
                address_index,
                &address_bytes,
                balance.zip(nonce).zip(as_of_height),
            )?;
            Ok::<_, WalletStorageError>((slot, hash, funds, used))
        })();
        match decoded {
            Ok((slot, hash, funds, used)) => {
                let agrees = match out
                    .entry(wallet_id)
                    .or_insert_with(|| Ok(P2pqkhAddressBook::default()))
                {
                    Ok(book) => book.restore(slot, hash, funds, used),
                    // A wallet already recorded as failed keeps its first
                    // cause; its remaining rows cannot change the outcome.
                    Err(_) => true,
                };
                // The table's primary key and its `UNIQUE (wallet_id,
                // address)` keep two rows from disagreeing, so this refuses
                // nothing a database written here can hold.
                if !agrees {
                    fail_wallet(
                        &mut out,
                        wallet_id,
                        WalletStorageError::blob_decode(
                            "platform_p2pqkh_addresses rows disagree on an address",
                        ),
                    );
                }
            }
            Err(err) => fail_wallet(&mut out, wallet_id, err),
        }
    }
    Ok(out)
}

/// Decode one `platform_p2pqkh_addresses` row. `funds` is the row's
/// `((balance, nonce), as_of_height)`, absent when no proof has spoken for
/// the address.
fn decode_p2pqkh_row(
    account_index: i64,
    key_class: i64,
    key_type: i64,
    address_index: i64,
    address_bytes: &[u8],
    funds: Option<((i64, i64), i64)>,
) -> Result<(P2pqkhAddressSlot, P2pqkhAddressHash, Option<AddressFunds>), WalletStorageError> {
    let hash = P2pqkhAddressHash::try_from(address_bytes).map_err(|_| {
        WalletStorageError::blob_decode("platform_p2pqkh_addresses.address is not 32 bytes")
    })?;
    let key_type = u8::try_from(key_type)
        .ok()
        .and_then(|key_type| KeyType::try_from(key_type).ok())
        .ok_or_else(|| {
            WalletStorageError::blob_decode("platform_p2pqkh_addresses.key_type is not a key type")
        })?;
    let slot = P2pqkhAddressSlot {
        branch: P2pqkhAddressBranch {
            account_index: safe_cast::i64_to_u32(
                "platform_p2pqkh_addresses.account_index",
                account_index,
            )?,
            key_class: safe_cast::i64_to_u32("platform_p2pqkh_addresses.key_class", key_class)?,
            key_type,
        },
        address_index: safe_cast::i64_to_u32(
            "platform_p2pqkh_addresses.address_index",
            address_index,
        )?,
    };
    let funds = funds
        .map(|((balance, nonce), as_of_height)| {
            Ok::<_, WalletStorageError>(AddressFunds {
                balance: safe_cast::i64_to_u64("platform_p2pqkh_addresses.balance", balance)?,
                nonce: safe_cast::i64_to_u32("platform_p2pqkh_addresses.nonce", nonce)?,
                as_of_height: safe_cast::i64_to_u64(
                    "platform_p2pqkh_addresses.as_of_height",
                    as_of_height,
                )?,
            })
        })
        .transpose()?;
    Ok((slot, hash, funds))
}

/// Decode one `platform_addresses` row into a [`PlatformAddressRow`].
fn decode_address_row(
    account_index: i64,
    address_index: i64,
    address_bytes: &[u8],
    balance: i64,
    nonce: i64,
    as_of_height: i64,
) -> Result<PlatformAddressRow, WalletStorageError> {
    if address_bytes.len() != 20 {
        return Err(WalletStorageError::blob_decode(
            "platform_addresses.address column is not 20 bytes",
        ));
    }
    let mut hash160 = [0u8; 20];
    hash160.copy_from_slice(address_bytes);
    let balance = safe_cast::i64_to_u64("platform_addresses.balance", balance)?;
    let as_of_height = safe_cast::i64_to_u64("platform_addresses.as_of_height", as_of_height)?;
    let nonce = safe_cast::i64_to_u32("platform_addresses.nonce", nonce)?;
    let account_index = safe_cast::i64_to_u32("platform_addresses.account_index", account_index)?;
    let address_index = safe_cast::i64_to_u32("platform_addresses.address_index", address_index)?;
    Ok(PlatformAddressRow {
        account_index,
        address_index,
        address: PlatformP2PKHAddress::new(hash160),
        funds: AddressFunds {
            balance,
            nonce,
            as_of_height,
        },
    })
}

fn wallet_id_from_bytes(
    column: &'static str,
    bytes: &[u8],
) -> Result<WalletId, WalletStorageError> {
    super::id32(column, bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sqlite::migrations;

    /// `decode_address_row`'s three `u32` boundary casts (nonce,
    /// account_index, address_index) must stamp `SafeCastTarget::U32`: each
    /// is a `u32::try_from`, so a corrupt row that overflows `u32` overflows
    /// *that* type — the diagnostic must name it, not `u64`, or an operator
    /// is misdirected to the wrong boundary.
    #[test]
    fn decode_address_row_overflow_reports_u32_target() {
        let over = i64::from(u32::MAX) + 1;
        let addr = [0u8; 20];
        for (label, err) in [
            (
                "platform_addresses.nonce",
                decode_address_row(0, 0, &addr, 0, over, 0).unwrap_err(),
            ),
            (
                "platform_addresses.account_index",
                decode_address_row(over, 0, &addr, 0, 0, 0).unwrap_err(),
            ),
            (
                "platform_addresses.address_index",
                decode_address_row(0, over, &addr, 0, 0, 0).unwrap_err(),
            ),
        ] {
            match err {
                WalletStorageError::IntegerOverflow { field, target, .. } => {
                    assert_eq!(field, label, "field must name the overflowing column");
                    assert_eq!(
                        target,
                        safe_cast::SafeCastTarget::U32,
                        "{label} is a u32 cast; target must be U32, not U64"
                    );
                }
                other => panic!("expected IntegerOverflow for {label}, got {other:?}"),
            }
        }
    }

    /// A malformed `wallet_id` must be reported against the table it was
    /// found in, or recovery sends an operator to the wrong table.
    #[test]
    fn validate_wallet_ids_names_the_table_holding_the_bad_id() {
        let short = [0x5Au8; 31];
        for (insert, expected) in [
            (
                "INSERT INTO platform_address_sync \
                     (wallet_id, sync_height, sync_timestamp, last_known_recent_block) \
                 VALUES (?1, 0, 0, 0)",
                "platform_address_sync.wallet_id",
            ),
            (
                "INSERT INTO platform_addresses \
                     (wallet_id, account_index, address_index, address, balance, nonce) \
                 VALUES (?1, 0, 0, X'01', 0, 0)",
                "platform_addresses.wallet_id",
            ),
            (
                "INSERT INTO platform_p2pqkh_addresses \
                     (wallet_id, account_index, key_class, key_type, address_index, address) \
                 VALUES (?1, 0, 0, 5, 0, zeroblob(32))",
                "platform_p2pqkh_addresses.wallet_id",
            ),
        ] {
            let mut conn = Connection::open_in_memory().unwrap();
            migrations::run(&mut conn).unwrap();
            conn.execute_batch("PRAGMA foreign_keys = OFF; PRAGMA ignore_check_constraints = ON;")
                .unwrap();
            conn.execute(insert, params![&short[..]]).unwrap();
            match validate_wallet_ids(&conn).unwrap_err() {
                WalletStorageError::InvalidWalletIdLength { column, actual } => {
                    assert_eq!(
                        column, expected,
                        "the error must name the table holding the row"
                    );
                    assert_eq!(actual, 31);
                }
                other => panic!("expected InvalidWalletIdLength for {expected}, got {other:?}"),
            }
        }
    }

    #[test]
    fn should_report_table_qualified_error_for_text_wallet_id() {
        let valid_blob = [0x5Au8; 32];
        let short_blob = [0x5Au8; 31];
        let text_id = "a".repeat(32);

        for (insert, expected, uses_blob_decode_for_length) in [
            (
                "INSERT INTO platform_address_sync \
                     (wallet_id, sync_height, sync_timestamp, last_known_recent_block) \
                 VALUES (?1, 0, 0, 0)",
                "platform_address_sync.wallet_id",
                false,
            ),
            (
                "INSERT INTO platform_addresses \
                     (wallet_id, account_index, address_index, address, balance, nonce) \
                 VALUES (?1, 0, 0, X'01', 0, 0)",
                "platform_addresses.wallet_id",
                false,
            ),
            (
                "INSERT INTO platform_p2pqkh_addresses \
                     (wallet_id, account_index, key_class, key_type, address_index, address) \
                 VALUES (?1, 0, 0, 5, 0, zeroblob(32))",
                "platform_p2pqkh_addresses.wallet_id",
                false,
            ),
            (
                "INSERT INTO account_registrations \
                     (wallet_id, account_type, account_index, account_xpub_bytes) \
                 VALUES (?1, 'platform_payment', 0, X'00')",
                "account_registrations.wallet_id",
                true,
            ),
        ] {
            // A 32-byte BLOB passes validation.
            let mut conn = Connection::open_in_memory().unwrap();
            migrations::run(&mut conn).unwrap();
            conn.execute_batch("PRAGMA foreign_keys = OFF; PRAGMA ignore_check_constraints = ON;")
                .unwrap();
            conn.execute(insert, params![&valid_blob[..]]).unwrap();
            validate_wallet_ids(&conn)
                .unwrap_or_else(|e| panic!("valid 32-byte BLOB in {expected} failed: {e:?}"));

            // A wrong-length BLOB keeps its existing table-qualified error.
            let mut conn = Connection::open_in_memory().unwrap();
            migrations::run(&mut conn).unwrap();
            conn.execute_batch("PRAGMA foreign_keys = OFF; PRAGMA ignore_check_constraints = ON;")
                .unwrap();
            conn.execute(insert, params![&short_blob[..]]).unwrap();
            match validate_wallet_ids(&conn).unwrap_err() {
                WalletStorageError::BlobDecode { reason } if uses_blob_decode_for_length => {
                    assert_eq!(reason, expected);
                }
                WalletStorageError::InvalidWalletIdLength { column, actual }
                    if !uses_blob_decode_for_length =>
                {
                    assert_eq!(column, expected);
                    assert_eq!(actual, 31);
                }
                other => panic!("unexpected error for short BLOB in {expected}: {other:?}"),
            }

            // A 32-char TEXT wallet_id must return a table-qualified error instead of
            // rusqlite InvalidColumnType.
            let mut conn = Connection::open_in_memory().unwrap();
            migrations::run(&mut conn).unwrap();
            conn.execute_batch("PRAGMA foreign_keys = OFF; PRAGMA ignore_check_constraints = ON;")
                .unwrap();
            conn.execute(insert, params![&text_id]).unwrap();
            match validate_wallet_ids(&conn).unwrap_err() {
                WalletStorageError::BlobDecode { reason } => {
                    assert_eq!(
                        reason, expected,
                        "non-BLOB wallet_id error must name the table holding the row"
                    );
                }
                other => {
                    panic!(
                        "expected table-qualified BlobDecode for TEXT in {expected}, got {other:?}"
                    )
                }
            }
        }
    }
}
