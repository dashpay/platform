//! Writer + account-attribution helper for the `core_address_pool` table.
//!
//! Per-index address-pool rows carrying a `used` flag, scoped by
//! `(wallet_id, account_type, account_index, key_class, user_identity_id,
//! friend_identity_id, pool_type, address_index)` — the DashPay identity pair
//! is in the PK (mirroring `account_registrations`) so distinct contacts on
//! one wallet, which otherwise collapse to the same `(dashpay_receiving, 0)`
//! sentinel, never overwrite each other's pool rows. The first-class row
//! store the reader consumes verbatim —
//! no `core_utxos` script-derivation, no horizon-walk re-derivation. Populated
//! from the `account_address_pools` changeset snapshots; the UTXO writer reads
//! it back to attribute an outpoint to its owning account.

use dashcore::address::{Error as AddressError, Payload};
use dashcore::{Address, Network, Script};
use key_wallet::account::{derivation::AccountDerivation, AccountType};
use key_wallet::bip32::{ChildIndex, ChildNumber, ExtendedPubKey};
use key_wallet::error::Error as KeyWalletError;
use rusqlite::types::{FromSql, FromSqlResult, ValueRef};
use rusqlite::{params, Connection, Row, Rows, Transaction};

use platform_wallet::changeset::{AccountAddressPoolEntry, AccountRegistrationEntry};
use platform_wallet::wallet::platform_wallet::WalletId;
use platform_wallet::wallet::provider_key_at_index::{
    restore_platform_node_entry, PlatformNodePoolError,
};

use key_wallet::managed_account::address_pool::{
    AddressPool, AddressPoolType, AddressState, KeySource, PublicKeyType,
};

use crate::sqlite::error::WalletStorageError;
use crate::sqlite::load_ctx::{contact_log_id, LoadCtx, LoadSite, SiteCoords};
use crate::sqlite::rehydrate::MAX_REHYDRATION_DERIVATION_INDEX;
use crate::sqlite::schema::accounts::{self, STANDARD_BIP32_LABEL, STANDARD_BIP44_LABEL};
use crate::sqlite::schema::blob;
use crate::sqlite::util::safe_cast::{i64_to_u32, i64_to_u64};

/// Stored `pool_type` discriminant. Kept in the primary key so an External
/// and an Internal pool never collide at the same `address_index`.
pub(crate) fn pool_type_to_i64(pool_type: AddressPoolType) -> i64 {
    match pool_type {
        AddressPoolType::External => 0,
        AddressPoolType::Internal => 1,
        AddressPoolType::Absent => 2,
        AddressPoolType::AbsentHardened => 3,
    }
}

// Stable `PublicKeyType` declaration-order discriminants and emitted lengths.
const KEY_TYPE_ECDSA: i64 = 0;
const KEY_TYPE_EDDSA: i64 = 1;
const KEY_TYPE_BLS: i64 = 2;
const ECDSA_PUBLIC_KEY_LEN: usize = 33;
const EDDSA_PUBLIC_KEY_LEN: usize = 32;
const BLS_PUBLIC_KEY_LEN: usize = 48;

fn key_type_to_i64(key_type: &PublicKeyType) -> i64 {
    match key_type {
        PublicKeyType::ECDSA(_) => KEY_TYPE_ECDSA,
        PublicKeyType::EdDSA(_) => KEY_TYPE_EDDSA,
        PublicKeyType::BLS(_) => KEY_TYPE_BLS,
    }
}

// Monotonic final usage clears reservations so a stale Reserved snapshot
// cannot resurrect one after the row has become Used.
const UPSERT_POOL_SQL: &str = "INSERT INTO core_address_pool \
        (wallet_id, account_type, account_index, key_class, user_identity_id, friend_identity_id, \
         pool_type, address_index, script, used, public_key, key_type, reserved_at) \
     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13) \
     ON CONFLICT(wallet_id, account_type, account_index, key_class, user_identity_id, \
                 friend_identity_id, pool_type, address_index) \
     DO UPDATE SET \
        script = excluded.script, \
        public_key = excluded.public_key, \
        key_type = excluded.key_type, \
        used = MAX(used, excluded.used), \
        reserved_at = CASE \
            WHEN MAX(used, excluded.used) = 1 THEN NULL \
            ELSE excluded.reserved_at \
        END";

const TYPED_POOL_CONFLICT_SQL: &str = "SELECT EXISTS( \
        SELECT 1 FROM core_address_pool \
        WHERE wallet_id = ?1 AND account_type = ?2 AND account_index = ?3 \
          AND key_class = ?4 AND user_identity_id = ?5 AND friend_identity_id = ?6 \
          AND pool_type = ?7 AND address_index = ?8 \
          AND key_type IS NOT NULL AND public_key IS NOT NULL \
          AND (?10 IS NULL OR public_key <> ?9 OR key_type <> ?10) \
    )";

// The account a statement below names, bound as ?1..=?6; ?7 is an xpub.
const POOL_OF_ACCOUNT: &str = "wallet_id = ?1 AND account_type = ?2 AND account_index = ?3 \
     AND key_class = ?4 AND user_identity_id = ?5 AND friend_identity_id = ?6";

const POOL_ROW_COLUMNS: &str = "pool_type, address_index, script, used, public_key, key_type";

const ACCOUNT_COLUMNS: &str = "wallet_id, account_type, account_index, key_class, \
     user_identity_id, friend_identity_id";

/// Move the stored pool of every account in `resets` whose xpub `registrations`
/// replaces to `core_address_pool_retired`. Runs before the registrations are
/// written, while the stored one still names the xpub the rows derive from.
///
/// The new pool takes the same indices, so a row left behind would refuse it
/// ([`WalletStorageError::TypedPoolKeyConflict`]). An account registered again
/// under the xpub it has keeps its rows, and with them the used marks a fresh
/// snapshot does not carry. One that gets an earlier xpub back gets that
/// xpub's rows back. A reserved address counts as used from then on: the payment
/// it was reserved for may still go out.
pub(crate) fn retire_replaced_pools(
    tx: &Transaction<'_>,
    wallet_id: &WalletId,
    resets: &[AccountType],
    registrations: &[AccountRegistrationEntry],
) -> Result<(), WalletStorageError> {
    for account_type in resets {
        // The last one is the one that stays stored.
        let Some(new) = registrations
            .iter()
            .rfind(|entry| entry.account_type == *account_type)
            .map(|entry| &entry.account_xpub)
        else {
            continue;
        };
        let Some(stored) = accounts::stored_registration(tx, wallet_id, account_type)? else {
            continue;
        };
        let old = &stored.account_xpub;
        // Derivation reads these two only. The rest differs between the forms a contact can
        // send one key in.
        let derives_as_new = |xpub: &ExtendedPubKey| {
            (xpub.public_key, xpub.chain_code) == (new.public_key, new.chain_code)
        };
        if derives_as_new(old) {
            continue;
        }
        let (user_identity_id, friend_identity_id) = accounts::account_dashpay_ids(account_type);
        let run = |sql: String, xpub: Option<&[u8]>| {
            let label = accounts::account_type_db_label(account_type);
            let account_index = i64::from(accounts::account_index(account_type));
            let key_class = i64::from(accounts::account_key_class(account_type));
            let mut bound: Vec<&dyn rusqlite::ToSql> = vec![
                wallet_id,
                &label,
                &account_index,
                &key_class,
                &user_identity_id,
                &friend_identity_id,
            ];
            if let Some(xpub) = &xpub {
                bound.push(xpub);
            }
            tx.prepare_cached(&sql)?.execute(bound.as_slice())
        };
        run(
            format!(
                "INSERT INTO core_address_pool_retired \
                     ({ACCOUNT_COLUMNS}, account_xpub, {POOL_ROW_COLUMNS}) \
                 SELECT {ACCOUNT_COLUMNS}, ?7, pool_type, address_index, script, \
                        used OR reserved_at IS NOT NULL, public_key, key_type \
                 FROM core_address_pool WHERE {POOL_OF_ACCOUNT}"
            ),
            Some(&old.encode()),
        )?;
        run(
            format!("DELETE FROM core_address_pool WHERE {POOL_OF_ACCOUNT}"),
            None,
        )?;
        let retired_xpubs: Vec<Vec<u8>> = tx
            .prepare_cached(&format!(
                "SELECT DISTINCT account_xpub FROM core_address_pool_retired WHERE {POOL_OF_ACCOUNT}"
            ))?
            .query_map(
                params![
                    wallet_id.as_slice(),
                    accounts::account_type_db_label(account_type),
                    i64::from(accounts::account_index(account_type)),
                    i64::from(accounts::account_key_class(account_type)),
                    user_identity_id.as_slice(),
                    friend_identity_id.as_slice(),
                ],
                |row| row.get(0),
            )?
            .collect::<Result<_, _>>()?;
        for earlier in retired_xpubs {
            if !ExtendedPubKey::decode(&earlier).is_ok_and(|xpub| derives_as_new(&xpub)) {
                continue;
            }
            run(
                format!(
                    "INSERT INTO core_address_pool ({ACCOUNT_COLUMNS}, {POOL_ROW_COLUMNS}) \
                     SELECT {ACCOUNT_COLUMNS}, {POOL_ROW_COLUMNS} \
                     FROM core_address_pool_retired WHERE {POOL_OF_ACCOUNT} AND account_xpub = ?7 \
                     ON CONFLICT DO UPDATE SET used = MAX(used, excluded.used)"
                ),
                Some(&earlier),
            )?;
            run(
                format!(
                    "DELETE FROM core_address_pool_retired \
                     WHERE {POOL_OF_ACCOUNT} AND account_xpub = ?7"
                ),
                Some(&earlier),
            )?;
        }
    }
    Ok(())
}

/// Whether `script` is an address a contact had under a payment key they
/// replaced. `false` while V022 replays history, before V035 adds the table.
pub(crate) fn is_retired_script(
    conn: &Connection,
    wallet_id: &WalletId,
    script: &[u8],
) -> Result<bool, WalletStorageError> {
    let table_exists: bool = conn
        .prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master \
             WHERE type = 'table' AND name = 'core_address_pool_retired')",
        )?
        .query_row([], |row| row.get(0))?;
    if !table_exists {
        return Ok(false);
    }
    Ok(conn
        .prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM core_address_pool_retired \
             WHERE wallet_id = ?1 AND script = ?2)",
        )?
        .query_row(params![wallet_id.as_slice(), script], |row| row.get(0))?)
}

/// Every address of [`is_retired_script`] with whether it was used.
pub(crate) fn load_retired_addresses(
    conn: &Connection,
    wallet_id: &WalletId,
    network: dashcore::Network,
    ctx: &LoadCtx,
) -> Result<Vec<(dashcore::Address, bool)>, WalletStorageError> {
    blob::check_max_column_len(
        conn,
        "SELECT MAX(length(script)) FROM core_address_pool_retired WHERE wallet_id = ?1",
        wallet_id,
    )?;
    let mut stmt = conn.prepare_cached(
        "SELECT script, MAX(used) FROM core_address_pool_retired \
         WHERE wallet_id = ?1 GROUP BY script",
    )?;
    let mut rows = stmt.query(params![wallet_id.as_slice()])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        match blob::decode_script_to_address(row.get::<_, Vec<u8>>(0)?, network) {
            Ok(address) => out.push((address, row.get(1)?)),
            Err(error) => ctx.tolerate(LoadSite::UndecodableAddressScript, error)?,
        }
    }
    Ok(out)
}

/// Expand `account_address_pools` snapshots into per-index
/// `core_address_pool` rows. Idempotent: `script` is derivation-stable and
/// `used` is monotonic (`MAX`), so re-applying the same snapshot is a no-op
/// and a used address can never revert to unused (the reuse-guard invariant).
/// Writes reject any change or erasure of typed key material already stored.
///
/// # Errors
///
/// [`WalletStorageError::TypedPoolKeyConflict`] when incoming key material
/// contradicts what is already stored, and
/// [`WalletStorageError::EmptyPoolAddressScript`] when a row carries a
/// zero-length `script`: `load()` turns every stored script back into an
/// address, so an empty one degrades the load of the owning wallet and fails
/// it outright under a strict policy. This is the only writer of
/// `core_address_pool.script`, so refusing here closes the producer.
///
/// The script guard binds new writes only. Empty scripts already present in
/// an existing database file remain fatal to a strict load, and are
/// deliberately left in place rather than purged — the same posture V015
/// took for the sibling `core_utxos.script` column, where it purged only
/// legacy empty-script *spent* rows and left the surviving balance-bearing
/// ones alone.
pub fn apply_pools(
    tx: &Transaction<'_>,
    wallet_id: &WalletId,
    pools: &[AccountAddressPoolEntry],
) -> Result<(), WalletStorageError> {
    if pools.is_empty() {
        return Ok(());
    }
    let mut conflict_stmt = tx.prepare_cached(TYPED_POOL_CONFLICT_SQL)?;
    let mut upsert_stmt = tx.prepare_cached(UPSERT_POOL_SQL)?;
    for entry in pools {
        // `account_type` discriminates accounts that collapse to the same
        // `(account_index, key_class)` sentinel (e.g. `IdentityRegistration`
        // and `ProviderVotingKeys`, both `0, 0`); without it they would upsert
        // onto the same PK and overwrite each other's rows.
        let account_type = accounts::account_type_db_label(&entry.account_type);
        let account_index = i64::from(accounts::account_index(&entry.account_type));
        // TODO(key_class): PlatformPayment carries a real key_class; every
        // other account maps to the 0 sentinel until the pool snapshot
        // threads a per-pool key class.
        let key_class = i64::from(accounts::account_key_class(&entry.account_type));
        // DashPay accounts all collapse to (dashpay_receiving/dashpay_external,
        // account_index=0); the identity pair is the real per-contact
        // discriminator, all-zero for every other account type.
        let (user_identity_id, friend_identity_id) =
            accounts::account_dashpay_ids(&entry.account_type);
        let pool_type = pool_type_to_i64(entry.pool_type);
        for info in &entry.addresses {
            let script_pubkey = info.address.script_pubkey();
            if script_pubkey.as_bytes().is_empty() {
                return Err(WalletStorageError::EmptyPoolAddressScript {
                    account_type,
                    address_index: info.index,
                });
            }
            let key_type = info.public_key.as_ref().map(key_type_to_i64);
            let (public_key, expected_key_len): (Option<&[u8]>, Option<usize>) =
                match info.public_key.as_ref() {
                    None => (None, None),
                    Some(PublicKeyType::ECDSA(bytes)) => {
                        (Some(bytes.as_slice()), Some(ECDSA_PUBLIC_KEY_LEN))
                    }
                    Some(PublicKeyType::EdDSA(bytes)) => {
                        (Some(bytes.as_slice()), Some(EDDSA_PUBLIC_KEY_LEN))
                    }
                    Some(PublicKeyType::BLS(bytes)) => {
                        (Some(bytes.as_slice()), Some(BLS_PUBLIC_KEY_LEN))
                    }
                };
            if let (Some(public_key), Some(expected_key_len)) = (public_key, expected_key_len) {
                blob::check_fixed_width(
                    i64::try_from(public_key.len()).unwrap_or(i64::MAX),
                    expected_key_len,
                    "core_address_pool.public_key has the wrong length for key_type",
                )?;
            }
            let conflicts = conflict_stmt.query_row(
                params![
                    wallet_id.as_slice(),
                    account_type,
                    account_index,
                    key_class,
                    user_identity_id.as_slice(),
                    friend_identity_id.as_slice(),
                    pool_type,
                    i64::from(info.index),
                    public_key,
                    key_type,
                ],
                |row| row.get::<_, bool>(0),
            )?;
            if conflicts {
                return Err(WalletStorageError::TypedPoolKeyConflict {
                    account_type,
                    address_index: info.index,
                });
            }
            let reserved_at = info
                .reserved_at()
                .map(|at| {
                    crate::sqlite::util::safe_cast::u64_to_i64("core_address_pool.reserved_at", at)
                })
                .transpose()?;
            upsert_stmt.execute(params![
                wallet_id.as_slice(),
                account_type,
                account_index,
                key_class,
                user_identity_id.as_slice(),
                friend_identity_id.as_slice(),
                pool_type,
                i64::from(info.index),
                script_pubkey.as_bytes(),
                info.is_used(),
                public_key,
                key_type,
                reserved_at,
            ])?;
        }
    }
    Ok(())
}

const INSERT_DERIVED_ADDRESS_SQL: &str = "INSERT INTO core_address_pool \
        (wallet_id, account_type, account_index, key_class, user_identity_id, friend_identity_id, \
         pool_type, address_index, script, used, public_key, key_type, reserved_at) \
     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 0, ?10, ?11, NULL) \
     ON CONFLICT(wallet_id, account_type, account_index, key_class, user_identity_id, \
                 friend_identity_id, pool_type, address_index) DO NOTHING";

/// Whether `account_type` funds asset-lock credit outputs: the accounts whose
/// pools are restored from their stored rows alone ([`restore_pools`]).
fn is_asset_lock_funding_account(account_type: &AccountType) -> bool {
    matches!(
        account_type,
        AccountType::IdentityRegistration
            | AccountType::IdentityTopUp { .. }
            | AccountType::IdentityTopUpNotBoundToIdentity
            | AccountType::IdentityInvitation
            | AccountType::AssetLockAddressTopUp
            | AccountType::AssetLockShieldedAddressTopUp
    )
}

/// Store an address a funding account derived on seeing a transaction, as an
/// unused row; a row already stored at its index is kept as it is.
///
/// A funding pool's window moves only when a lock is seen on chain, and its
/// addresses are restored from these rows alone: no scan finds them again.
/// Without the derived addresses a restored pool holds only the indices
/// builds stored, all used once their locks went out, and the next lock has
/// no address to sign with. Only these accounts' addresses are stored: other
/// pools are rebuilt otherwise.
pub fn insert_derived_funding_address(
    tx: &Transaction<'_>,
    wallet_id: &WalletId,
    account_type: &AccountType,
    pool_type: AddressPoolType,
    address_index: u32,
    script: &[u8],
    public_key: &[u8; ECDSA_PUBLIC_KEY_LEN],
) -> Result<(), WalletStorageError> {
    if !is_asset_lock_funding_account(account_type) {
        return Ok(());
    }
    if script.is_empty() {
        return Err(WalletStorageError::EmptyPoolAddressScript {
            account_type: accounts::account_type_db_label(account_type),
            address_index,
        });
    }
    let (user_identity_id, friend_identity_id) = accounts::account_dashpay_ids(account_type);
    tx.prepare_cached(INSERT_DERIVED_ADDRESS_SQL)?
        .execute(params![
            wallet_id.as_slice(),
            accounts::account_type_db_label(account_type),
            i64::from(accounts::account_index(account_type)),
            i64::from(accounts::account_key_class(account_type)),
            user_identity_id.as_slice(),
            friend_identity_id.as_slice(),
            pool_type_to_i64(pool_type),
            i64::from(address_index),
            script,
            public_key.as_slice(),
            KEY_TYPE_ECDSA,
        ])?;
    Ok(())
}

const MARK_FUNDING_ADDRESS_USED_SQL: &str = "INSERT INTO core_address_pool \
        (wallet_id, account_type, account_index, key_class, user_identity_id, friend_identity_id, \
         pool_type, address_index, script, used, public_key, key_type, reserved_at) \
     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 1, ?10, ?11, NULL) \
     ON CONFLICT(wallet_id, account_type, account_index, key_class, user_identity_id, \
                 friend_identity_id, pool_type, address_index) \
     DO UPDATE SET used = 1, reserved_at = NULL";

/// Store the used mark of an address a funding account saw used on chain:
/// a row is added if none is stored at its index, and a stored one is marked
/// used, nothing else about it changed.
///
/// Sync marks a funding address used on finding a lock that pays it, and no
/// pool snapshot need follow before the wallet closes. Without the mark a
/// restored pool would hand that key out again for the next lock.
pub fn mark_funding_address_used(
    tx: &Transaction<'_>,
    wallet_id: &WalletId,
    account_type: &AccountType,
    pool_type: AddressPoolType,
    address_index: u32,
    script: &[u8],
    public_key: Option<&PublicKeyType>,
) -> Result<(), WalletStorageError> {
    if !is_asset_lock_funding_account(account_type) {
        return Ok(());
    }
    if script.is_empty() {
        return Err(WalletStorageError::EmptyPoolAddressScript {
            account_type: accounts::account_type_db_label(account_type),
            address_index,
        });
    }
    let (public_key, key_type) = match public_key {
        Some(key @ PublicKeyType::ECDSA(bytes)) if bytes.len() == ECDSA_PUBLIC_KEY_LEN => {
            (Some(bytes.as_slice()), Some(key_type_to_i64(key)))
        }
        _ => (None, None),
    };
    let (user_identity_id, friend_identity_id) = accounts::account_dashpay_ids(account_type);
    tx.prepare_cached(MARK_FUNDING_ADDRESS_USED_SQL)?
        .execute(params![
            wallet_id.as_slice(),
            accounts::account_type_db_label(account_type),
            i64::from(accounts::account_index(account_type)),
            i64::from(accounts::account_key_class(account_type)),
            user_identity_id.as_slice(),
            friend_identity_id.as_slice(),
            pool_type_to_i64(pool_type),
            i64::from(address_index),
            script,
            public_key,
            key_type,
        ])?;
    Ok(())
}

const RELEASE_UNSENT_ADDRESS_SQL: &str = "UPDATE core_address_pool \
        SET used = 0, reserved_at = NULL \
     WHERE wallet_id = ?1 AND account_type = ?2 AND account_index = ?3 \
       AND key_class = ?4 AND user_identity_id = ?5 AND friend_identity_id = ?6 \
       AND pool_type = ?7 AND address_index = ?8 AND script = ?9";

/// Clear the used mark of one address row, the only write that lowers it.
///
/// For an address that provably never reached the network (an unsent asset
/// lock's funding key, its row durably removed): kept used, the next lock of
/// that account would sit past the addresses a recovery from scratch scans.
/// The row must also hold `script`, so a release for another wallet's address
/// at the same index changes nothing. No matching row is not an error. One
/// statement, so it commits by itself.
pub fn release_unsent_address(
    conn: &Connection,
    wallet_id: &WalletId,
    account_type: &AccountType,
    pool_type: AddressPoolType,
    address_index: u32,
    script: &[u8],
) -> Result<(), WalletStorageError> {
    let (user_identity_id, friend_identity_id) = accounts::account_dashpay_ids(account_type);
    conn.execute(
        RELEASE_UNSENT_ADDRESS_SQL,
        params![
            wallet_id.as_slice(),
            accounts::account_type_db_label(account_type),
            i64::from(accounts::account_index(account_type)),
            i64::from(accounts::account_key_class(account_type)),
            user_identity_id.as_slice(),
            friend_identity_id.as_slice(),
            pool_type_to_i64(pool_type),
            i64::from(address_index),
            script,
        ],
    )?;
    Ok(())
}

/// Identity of the funds account that owns an address, matched against a
/// `core_address_pool` row. Enough to select one account among funding accounts
/// that share a numeric `account_index` (Standard BIP44/BIP32 and CoinJoin can
/// all sit at index 0; DashPay accounts all persist index 0 and are told apart
/// by the identity pair).
///
/// Carries four of the writer's five pool-PK account discriminators
/// (`UPSERT_POOL_SQL`); `key_class` is intentionally omitted. Every funds
/// account maps to the `key_class = 0` sentinel — only the non-funds
/// `PlatformPayment` account carries a real class, and it is never a funding
/// account — so `key_class` cannot distinguish two funds accounts and adds
/// nothing here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwningAccount {
    /// `account_type` DB label (see [`accounts::account_type_db_label`]).
    pub account_type: String,
    /// Numeric account index within its type.
    pub account_index: u32,
    /// DashPay owner identity (all-zero for non-DashPay accounts).
    pub user_identity_id: [u8; 32],
    /// DashPay contact identity (all-zero for non-DashPay accounts).
    pub friend_identity_id: [u8; 32],
}

fn validate_account_type(label: &str) -> Result<(), WalletStorageError> {
    if accounts::ACCOUNT_TYPE_LABELS.contains(&label) || label == accounts::LEGACY_STANDARD_LABEL {
        Ok(())
    } else {
        Err(WalletStorageError::blob_decode(
            "core_address_pool.account_type is unknown",
        ))
    }
}

/// Full owning-account identity for a UTXO, matched by its `script_pubkey`
/// against a pool row. `None` when no pool row covers the script.
pub(crate) fn owning_account_for_script(
    conn: &Connection,
    wallet_id: &WalletId,
    script: &[u8],
) -> Result<Option<OwningAccount>, WalletStorageError> {
    // A script can appear under several pool rows (distinct account_type /
    // key_class / identity pair / pool_type share the same `script_pubkey`
    // for reused keys); an explicit PK-ordered tie-break makes the pick
    // deterministic instead of relying on SQLite's arbitrary `LIMIT 1` row.
    let mut stmt = conn.prepare_cached(
        "SELECT account_type, account_index, length(user_identity_id), user_identity_id, \
                length(friend_identity_id), friend_identity_id \
         FROM core_address_pool \
         WHERE wallet_id = ?1 AND script = ?2 \
         ORDER BY account_type, account_index, key_class, user_identity_id, \
                  friend_identity_id, pool_type, address_index ASC \
         LIMIT 1",
    )?;
    let mut rows = stmt.query(params![wallet_id.as_slice(), script])?;
    let Some(row) = rows.next()? else {
        return Ok(None);
    };
    let account_type = row.get::<_, String>(0)?;
    validate_account_type(&account_type)?;
    let index = row.get::<_, i64>(1)?;
    blob::check_fixed_width(
        row.get::<_, i64>(2)?,
        32,
        "core_address_pool.user_identity_id",
    )?;
    let user = row.get::<_, Vec<u8>>(3)?;
    blob::check_fixed_width(
        row.get::<_, i64>(4)?,
        32,
        "core_address_pool.friend_identity_id",
    )?;
    let friend = row.get::<_, Vec<u8>>(5)?;
    let account_index =
        crate::sqlite::util::safe_cast::i64_to_u32("core_address_pool.account_index", index)?;
    let user_identity_id = super::id32("core_address_pool.user_identity_id", &user)?;
    let friend_identity_id = super::id32("core_address_pool.friend_identity_id", &friend)?;
    Ok(Some(OwningAccount {
        account_type,
        account_index,
        user_identity_id,
        friend_identity_id,
    }))
}

/// Used addresses for a wallet, read verbatim from `core_address_pool`
/// (`used = 1`), each paired with its owning account. This is the
/// *known-owner* reuse-guard source: the pool row carries the account
/// discriminators directly, so no per-script round-trip is needed. Possibly
/// empty. The caller **unions** this with the `core_utxos`-derived set — the
/// reuse guard is monotonic, so a mixed store (historical UTXOs a later
/// partial pool snapshot never enumerates) must surface both sources, never
/// drop the historical ones.
///
/// A `script` reused across accounts yields several rows; this reader applies
/// the same PK-ordered tie-break as [`owning_account_for_script`] among rows
/// marked used. An unused row can therefore own a UTXO while a different used
/// row supplies the reuse guard, which preserves each resolver's distinct
/// source contract. `network` turns each stored `script` back into an
/// [`Address`](dashcore::Address); an invalid script is fatal under Strict and
/// skipped under Recovery, matching
/// [`crate::sqlite::schema::core_state::load_used_addresses`].
/// This compatibility entry point uses Strict; rehydration calls
/// [`load_used_addresses_with_ctx`] with its policy context.
/// Unknown account labels fail the wallet under either policy: dropping a
/// used address would lose its reuse guard. Recovery isolates that wallet.
pub fn load_used_addresses(
    conn: &rusqlite::Connection,
    wallet_id: &WalletId,
    network: dashcore::Network,
) -> Result<Vec<(dashcore::Address, OwningAccount)>, WalletStorageError> {
    load_used_addresses_with_ctx(conn, wallet_id, network, &LoadCtx::strict())
}

/// [`load_used_addresses`] under an explicit load policy.
pub fn load_used_addresses_with_ctx(
    conn: &rusqlite::Connection,
    wallet_id: &WalletId,
    network: dashcore::Network,
    ctx: &LoadCtx,
) -> Result<Vec<(dashcore::Address, OwningAccount)>, WalletStorageError> {
    // Gate the largest stored `script` with a cheap aggregate BEFORE the
    // ordered read materializes or sorts any blob, so a corrupt/oversize
    // column raises a typed `BlobTooLarge` (the crate's 16 MiB cap) rather
    // than SQLite's own `TooBig` mid-sort, and never OOMs the host.
    blob::check_max_column_len(
        conn,
        "SELECT MAX(length(script)) FROM core_address_pool \
         WHERE wallet_id = ?1 AND used = 1",
        wallet_id,
    )?;
    // Order by script then the pool PK so the first row per decoded address is
    // the tie-break winner; decode every row first so each undecodable script
    // is counted before deduplicating valid addresses.
    let mut stmt = conn.prepare(
        "SELECT script, account_type, account_index, \
                length(user_identity_id), user_identity_id, \
                length(friend_identity_id), friend_identity_id \
         FROM core_address_pool \
         WHERE wallet_id = ?1 AND used = 1 \
         ORDER BY script, account_type, account_index, key_class, user_identity_id, \
                  friend_identity_id, pool_type, address_index",
    )?;
    let mut rows = stmt.query(params![wallet_id.as_slice()])?;
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        let raw_script = row.get::<_, Vec<u8>>(0)?;
        let account_type = row.get::<_, String>(1)?;
        validate_account_type(&account_type)?;
        let index = row.get::<_, i64>(2)?;
        blob::check_fixed_width(
            row.get::<_, i64>(3)?,
            32,
            "core_address_pool.user_identity_id",
        )?;
        let user = row.get::<_, Vec<u8>>(4)?;
        blob::check_fixed_width(
            row.get::<_, i64>(5)?,
            32,
            "core_address_pool.friend_identity_id",
        )?;
        let friend = row.get::<_, Vec<u8>>(6)?;
        let address = match blob::decode_script_to_address(raw_script, network) {
            Ok(address) => address,
            Err(error) => {
                ctx.tolerate(LoadSite::UndecodableAddressScript, error)?;
                continue;
            }
        };
        if !seen.insert(address.clone()) {
            continue;
        }
        let account_index = i64_to_u32("core_address_pool.account_index", index)?;
        let user_identity_id = super::id32("core_address_pool.user_identity_id", &user)?;
        let friend_identity_id = super::id32("core_address_pool.friend_identity_id", &friend)?;
        out.push((
            address,
            OwningAccount {
                account_type,
                account_index,
                user_identity_id,
                friend_identity_id,
            },
        ));
    }
    Ok(out)
}

/// How many indices a stored pool may be missing below its highest row and
/// still be derived all the way through.
///
/// Checking a row means deriving every index below it, and that work has to
/// be bounded: one damaged `address_index` must not buy billions of
/// derivations. Depth is not what marks a damaged index, though. The writer
/// stores a pool row for row however far the wallet has really grown it, so
/// a deep pool brings one row for every index it asks to have derived, and a
/// wallet that issued twenty thousand funding keys is as healthy as one that
/// issued twenty. What marks damage is sparseness: far more indices below a
/// row than there are rows. The derivation budget is therefore the pool's
/// own row count plus this allowance for indices no row covers — the same
/// allowance the discovery walk gives an account, so a partial snapshot it
/// could have resolved is restored here too.
const UNSTORED_INDEX_ALLOWANCE: u32 = MAX_REHYDRATION_DERIVATION_INDEX;

/// Derive `pool` from its account's public key towards `highest_stored`, so
/// the stored rows meet entries this wallet derived itself.
///
/// At most `stored_rows` + [`UNSTORED_INDEX_ALLOWANCE`] indices are derived.
/// A row left above that is not restored: an `AddressPool` holds no gaps.
///
/// Hardened pools are left as they are; see [`restore_pools`].
fn derive_towards(
    pool: &mut AddressPool,
    key_source: Option<&KeySource>,
    highest_stored: u32,
    stored_rows: u32,
) -> Result<(), WalletStorageError> {
    if pool.pool_type() == AddressPoolType::AbsentHardened {
        return Ok(());
    }
    let derived = pool
        .highest_generated()
        .map_or(0, |highest| highest.saturating_add(1));
    if highest_stored < derived {
        return Ok(());
    }
    // Without key material nothing is derived, and the overlay refuses the
    // rows that are left without a derived entry.
    let Some(key_source) = key_source else {
        return Ok(());
    };
    let missing = (highest_stored - derived).saturating_add(1);
    let budget = stored_rows.saturating_add(UNSTORED_INDEX_ALLOWANCE);
    pool.generate_addresses(missing.min(budget), key_source)
        .map_err(|e| WalletStorageError::AccountRecordInvalid { e })?;
    Ok(())
}

/// Labels of the accounts whose keys each fund one asset lock.
///
/// Such a key leaves the wallet — an invitation exports it — and never shows
/// up as a coin, so the `used` flag or reservation on its pool row is the
/// only record that it is gone. The set is the one the wallet snapshots after
/// an asset-lock build (`asset_lock_account_pool_entries` in
/// `rs-platform-wallet`'s `wallet/asset_lock/build.rs`), which this crate
/// cannot name from there; `one_time_funding_labels_match_the_asset_lock_writer`
/// holds the two together.
const ONE_TIME_FUNDING_LABELS: [&str; 6] = [
    "identity_registration",
    "identity_topup",
    "identity_topup_unbound",
    "identity_invitation",
    "asset_lock_address_topup",
    "asset_lock_shielded_topup",
];

const ONE_TIME_ROW_UNMATCHED: &str = "one-time funding key row matches no restored account";
const ONE_TIME_ROW_NOT_RESTORED: &str = "one-time funding key row could not be restored";
const STANDARD_RESERVATION_KEY_CLASS: &str = "standard reservation has a nonzero key class";

/// Refuse a stored pool row.
///
/// The error says only what is wrong with the row, and under `Strict`
/// nothing else records where the row sits, so its coordinates go to the log
/// here. Neither its address nor its key is logged.
fn refuse_pool_row(
    wallet_id: &WalletId,
    account_type: &dyn std::fmt::Display,
    contact: Option<&str>,
    pool_type: &dyn std::fmt::Debug,
    address_index: Option<u32>,
    reason: &'static str,
) -> WalletStorageError {
    tracing::error!(
        wallet_id = %hex::encode(wallet_id),
        account_type = %account_type,
        contact = contact.map(tracing::field::display),
        pool_type = ?pool_type,
        address_index = ?address_index,
        reason,
        "core pool row refused; its wallet does not load"
    );
    WalletStorageError::blob_decode(reason)
}

/// Validate and read the optional `(public_key, key_type)` columns of a
/// non-platform-node `core_address_pool` row (`3` = `length(public_key)`,
/// `4` = `public_key`, `5` = `key_type`).
fn read_pool_public_key(
    row: &Row<'_>,
    wallet_id: &WalletId,
    account_type: &AccountType,
    contact: Option<&str>,
    pool_type: &AddressPoolType,
    index: u32,
) -> Result<Option<PublicKeyType>, WalletStorageError> {
    let key_len: Option<i64> = row.get(3)?;
    let key_type: Option<i64> = row.get(5)?;
    match (key_len, key_type) {
        (None, None) => Ok(None),
        (Some(len), Some(kind)) => {
            let expected_kind = match account_type {
                AccountType::ProviderOperatorKeys => KEY_TYPE_BLS,
                AccountType::ProviderPlatformKeys => KEY_TYPE_EDDSA,
                _ => KEY_TYPE_ECDSA,
            };
            if kind != expected_kind {
                return Err(refuse_pool_row(
                    wallet_id,
                    account_type,
                    contact,
                    pool_type,
                    Some(index),
                    "core pool key type does not match its account",
                ));
            }
            let expected = match kind {
                KEY_TYPE_ECDSA => ECDSA_PUBLIC_KEY_LEN,
                KEY_TYPE_EDDSA => EDDSA_PUBLIC_KEY_LEN,
                KEY_TYPE_BLS => BLS_PUBLIC_KEY_LEN,
                _ => {
                    return Err(refuse_pool_row(
                        wallet_id,
                        account_type,
                        contact,
                        pool_type,
                        Some(index),
                        "core_address_pool.key_type is outside 0..=2",
                    ));
                }
            };
            blob::check_fixed_width(
                len,
                expected,
                "core_address_pool.public_key has the wrong length for key_type",
            )?;
            let bytes = row.get(4)?;
            Ok(Some(match kind {
                KEY_TYPE_ECDSA => PublicKeyType::ECDSA(bytes),
                KEY_TYPE_EDDSA => PublicKeyType::EdDSA(bytes),
                _ => PublicKeyType::BLS(bytes),
            }))
        }
        _ => Err(refuse_pool_row(
            wallet_id,
            account_type,
            contact,
            pool_type,
            Some(index),
            "core_address_pool.public_key and key_type nullability differ",
        )),
    }
}

/// Coordinates for logging and refusing rows in a single restored pool.
struct PoolLogContext<'a> {
    wallet_id: &'a WalletId,
    account_type: &'a AccountType,
    contact: Option<&'a str>,
    pool_type: AddressPoolType,
}

impl PoolLogContext<'_> {
    fn refuse(&self, address_index: Option<u32>, reason: &'static str) -> WalletStorageError {
        refuse_pool_row(
            self.wallet_id,
            self.account_type,
            self.contact,
            &self.pool_type,
            address_index,
            reason,
        )
    }
}

struct PoolRowOverlay {
    state: AddressState,
    stored_reservation: bool,
}

fn overlaid_address_state(used: bool, reserved: Option<u64>) -> AddressState {
    if used {
        AddressState::Used
    } else if let Some(at) = reserved {
        AddressState::Reserved { at }
    } else {
        AddressState::Available
    }
}

/// Check a stored pool row against any existing entry or duplicate address in
/// `pool` and compute its overlaid usage/reservation state.
fn prepare_pool_row_overlay(
    pool: &AddressPool,
    log: &PoolLogContext<'_>,
    index: u32,
    address: &Address,
    public_key: Option<&PublicKeyType>,
    used_stored: bool,
    reserved: Option<u64>,
) -> Result<PoolRowOverlay, WalletStorageError> {
    let previous = pool.addresses().get(&index);
    if previous.is_some_and(|info| {
        info.address != *address
            || public_key
                .zip(info.public_key.as_ref())
                .is_some_and(|(a, b)| a != b)
    }) {
        return Err(log.refuse(
            Some(index),
            "core pool row conflicts with its derived address or key",
        ));
    }
    if pool
        .address_index(address)
        .is_some_and(|other| other != index)
    {
        return Err(log.refuse(
            Some(index),
            "core pool address has multiple derivation indices",
        ));
    }
    let stored_reservation = !used_stored && reserved.is_some();
    // Chain-derived usage takes precedence over an older pool snapshot.
    let used = used_stored || previous.is_some_and(|info| info.is_used());
    let state = overlaid_address_state(used, reserved);
    Ok(PoolRowOverlay {
        state,
        stored_reservation,
    })
}

fn map_platform_node_pool_error(
    error: PlatformNodePoolError,
    log: &PoolLogContext<'_>,
    index: u32,
) -> WalletStorageError {
    match error {
        PlatformNodePoolError::InvalidChildIndex { index, source }
        | PlatformNodePoolError::PoolRefused { index, source } => {
            tracing::error!(
                wallet_id = %hex::encode(log.wallet_id),
                account_type = %AccountType::ProviderPlatformKeys,
                pool_type = ?AddressPoolType::AbsentHardened,
                address_index = index,
                "provider platform pool row refused; its wallet does not load"
            );
            WalletStorageError::AccountRecordInvalid { e: source }
        }
        PlatformNodePoolError::NoManagedAccount | PlatformNodePoolError::MissingHardenedPool => log
            .refuse(
                Some(index),
                "provider platform pool entry could not be inserted",
            ),
    }
}

/// Decodes a SQLite `BLOB` script column directly into an address payload
/// without copying raw script bytes into a `Vec<u8>`.
struct DecodedScriptPayload(Result<Payload, AddressError>);

impl FromSql for DecodedScriptPayload {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        let script = Script::from_bytes(value.as_blob()?);
        Ok(Self(Payload::from_script(script)))
    }
}

/// Validates that a SQLite `public_key` column is a `BLOB` without allocating a
/// `Vec<u8>`, copying the 32-byte EdDSA key inline when present.
struct CheckedPublicKeyBlob {
    eddsa: Option<[u8; EDDSA_PUBLIC_KEY_LEN]>,
}

impl FromSql for CheckedPublicKeyBlob {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        let bytes = value.as_blob()?;
        Ok(Self {
            eddsa: bytes.try_into().ok(),
        })
    }
}

fn oversize_blob_len(len: i64) -> Option<usize> {
    let len_bytes = usize::try_from(len).unwrap_or(usize::MAX);
    (len_bytes > blob::BLOB_SIZE_LIMIT_BYTES).then_some(len_bytes)
}

/// Deferred read of `(length(script), script)` for one platform-node pool row.
enum ScannedScript {
    Oversize { len_bytes: usize },
    Sqlite(rusqlite::Error),
    Decoded(Result<Address, AddressError>),
}

impl ScannedScript {
    fn oversize_len(&self) -> Option<usize> {
        match self {
            Self::Oversize { len_bytes } => Some(*len_bytes),
            Self::Sqlite(_) | Self::Decoded(_) => None,
        }
    }

    fn into_decoded(self) -> Result<Result<Address, AddressError>, WalletStorageError> {
        match self {
            Self::Decoded(decoded) => Ok(decoded),
            Self::Sqlite(err) => Err(err.into()),
            Self::Oversize { len_bytes } => Err(WalletStorageError::BlobTooLarge {
                len_bytes,
                limit_bytes: blob::BLOB_SIZE_LIMIT_BYTES,
            }),
        }
    }
}

/// Deferred read of `(length(public_key), public_key, key_type)` for a typed
/// platform-node pool row.
enum ScannedTypedPublicKey {
    Oversize { len_bytes: usize },
    Sqlite(rusqlite::Error),
    NullabilityMismatch,
    InvalidKeyType,
    WrongLength,
    WrongCurve,
    EdDSA([u8; EDDSA_PUBLIC_KEY_LEN]),
}

impl ScannedTypedPublicKey {
    fn oversize_len(&self) -> Option<usize> {
        match self {
            Self::Oversize { len_bytes } => Some(*len_bytes),
            Self::Sqlite(_)
            | Self::NullabilityMismatch
            | Self::InvalidKeyType
            | Self::WrongLength
            | Self::WrongCurve
            | Self::EdDSA(_) => None,
        }
    }

    fn into_staged(
        self,
        log: &PoolLogContext<'_>,
        index: u32,
    ) -> Result<StagedPlatformNodeKey, WalletStorageError> {
        match self {
            Self::EdDSA(bytes) => Ok(StagedPlatformNodeKey::EdDSA(bytes)),
            Self::WrongCurve => Ok(StagedPlatformNodeKey::WrongCurve),
            Self::Sqlite(err) => Err(err.into()),
            Self::Oversize { len_bytes } => Err(WalletStorageError::BlobTooLarge {
                len_bytes,
                limit_bytes: blob::BLOB_SIZE_LIMIT_BYTES,
            }),
            Self::NullabilityMismatch => Err(log.refuse(
                Some(index),
                "core_address_pool.public_key and key_type nullability differ",
            )),
            Self::InvalidKeyType => {
                Err(log.refuse(Some(index), "core_address_pool.key_type is outside 0..=2"))
            }
            Self::WrongLength => Err(WalletStorageError::blob_decode(
                "core_address_pool.public_key has the wrong length for key_type",
            )),
        }
    }
}

enum StagedPlatformNodeKey {
    EdDSA([u8; EDDSA_PUBLIC_KEY_LEN]),
    WrongCurve,
}

struct ScannedKeylessRow {
    index_raw: Result<i64, rusqlite::Error>,
    script: ScannedScript,
    used_raw: Result<i64, rusqlite::Error>,
    reserved_at: Result<Option<i64>, rusqlite::Error>,
}

struct ScannedTypedRow {
    index_raw: Result<i64, rusqlite::Error>,
    script: ScannedScript,
    public_key: ScannedTypedPublicKey,
    used_raw: Result<i64, rusqlite::Error>,
    reserved_at: Result<Option<i64>, rusqlite::Error>,
}

enum ScannedPlatformNodeRow {
    Typed(ScannedTypedRow),
    Keyless(ScannedKeylessRow),
}

enum StagedPlatformNodeRow {
    Typed {
        index: u32,
        script: Result<Address, AddressError>,
        public_key: StagedPlatformNodeKey,
        used_raw: i64,
        reserved_at: Result<Option<i64>, rusqlite::Error>,
    },
    Keyless(Box<ScannedKeylessRow>),
}

enum DeferredPlatformNodeRow {
    TypedReservation {
        address: Address,
        used_stored: bool,
        used: bool,
        reserved_at: Result<Option<i64>, rusqlite::Error>,
    },
    Keyless(Box<ScannedKeylessRow>),
}

fn scan_script(row: &Row<'_>, network: Network) -> ScannedScript {
    // Decode each bounded script as its row arrives so raw script bytes are
    // never retained across rows while error reporting stays deferred.
    match row.get::<_, i64>(1) {
        Err(err) => ScannedScript::Sqlite(err),
        Ok(len) => match oversize_blob_len(len) {
            Some(len_bytes) => ScannedScript::Oversize { len_bytes },
            None => match row.get::<_, DecodedScriptPayload>(2) {
                Ok(DecodedScriptPayload(result)) => {
                    ScannedScript::Decoded(result.map(|payload| Address::new(network, payload)))
                }
                Err(err) => ScannedScript::Sqlite(err),
            },
        },
    }
}

fn scan_public_key(row: &Row<'_>) -> Option<ScannedTypedPublicKey> {
    let key_len = match row.get::<_, Option<i64>>(3) {
        Ok(len) => len,
        Err(err) => return Some(ScannedTypedPublicKey::Sqlite(err)),
    };
    if let Some(len) = key_len {
        if let Some(len_bytes) = oversize_blob_len(len) {
            return Some(ScannedTypedPublicKey::Oversize { len_bytes });
        }
    }
    let key_type = match row.get::<_, Option<i64>>(5) {
        Ok(kind) => kind,
        Err(err) => return Some(ScannedTypedPublicKey::Sqlite(err)),
    };
    match (key_len, key_type) {
        (None, None) => None,
        (Some(_), None) | (None, Some(_)) => Some(ScannedTypedPublicKey::NullabilityMismatch),
        (Some(len), Some(kind)) => {
            let expected = match kind {
                KEY_TYPE_ECDSA => ECDSA_PUBLIC_KEY_LEN,
                KEY_TYPE_EDDSA => EDDSA_PUBLIC_KEY_LEN,
                KEY_TYPE_BLS => BLS_PUBLIC_KEY_LEN,
                _ => return Some(ScannedTypedPublicKey::InvalidKeyType),
            };
            if usize::try_from(len).unwrap_or(usize::MAX) != expected {
                return Some(ScannedTypedPublicKey::WrongLength);
            }
            match row.get::<_, CheckedPublicKeyBlob>(4) {
                Ok(CheckedPublicKeyBlob { eddsa }) => match kind {
                    KEY_TYPE_EDDSA => Some(match eddsa {
                        Some(bytes) => ScannedTypedPublicKey::EdDSA(bytes),
                        None => ScannedTypedPublicKey::WrongLength,
                    }),
                    _ => Some(ScannedTypedPublicKey::WrongCurve),
                },
                Err(err) => Some(ScannedTypedPublicKey::Sqlite(err)),
            }
        }
    }
}

fn scan_platform_node_row(row: &Row<'_>, network: Network) -> ScannedPlatformNodeRow {
    let index_raw: Result<i64, rusqlite::Error> = row.get(0);
    let script = scan_script(row, network);
    let public_key = scan_public_key(row);
    let used_raw: Result<i64, rusqlite::Error> = row.get(6);
    let reserved_at: Result<Option<i64>, rusqlite::Error> = row.get(7);
    match public_key {
        Some(public_key) => ScannedPlatformNodeRow::Typed(ScannedTypedRow {
            index_raw,
            script,
            public_key,
            used_raw,
            reserved_at,
        }),
        None => ScannedPlatformNodeRow::Keyless(ScannedKeylessRow {
            index_raw,
            script,
            used_raw,
            reserved_at,
        }),
    }
}

/// Deferred platform-node pool state kept between typed validation and the
/// account loop's overlay/reservation pass.
///
/// Holds only decoded/classified row outcomes (never raw script or public-key
/// payloads) plus the `MAX(address_index)` result from the single
/// `ORDER BY address_index` scan.
struct PendingPlatformNodePool {
    highest_stored: Option<Result<i64, rusqlite::Error>>,
    deferred: Vec<DeferredPlatformNodeRow>,
}

/// Scan and validate typed rows of a `ProviderPlatformKeys` / `AbsentHardened`
/// pool in one SQL pass, deferring `MAX(address_index)` conversion, typed
/// reservation timestamps, and keyless rows until per-account pool-type checks
/// have run.
///
/// Validation runs in strict priority order: typed blob-size and
/// structural/width checks across all typed rows first, then typed
/// curve/shared-insert checks (deferring only the first Strict typed
/// script-decode error until all typed rows validate).
fn restore_platform_node_typed_rows(
    rows: &mut Rows<'_>,
    log: &PoolLogContext<'_>,
    pool: &mut AddressPool,
    ctx: &LoadCtx,
) -> Result<PendingPlatformNodePool, WalletStorageError> {
    let network = pool.network();
    let mut scanned = Vec::new();
    let mut highest_stored: Option<Result<i64, rusqlite::Error>> = None;
    while let Some(row) = rows.next()? {
        // `rows` arrives in `ORDER BY address_index` order, so the last
        // non-NULL `address_index` matches SQLite's `MAX(address_index)`.
        match row.get::<_, Option<i64>>(0) {
            Ok(Some(index)) => highest_stored = Some(Ok(index)),
            Ok(None) => {}
            Err(err) => highest_stored = Some(Err(err)),
        }
        scanned.push(scan_platform_node_row(row, network));
    }

    // Phase 1a: check maximum typed blob lengths before structural checks.
    if let Some(len_bytes) = scanned
        .iter()
        .filter_map(|row| match row {
            ScannedPlatformNodeRow::Typed(typed) => typed.script.oversize_len(),
            ScannedPlatformNodeRow::Keyless(_) => None,
        })
        .max()
    {
        return Err(WalletStorageError::BlobTooLarge {
            len_bytes,
            limit_bytes: blob::BLOB_SIZE_LIMIT_BYTES,
        });
    }
    if let Some(len_bytes) = scanned
        .iter()
        .filter_map(|row| match row {
            ScannedPlatformNodeRow::Typed(typed) => typed.public_key.oversize_len(),
            ScannedPlatformNodeRow::Keyless(_) => None,
        })
        .max()
    {
        return Err(WalletStorageError::BlobTooLarge {
            len_bytes,
            limit_bytes: blob::BLOB_SIZE_LIMIT_BYTES,
        });
    }

    // Phase 1b: validate every typed row's structure, width, and column types
    // before any curve check or script decode.
    let mut staged = Vec::with_capacity(scanned.len());
    for row in scanned {
        let row = match row {
            ScannedPlatformNodeRow::Keyless(keyless) => {
                staged.push(StagedPlatformNodeRow::Keyless(Box::new(keyless)));
                continue;
            }
            ScannedPlatformNodeRow::Typed(typed) => typed,
        };
        let index = i64_to_u32("core_address_pool.address_index", row.index_raw?)?;
        let script = row.script.into_decoded()?;
        let public_key = row.public_key.into_staged(log, index)?;
        let used_raw = row.used_raw?;
        staged.push(StagedPlatformNodeRow::Typed {
            index,
            script,
            public_key,
            used_raw,
            reserved_at: row.reserved_at,
        });
    }

    // Phase 2: validate typed curves, tolerate typed script-decode errors
    // (deferring only the first Strict error until all typed rows pass),
    // and insert through the shared platform-node owner before touching
    // `reserved_at` or keyless rows.
    let mut deferred = Vec::with_capacity(staged.len());
    let mut first_script_err = None;
    for row in staged {
        match row {
            StagedPlatformNodeRow::Keyless(keyless) => {
                deferred.push(DeferredPlatformNodeRow::Keyless(keyless));
            }
            StagedPlatformNodeRow::Typed {
                index,
                script,
                public_key,
                used_raw,
                reserved_at,
            } => {
                let StagedPlatformNodeKey::EdDSA(public_key) = public_key else {
                    return Err(log.refuse(
                        Some(index),
                        "provider platform pool row does not carry an EdDSA public key",
                    ));
                };
                let address = match script {
                    Ok(address) => address,
                    Err(source) => {
                        // Match `load_used_addresses_with_ctx`'s `used = 1` filter so
                        // `used = 1` is not double-counted while other nonzero values still report.
                        if used_raw == 1 {
                            continue;
                        }
                        if let Err(err) = ctx.tolerate_at(
                            LoadSite::UndecodableAddressScript,
                            SiteCoords {
                                wallet_id: Some(*log.wallet_id),
                                account_type: log.account_type,
                                contact: contact_log_id(log.wallet_id, log.account_type),
                                affected: 1,
                                detail: Some(&log.pool_type),
                            },
                            WalletStorageError::from(source),
                        ) {
                            first_script_err.get_or_insert(err);
                        }
                        continue;
                    }
                };
                let used_stored = used_raw != 0;
                let used = used_stored
                    || pool
                        .addresses()
                        .get(&index)
                        .is_some_and(|info| info.is_used());
                restore_platform_node_entry(
                    pool,
                    network,
                    index,
                    address.clone(),
                    Some(public_key),
                    overlaid_address_state(used, None),
                )
                .map_err(|error| map_platform_node_pool_error(error, log, index))?;
                deferred.push(DeferredPlatformNodeRow::TypedReservation {
                    address,
                    used_stored,
                    used,
                    reserved_at,
                });
            }
        }
    }
    if let Some(err) = first_script_err {
        return Err(err);
    }

    Ok(PendingPlatformNodePool {
        highest_stored,
        deferred,
    })
}

/// Finish restoring a `ProviderPlatformKeys` / `AbsentHardened` pool after
/// per-account pool-type checks have succeeded.
///
/// Checks `MAX(address_index)` conversion before Phase 3 applies typed
/// reservation timestamps and restores keyless rows through the shared
/// platform-node owner and storage overlay.
fn finish_platform_node_pool(
    pending: PendingPlatformNodePool,
    log: &PoolLogContext<'_>,
    pool: &mut AddressPool,
    ctx: &LoadCtx,
) -> Result<i64, WalletStorageError> {
    if let Some(highest_stored) = pending.highest_stored {
        i64_to_u32("core_address_pool.address_index", highest_stored?)?;
    }
    let network = pool.network();
    let mut restored_reservations: i64 = 0;
    for row in pending.deferred {
        match row {
            DeferredPlatformNodeRow::TypedReservation {
                address,
                used_stored,
                used,
                reserved_at,
            } => {
                let reserved = reserved_at?
                    .map(|at| i64_to_u64("core_address_pool.reserved_at", at))
                    .transpose()?;
                if !used {
                    if let Some(at) = reserved {
                        pool.reserve(&address, at);
                    }
                }
                restored_reservations += i64::from(!used_stored && reserved.is_some());
            }
            DeferredPlatformNodeRow::Keyless(row) => {
                let index = i64_to_u32("core_address_pool.address_index", row.index_raw?)?;
                let address = match row.script.into_decoded()? {
                    Ok(address) => address,
                    Err(source) => {
                        // Match `load_used_addresses_with_ctx`'s `used = 1` filter so
                        // `used = 1` is not double-counted while other nonzero values still report.
                        if row.used_raw? == 1 {
                            continue;
                        }
                        ctx.tolerate_at(
                            LoadSite::UndecodableAddressScript,
                            SiteCoords {
                                wallet_id: Some(*log.wallet_id),
                                account_type: log.account_type,
                                contact: contact_log_id(log.wallet_id, log.account_type),
                                affected: 1,
                                detail: Some(&log.pool_type),
                            },
                            WalletStorageError::from(source),
                        )?;
                        continue;
                    }
                };
                let used_stored = row.used_raw? != 0;
                let reserved = row
                    .reserved_at?
                    .map(|at| i64_to_u64("core_address_pool.reserved_at", at))
                    .transpose()?;
                ChildIndex::new(index).map_err(|source| {
                    map_platform_node_pool_error(
                        PlatformNodePoolError::InvalidChildIndex {
                            index,
                            source: KeyWalletError::Bip32(source),
                        },
                        log,
                        index,
                    )
                })?;
                let overlay = prepare_pool_row_overlay(
                    pool,
                    log,
                    index,
                    &address,
                    None,
                    used_stored,
                    reserved,
                )?;
                restore_platform_node_entry(pool, network, index, address, None, overlay.state)
                    .map_err(|error| map_platform_node_pool_error(error, log, index))?;
                restored_reservations += i64::from(overlay.stored_reservation);
            }
        }
    }
    Ok(restored_reservations)
}

/// Addresses a contact had under a payment key they replaced.
pub(crate) type StaleContactAddresses = std::collections::HashMap<dashcore::Address, StaleContact>;

/// Where a stale contact address is stored.
#[derive(Clone, Copy, Debug)]
pub(crate) enum StaleContact {
    /// Among the live rows of this account, where a load reports it.
    AmongLiveRows(AccountType),
    /// In `core_address_pool_retired`, where it belongs.
    Retired,
}

/// Restore every persisted Core pool, including handed-out and pre-derived keys.
///
/// A restored entry is an address the wallet goes on to hand out, so a row is
/// not taken on trust where it can be checked. Each pool is first derived,
/// from the account's public key in `wallet`, through its highest stored
/// index; a row then overlays an entry this wallet derived itself and must
/// name the same address and key.
///
/// That derivation is budgeted by the pool's own row count (see
/// [`UNSTORED_INDEX_ALLOWANCE`]), so a deep pool the wallet really grew
/// restores in full, while an index with almost nothing stored below it
/// cannot force unbounded work. A row above the budget is not restored, as
/// an `AddressPool` cannot hold an entry above a gap: it is counted as
/// [`LoadSite::PoolRowBeyondDerivationBudget`] under either policy and the
/// wallet loads without it, the way the discovery walk defers an address it
/// cannot reach.
///
/// One-time funding keys ([`ONE_TIME_FUNDING_LABELS`]) get no such leniency.
/// A row of theirs that is used or reserved and that no pool restored here
/// takes back — its coordinates match no account, it lies above the budget,
/// or its script cannot be read — fails the wallet: loading without it would
/// hand the same key out again. A row that is gone altogether leaves nothing
/// to notice, and a wallet that rebuilds no account is not asked.
///
/// `AbsentHardened` pools are the exception. A hardened child cannot be
/// derived from public key material, and a watch-only load holds nothing
/// else, so their rows — the pre-derived platform-node keys — are trusted as
/// stored.
pub(crate) fn restore_pools(
    conn: &Connection,
    wallet_id: &WalletId,
    wallet: &key_wallet::wallet::Wallet,
    wallet_info: &mut key_wallet::wallet::ManagedWalletInfo,
    ctx: &LoadCtx,
) -> Result<StaleContactAddresses, WalletStorageError> {
    let mut stale = StaleContactAddresses::new();
    let mut accounts = wallet_info.accounts.all_accounts_mut();
    // No account, no pool: there is nothing to restore into, and nothing a
    // stored reservation could be handed out from, so the store is not asked,
    // and the key-class audit below waits for a load with an account.
    if accounts.is_empty() {
        return Ok(stale);
    }
    // Validate and insert typed platform-node rows ahead of the per-account
    // loop so typed diagnostics take precedence over invalid pool types and
    // earlier accounts, while `MAX(address_index)`, typed reservations, and
    // keyless rows wait until the loop reaches the hardened pool.
    let mut pending_platform_node_pool = None;
    for account in &mut accounts {
        let account_type = account.managed_account_type().to_account_type();
        if account_type != AccountType::ProviderPlatformKeys {
            continue;
        }
        let Some(pool) = account
            .managed_account_type_mut()
            .address_pools_mut()
            .into_iter()
            .find(|pool| pool.pool_type() == AddressPoolType::AbsentHardened)
        else {
            break;
        };
        let label = accounts::account_type_db_label(&account_type);
        let account_index = i64::from(accounts::account_index(&account_type));
        let key_class = i64::from(accounts::account_key_class(&account_type));
        let (user, friend) = accounts::account_dashpay_ids(&account_type);
        let contact = contact_log_id(wallet_id, &account_type);
        let blob_size_limit = i64::try_from(blob::BLOB_SIZE_LIMIT_BYTES).unwrap_or(i64::MAX);
        // Guard blob projections only for the platform-node pool so a key above
        // SQLite's connection limit still reports BlobTooLarge while non-platform
        // pools keep the unguarded SQLITE_TOOBIG behaviour.
        let mut stored_platform_node_rows = conn.prepare_cached(
            "SELECT address_index, length(script), \
             CASE WHEN length(script) <= ?8 THEN script END AS script, \
             length(public_key), \
             CASE WHEN length(public_key) <= ?8 THEN public_key END AS public_key, \
             key_type, used, reserved_at FROM core_address_pool \
             WHERE wallet_id = ?1 AND account_type = ?2 AND account_index = ?3 \
               AND key_class = ?4 AND user_identity_id = ?5 AND friend_identity_id = ?6 \
               AND pool_type = ?7 ORDER BY address_index",
        )?;
        let log = PoolLogContext {
            wallet_id,
            account_type: &account_type,
            contact: contact.as_deref(),
            pool_type: AddressPoolType::AbsentHardened,
        };
        let mut rows = stored_platform_node_rows.query(params![
            wallet_id.as_slice(),
            label,
            account_index,
            key_class,
            user.as_slice(),
            friend.as_slice(),
            pool_type_to_i64(AddressPoolType::AbsentHardened),
            blob_size_limit,
        ])?;
        pending_platform_node_pool = Some(restore_platform_node_typed_rows(
            &mut rows, &log, pool, ctx,
        )?);
        break;
    }
    // Prepared once, and cached like every repeated-shape statement in this
    // module: every account and pool below binds the same three shapes.
    let mut stored_pool_types = conn.prepare_cached(
        "SELECT DISTINCT pool_type FROM core_address_pool \
         WHERE wallet_id = ?1 AND account_type = ?2 AND account_index = ?3 \
           AND key_class = ?4 AND user_identity_id = ?5 AND friend_identity_id = ?6",
    )?;
    let mut highest_stored_index = conn.prepare_cached(
        "SELECT MAX(address_index), COUNT(*) FROM core_address_pool \
         WHERE wallet_id = ?1 AND account_type = ?2 AND account_index = ?3 \
           AND key_class = ?4 AND user_identity_id = ?5 AND friend_identity_id = ?6 \
           AND pool_type = ?7",
    )?;
    let mut stored_rows = conn.prepare_cached(
        "SELECT address_index, length(script), script, length(public_key), public_key, \
         key_type, used, reserved_at FROM core_address_pool \
         WHERE wallet_id = ?1 AND account_type = ?2 AND account_index = ?3 \
           AND key_class = ?4 AND user_identity_id = ?5 AND friend_identity_id = ?6 \
           AND pool_type = ?7 ORDER BY address_index",
    )?;
    let mut excluded_reservations = 0;
    let mut restored_reservations: i64 = 0;
    // Coordinates of every one-time funding pool restored below.
    let mut one_time_pools = std::collections::HashSet::new();
    for mut account in accounts {
        let account_type = account.managed_account_type().to_account_type();
        let label = accounts::account_type_db_label(&account_type);
        let one_time = ONE_TIME_FUNDING_LABELS.contains(&label);
        let (user, friend) = accounts::account_dashpay_ids(&account_type);
        let external = wallet
            .accounts
            .account_of_type(account_type)
            .filter(|_| label == accounts::DASHPAY_EXTERNAL_LABEL);
        let key_source = wallet.key_source_for_account(account_type);
        let key_source = key_source.can_derive().then_some(&key_source);
        let contact = contact_log_id(wallet_id, &account_type);
        let account_index = i64::from(accounts::account_index(&account_type));
        let key_class = i64::from(accounts::account_key_class(&account_type));
        // A row filed under a pool this account does not have is read by no
        // pool below, so whatever it reserves would be dropped by a load that
        // reports success.
        let pool_types: Vec<i64> = account
            .managed_account_type()
            .address_pools()
            .iter()
            .map(|pool| pool_type_to_i64(pool.pool_type()))
            .collect();
        let mut stored = stored_pool_types.query(params![
            wallet_id.as_slice(),
            label,
            account_index,
            key_class,
            user.as_slice(),
            friend.as_slice(),
        ])?;
        while let Some(row) = stored.next()? {
            let stored_pool_type: i64 = row.get(0)?;
            if !pool_types.contains(&stored_pool_type) {
                return Err(refuse_pool_row(
                    wallet_id,
                    &account_type,
                    contact.as_deref(),
                    &stored_pool_type,
                    None,
                    "core pool row names a pool its account does not have",
                ));
            }
        }
        for pool in account.managed_account_type_mut().address_pools_mut() {
            let pool_type = pool.pool_type();
            if one_time {
                one_time_pools.insert((
                    label.to_string(),
                    account_index,
                    key_class,
                    user.to_vec(),
                    friend.to_vec(),
                    pool_type_to_i64(pool_type),
                ));
            }
            let log = PoolLogContext {
                wallet_id,
                account_type: &account_type,
                contact: contact.as_deref(),
                pool_type,
            };
            // Finish the deferred hardened platform-node pool once per-account
            // pool-type checks have run, checking `MAX(address_index)` before
            // applying typed reservations and keyless rows.
            if account_type == AccountType::ProviderPlatformKeys
                && pool_type == AddressPoolType::AbsentHardened
            {
                if let Some(pending) = pending_platform_node_pool.take() {
                    restored_reservations += finish_platform_node_pool(pending, &log, pool, ctx)?;
                }
                continue;
            }
            let pool_rows = params![
                wallet_id.as_slice(),
                label,
                account_index,
                key_class,
                user.as_slice(),
                friend.as_slice(),
                pool_type_to_i64(pool_type)
            ];
            let (highest_stored, stored): (Option<i64>, i64) =
                highest_stored_index.query_row(pool_rows, |row| Ok((row.get(0)?, row.get(1)?)))?;
            if let Some(highest_stored) = highest_stored {
                derive_towards(
                    pool,
                    key_source,
                    i64_to_u32("core_address_pool.address_index", highest_stored)?,
                    // Saturating: a larger count only widens the budget.
                    u32::try_from(stored).unwrap_or(u32::MAX),
                )?;
            }
            let mut stale_rows = 0;
            let mut beyond_budget = 0usize;
            let mut rows = stored_rows.query(pool_rows)?;
            while let Some(row) = rows.next()? {
                let index = i64_to_u32("core_address_pool.address_index", row.get(0)?)?;
                blob::check_size(row.get(1)?)?;
                let script = dashcore::ScriptBuf::from_bytes(row.get(2)?);
                let address = match dashcore::Address::from_script(&script, pool.network()) {
                    Ok(address) => address,
                    Err(source) => {
                        // No earlier reader accounts for a one-time funding key.
                        if one_time
                            && (row.get::<_, bool>(6)? || row.get::<_, Option<i64>>(7)?.is_some())
                        {
                            return Err(refuse_pool_row(
                                wallet_id,
                                &account_type,
                                contact.as_deref(),
                                &pool_type,
                                Some(index),
                                ONE_TIME_ROW_NOT_RESTORED,
                            ));
                        }
                        if row.get::<_, bool>(6)? {
                            continue;
                        }
                        ctx.tolerate_at(
                            LoadSite::UndecodableAddressScript,
                            SiteCoords {
                                wallet_id: Some(*wallet_id),
                                account_type: &account_type,
                                contact: contact_log_id(wallet_id, &account_type),
                                affected: 1,
                                detail: Some(&pool_type),
                            },
                            WalletStorageError::from(source),
                        )?;
                        continue;
                    }
                };
                let public_key = read_pool_public_key(
                    row,
                    wallet_id,
                    &account_type,
                    contact.as_deref(),
                    &pool_type,
                    index,
                )?;
                let used: bool = row.get(6)?;
                let reserved: Option<i64> = row.get(7)?;
                let reserved = reserved
                    .map(|at| i64_to_u64("core_address_pool.reserved_at", at))
                    .transpose()?;
                let child = if pool_type == AddressPoolType::AbsentHardened {
                    ChildIndex::new(index).map(ChildNumber::Hardened)
                } else {
                    ChildIndex::new(index).map(ChildNumber::Normal)
                }
                .map_err(|source| WalletStorageError::AccountRecordInvalid {
                    e: KeyWalletError::Bip32(source),
                })?;
                let mut path = pool.base_path().clone();
                path.push(child);
                if let Some(external) = external {
                    // A sparse row still needs a single child check before its coins can be routed.
                    let derived = match pool.address_at_index(index) {
                        Some(current) => current,
                        None => external
                            .derive_address_at(pool_type, index, None)
                            .map_err(|e| WalletStorageError::AccountRecordInvalid { e })?,
                    };
                    if derived != address && pool.address_index(&address).is_none() {
                        // A typed row is stale only when its key produces its script.
                        if let Some(PublicKeyType::ECDSA(key)) = &public_key {
                            let coherent = dashcore::PublicKey::from_slice(key).is_ok_and(|key| {
                                dashcore::Address::p2pkh(&key, pool.network()) == address
                            });
                            if !coherent {
                                return Err(refuse_pool_row(
                                    wallet_id,
                                    &account_type,
                                    contact.as_deref(),
                                    &pool_type,
                                    Some(index),
                                    "core pool row conflicts with its derived address or key",
                                ));
                            }
                        }
                        stale.insert(address, StaleContact::AmongLiveRows(account_type));
                        stale_rows += 1;
                        excluded_reservations += i64::from(!used && reserved.is_some());
                        continue;
                    }
                }
                if !pool.addresses().contains_key(&index)
                    && pool_type != AddressPoolType::AbsentHardened
                    // A contact address held at another index still needs the duplicate check below.
                    && (external.is_none() || !pool.contains_address(&address))
                {
                    // The pool was derived as far as its budget reaches, so a
                    // row above its end is one the budget left out.
                    if key_source.is_some()
                        && pool.highest_generated().is_some_and(|end| index > end)
                    {
                        if one_time && (used || reserved.is_some()) {
                            return Err(refuse_pool_row(
                                wallet_id,
                                &account_type,
                                contact.as_deref(),
                                &pool_type,
                                Some(index),
                                ONE_TIME_ROW_NOT_RESTORED,
                            ));
                        }
                        beyond_budget += 1;
                        continue;
                    }
                    return Err(refuse_pool_row(
                        wallet_id,
                        &account_type,
                        contact.as_deref(),
                        &pool_type,
                        Some(index),
                        "core pool row has no derived entry to be checked against",
                    ));
                }
                let overlay = prepare_pool_row_overlay(
                    pool,
                    &log,
                    index,
                    &address,
                    public_key.as_ref(),
                    used,
                    reserved,
                )?;
                let info = key_wallet::AddressInfo {
                    address,
                    public_key: public_key.or_else(|| {
                        pool.addresses()
                            .get(&index)
                            .and_then(|existing| existing.public_key.clone())
                    }),
                    index,
                    path,
                    state: overlay.state,
                };
                pool.insert(info)
                    .map_err(|e| WalletStorageError::AccountRecordInvalid { e })?;
                restored_reservations += i64::from(overlay.stored_reservation);
            }
            if stale_rows > 0 {
                ctx.note_degraded(
                    LoadSite::StaleContactPoolRow,
                    SiteCoords {
                        wallet_id: Some(*wallet_id),
                        account_type: &account_type,
                        contact: contact.clone(),
                        affected: stale_rows,
                        detail: Some(&pool_type),
                    },
                    "stored address differs from the current external contact key at its index",
                );
            }
            if beyond_budget > 0 {
                ctx.note_degraded(
                    LoadSite::PoolRowBeyondDerivationBudget,
                    SiteCoords {
                        wallet_id: Some(*wallet_id),
                        account_type: &account_type,
                        contact: contact_log_id(wallet_id, &account_type),
                        affected: beyond_budget,
                        detail: Some(&pool_type),
                    },
                    "stored pool rows sit above the derivation budget of their pool, so they are \
                     not restored",
                );
            }
        }
    }
    // Rows are read account by account, so a row whose coordinates match no
    // pool restored above was read by nobody. For a one-time funding key that
    // is used or reserved, loading on would hand the key out a second time.
    // A live standard reservation outside key class zero is read by
    // nobody too. Standard snapshots always write class zero, and a release
    // writes the class-zero row, so restoring it in memory would leave the
    // original claim on disk; the wallet is refused instead.
    let [l0, l1, l2, l3, l4, l5] = ONE_TIME_FUNDING_LABELS;
    let mut one_time_rows = conn.prepare_cached(
        "SELECT account_type, account_index, key_class, user_identity_id, friend_identity_id, \
         pool_type, address_index FROM core_address_pool \
         WHERE wallet_id = ?1 AND ((account_type IN (?2, ?3, ?4, ?5, ?6, ?7) \
           AND (used = 1 OR reserved_at IS NOT NULL)) \
           OR (account_type IN (?8, ?9) AND key_class <> 0 AND used = 0 \
           AND reserved_at IS NOT NULL))",
    )?;
    let mut rows = one_time_rows.query(params![
        wallet_id.as_slice(),
        l0,
        l1,
        l2,
        l3,
        l4,
        l5,
        STANDARD_BIP44_LABEL,
        STANDARD_BIP32_LABEL
    ])?;
    while let Some(row) = rows.next()? {
        let pool: (String, i64, i64, Vec<u8>, Vec<u8>, i64) = (
            row.get(0)?,
            row.get(1)?,
            row.get(2)?,
            row.get(3)?,
            row.get(4)?,
            row.get(5)?,
        );
        if pool.0 == STANDARD_BIP44_LABEL || pool.0 == STANDARD_BIP32_LABEL {
            return Err(refuse_pool_row(
                wallet_id,
                &format_args!("{}[{}], key class {}", pool.0, pool.1, pool.2),
                None,
                &pool.5,
                u32::try_from(row.get::<_, i64>(6)?).ok(),
                STANDARD_RESERVATION_KEY_CLASS,
            ));
        }
        if !one_time_pools.contains(&pool) {
            // The identity ids of the row are left out of the log.
            return Err(refuse_pool_row(
                wallet_id,
                &format_args!("{}[{}], key class {}", pool.0, pool.1, pool.2),
                None,
                &pool.5,
                u32::try_from(row.get::<_, i64>(6)?).ok(),
                ONE_TIME_ROW_UNMATCHED,
            ));
        }
    }
    // A reservation of any other account can go unread the same way. Whether
    // its row is damaged or belongs to an account this wallet no longer
    // rebuilds cannot be told from the row, and handing its address out again
    // costs privacy, not funds, so it is reported under either policy instead
    // of failing the wallet.
    let stored_reservations: i64 = conn
        .prepare_cached(
            "SELECT COUNT(*) FROM core_address_pool \
             WHERE wallet_id = ?1 AND used = 0 AND reserved_at IS NOT NULL",
        )?
        .query_row(params![wallet_id.as_slice()], |row| row.get(0))?;
    let unrestored =
        stored_reservations.saturating_sub(restored_reservations + excluded_reservations);
    if unrestored > 0 {
        ctx.note_degraded(
            LoadSite::UnrestoredPoolReservation,
            SiteCoords {
                wallet_id: Some(*wallet_id),
                account_type: &"wallet",
                contact: None,
                affected: usize::try_from(unrestored).unwrap_or(usize::MAX),
                detail: None,
            },
            "stored address reservations were taken back by no pool this wallet restored, \
             so those addresses can be handed out again",
        );
    }
    Ok(stale)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dashcore::PubkeyHash;
    use key_wallet::bip32::ChildIndex;
    use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;
    use key_wallet::wallet::{ManagedWalletInfo, Wallet};

    /// In-memory connection with the full schema migrated in, so tests insert
    /// through the production DDL.
    fn migrated_conn() -> rusqlite::Connection {
        let mut conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::sqlite::migrations::run(&mut conn).unwrap();
        conn
    }

    #[test]
    fn should_accept_current_and_legacy_pool_account_labels() {
        let conn = migrated_conn();
        let wallet = [0x79; 32];
        conn.execute(
            "INSERT INTO wallets (wallet_id, network, birth_height) VALUES (?1, 'testnet', 0)",
            params![wallet.as_slice()],
        )
        .unwrap();
        let address = dashcore::Address::new(
            dashcore::Network::Testnet,
            dashcore::address::Payload::PubkeyHash(dashcore::PubkeyHash::from_byte_array([7; 20])),
        );
        let script = address.script_pubkey();
        for label in accounts::ACCOUNT_TYPE_LABELS
            .iter()
            .copied()
            .chain(std::iter::once(accounts::LEGACY_STANDARD_LABEL))
        {
            conn.execute("DELETE FROM core_address_pool", []).unwrap();
            conn.execute(
                "INSERT INTO core_address_pool \
                    (wallet_id, account_type, account_index, key_class, pool_type, \
                     address_index, script, used) \
                 VALUES (?1, ?2, 0, 0, 0, 0, ?3, 1)",
                params![wallet.as_slice(), label, script.as_bytes()],
            )
            .unwrap();
            let owner = owning_account_for_script(&conn, &wallet, script.as_bytes())
                .unwrap()
                .unwrap();
            assert_eq!(owner.account_type, label);
            let used = load_used_addresses(&conn, &wallet, dashcore::Network::Testnet).unwrap();
            assert_eq!(used, vec![(address.clone(), owner)]);
        }
    }

    /// UTXO ownership considers every pool row, while the reuse guard selects
    /// only rows explicitly marked used.
    #[test]
    fn shared_script_resolvers_apply_their_distinct_source_filters() {
        use dashcore::address::Payload;
        use dashcore::PubkeyHash;

        let mut conn = migrated_conn();
        let w = [0x77u8; 32];
        conn.execute(
            "INSERT INTO wallets (wallet_id, network, birth_height) VALUES (?1, 'testnet', 0)",
            params![&w[..]],
        )
        .unwrap();
        let address = dashcore::Address::new(
            dashcore::Network::Testnet,
            Payload::PubkeyHash(PubkeyHash::from_byte_array([0xAB; 20])),
        );
        let script = address.script_pubkey();
        let tx = conn.transaction().unwrap();
        // Same script under two account types with different account_index.
        // Insert the later-sorting `standard_bip44` FIRST so a bare `LIMIT 1`
        // could return either row depending on SQLite's scan order.
        tx.execute(
            "INSERT INTO core_address_pool \
                (wallet_id, account_type, account_index, key_class, pool_type, \
                 address_index, script, used) \
             VALUES (?1, 'standard_bip44', 9, 0, 0, 0, ?2, 1)",
            params![&w[..], script.as_bytes()],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO core_address_pool \
                (wallet_id, account_type, account_index, key_class, pool_type, \
                 address_index, script, used) \
             VALUES (?1, 'coinjoin', 4, 0, 0, 0, ?2, 0)",
            params![&w[..], script.as_bytes()],
        )
        .unwrap();
        // ORDER BY account_type ASC: 'coinjoin' < 'standard_bip44', so the
        // coinjoin row (account_index 4) is the deterministic winner.
        let got = owning_account_for_script(&tx, &w, script.as_bytes())
            .unwrap()
            .expect("shared script owner");
        assert_eq!(
            got.account_index, 4,
            "tie-break must pick the account_type-min row"
        );
        tx.commit().unwrap();

        let used =
            load_used_addresses_with_ctx(&conn, &w, dashcore::Network::Testnet, &LoadCtx::strict())
                .unwrap();
        assert_eq!(used.len(), 1);
        assert_eq!(used[0].0, address);
        assert_eq!(used[0].1.account_index, 9);
    }

    /// A stored `script` that parses as bytes but not as an address must
    /// surface `AddressDecode` — carrying the upstream
    /// `dashcore::address::Error` — not the context-free `BlobDecode` that
    /// discards *why* the script failed.
    #[test]
    fn load_used_addresses_wraps_address_error_as_address_decode() {
        let conn = migrated_conn();
        let w = [0x88u8; 32];
        conn.execute(
            "INSERT INTO wallets (wallet_id, network, birth_height) VALUES (?1, 'testnet', 0)",
            params![&w[..]],
        )
        .unwrap();
        // A bare OP_RETURN script is well-formed bytes but not any address
        // type, so `Address::from_script` returns `UnrecognizedScript`.
        let bad_script = [0x6au8];
        conn.execute(
            "INSERT INTO core_address_pool \
                (wallet_id, account_type, account_index, key_class, pool_type, \
                 address_index, script, used) \
             VALUES (?1, 'coinjoin', 0, 0, 0, 0, ?2, 1)",
            params![&w[..], &bad_script[..]],
        )
        .unwrap();

        let err =
            load_used_addresses_with_ctx(&conn, &w, dashcore::Network::Testnet, &LoadCtx::strict())
                .expect_err("an unparseable script must be a hard error");
        assert!(
            matches!(err, WalletStorageError::AddressDecode { .. }),
            "expected AddressDecode carrying the upstream error, got {err:?}"
        );
    }

    fn with_pool_of<R>(
        info: &mut key_wallet::wallet::ManagedWalletInfo,
        address: &dashcore::Address,
        read: impl Fn(&mut AddressPool, u32) -> R,
    ) -> R {
        for mut account in info.accounts.all_accounts_mut() {
            for pool in account.managed_account_type_mut().address_pools_mut() {
                if let Some(index) = pool.address_index(address) {
                    return read(pool, index);
                }
            }
        }
        panic!("the address must belong to a pool");
    }

    /// A wallet whose BIP44 external pool is stored exactly as derived, and
    /// the first receive address of that pool.
    fn wallet_with_stored_external_pool(
        conn: &mut rusqlite::Connection,
    ) -> (
        key_wallet::wallet::Wallet,
        key_wallet::wallet::ManagedWalletInfo,
        dashcore::Address,
    ) {
        use key_wallet::account::{AccountType, StandardAccountType};
        use key_wallet::wallet::initialization::WalletAccountCreationOptions;
        use key_wallet::wallet::{ManagedWalletInfo, Wallet};

        let wallet = Wallet::new_random(
            dashcore::Network::Testnet,
            WalletAccountCreationOptions::Default,
        )
        .unwrap();
        conn.execute(
            "INSERT INTO wallets (wallet_id, network, birth_height) VALUES (?1, 'testnet', 0)",
            params![wallet.wallet_id.as_slice()],
        )
        .unwrap();
        let mut info = ManagedWalletInfo::from_wallet(&wallet, 0);
        let xpub = wallet.accounts.standard_bip44_accounts[&ChildIndex::ZERO].account_xpub;
        let address = info
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .unwrap()
            .next_receive_address(Some(&xpub))
            .unwrap();
        let stored = with_pool_of(&mut info, &address, |pool, _| AccountAddressPoolEntry {
            account_type: AccountType::Standard {
                index: ChildIndex::ZERO,
                standard_account_type: StandardAccountType::BIP44Account,
            },
            pool_type: pool.pool_type(),
            addresses: pool.addresses().values().cloned().collect(),
        });
        let tx = conn.transaction().unwrap();
        apply_pools(&tx, &wallet.wallet_id, std::slice::from_ref(&stored)).unwrap();
        tx.commit().unwrap();
        (wallet, info, address)
    }

    /// `restore_pools` overlays a persisted row on the entry the load
    /// projection already built, and a repaired wallet is rebuilt twice in
    /// one load. Usage the chain already showed on that entry must survive an
    /// older row that still reads unused, in every round.
    #[test]
    fn restore_pools_keeps_chain_derived_usage_across_repeated_restores() {
        let mut conn = migrated_conn();
        let (wallet, mut info, address) = wallet_with_stored_external_pool(&mut conn);
        with_pool_of(&mut info, &address, |pool, _| {
            assert!(pool.mark_used(&address), "the stored row reads unused");
        });

        let ctx = LoadCtx::strict();
        for round in 1..=2 {
            restore_pools(&conn, &wallet.wallet_id, &wallet, &mut info, &ctx).unwrap();
            with_pool_of(&mut info, &address, |pool, index| {
                assert!(pool.addresses()[&index].is_used(), "restore round {round}");
                assert_eq!(pool.highest_used(), Some(index), "restore round {round}");
            });
        }
    }

    /// The pool is derived through a stored row only as far as its budget
    /// reaches. A row above that is left out: the row is counted, and the
    /// rest of the pool is restored. The index used here would take billions of
    /// derivations if the budget did not hold.
    #[test]
    fn restore_pools_skips_a_row_the_derivation_budget_cannot_reach() {
        let mut conn = migrated_conn();
        let (wallet, mut info, address) = wallet_with_stored_external_pool(&mut conn);
        let derived_end = with_pool_of(&mut info, &address, |pool, _| pool.highest_generated())
            .expect("the stored pool is derived");
        let stored_rows: u32 = conn
            .query_row("SELECT COUNT(*) FROM core_address_pool", [], |row| {
                row.get(0)
            })
            .unwrap();
        let unreachable = u32::try_from(i32::MAX).unwrap();
        let moved = conn
            .execute(
                "UPDATE core_address_pool SET address_index = ?1 \
                 WHERE address_index = (SELECT MAX(address_index) FROM core_address_pool)",
                params![i64::from(unreachable)],
            )
            .unwrap();
        assert_eq!(moved, 1);

        let ctx = LoadCtx::strict();
        restore_pools(&conn, &wallet.wallet_id, &wallet, &mut info, &ctx)
            .expect("an unreachable row must not fail the wallet");
        assert_eq!(
            ctx.degradation()
                .by_site
                .get(&LoadSite::PoolRowBeyondDerivationBudget),
            Some(&1),
            "the row left out must be counted"
        );
        with_pool_of(&mut info, &address, |pool, index| {
            assert!(
                !pool.addresses().contains_key(&unreachable),
                "a row that could not be checked must not be restored"
            );
            assert_eq!(pool.addresses()[&index].address, address);
            assert_eq!(
                pool.highest_generated(),
                Some(derived_end + stored_rows + UNSTORED_INDEX_ALLOWANCE),
                "nothing may be derived beyond the budget"
            );
        });
    }

    #[test]
    fn should_bound_derivation_from_an_empty_pool_at_the_maximum_stored_index() {
        use key_wallet::bip32::DerivationPath;
        use key_wallet::wallet::initialization::WalletAccountCreationOptions;
        use key_wallet::wallet::Wallet;

        let wallet = Wallet::new_random(
            dashcore::Network::Testnet,
            WalletAccountCreationOptions::Default,
        )
        .unwrap();
        let source = KeySource::Public(wallet.accounts.all_accounts()[0].account_xpub);
        let mut pool = AddressPool::new_without_generation(
            DerivationPath::master(),
            AddressPoolType::External,
            20,
            dashcore::Network::Testnet,
        );
        assert_eq!(pool.highest_generated(), None);
        derive_towards(&mut pool, Some(&source), u32::MAX, 1).unwrap();
        assert_eq!(pool.highest_generated(), Some(UNSTORED_INDEX_ALLOWANCE));
        assert!(pool.address_at_index(u32::MAX).is_none());
    }

    /// The typed error names what is wrong; the log has to name where, without
    /// the address or the key.
    #[test]
    #[tracing_test::traced_test]
    fn restore_pools_logs_where_a_refused_row_sits() {
        const INDEX: u32 = 3;
        let mut conn = migrated_conn();
        let (wallet, mut info, address) = wallet_with_stored_external_pool(&mut conn);
        let derived = with_pool_of(&mut info, &address, |pool, _| {
            pool.addresses()[&INDEX].address.clone()
        });
        let foreign = format!("76a914{}88ac", "42".repeat(20));
        let rewritten = conn
            .execute(
                &format!(
                    "UPDATE core_address_pool SET script = X'{foreign}' WHERE address_index = ?1"
                ),
                params![INDEX],
            )
            .unwrap();
        assert_eq!(rewritten, 1);

        let error = restore_pools(
            &conn,
            &wallet.wallet_id,
            &wallet,
            &mut info,
            &LoadCtx::strict(),
        )
        .expect_err("a row that contradicts its derivation is refused");
        assert!(
            matches!(
                error,
                WalletStorageError::BlobDecode { reason }
                    if reason == "core pool row conflicts with its derived address or key"
            ),
            "unexpected error: {error:?}"
        );
        for coordinate in [
            hex::encode(wallet.wallet_id),
            "account_type=Standard{idx:0,BIP44}".to_string(),
            "pool_type=External".to_string(),
            format!("address_index=Some({INDEX})"),
            "core pool row conflicts with its derived address or key".to_string(),
        ] {
            assert!(
                logs_contain(&coordinate),
                "missing from the log: {coordinate}"
            );
        }
        for withheld in [derived.to_string(), foreign, "42".repeat(20)] {
            assert!(!logs_contain(&withheld), "must not be logged: {withheld}");
        }
    }

    #[test]
    #[tracing_test::traced_test]
    fn should_log_dashpay_contact_without_identity_ids_when_refusing_pool_rows() {
        use dashcore::hashes::sha256;
        use key_wallet::account::AccountType;
        use key_wallet::wallet::{
            initialization::WalletAccountCreationOptions, ManagedWalletInfo, Wallet,
        };

        let user_identity_id = [0x21; 32];
        let friend_identity_id = [0x43; 32];
        let account_type = AccountType::DashpayReceivingFunds {
            index: ChildIndex::new_const(7),
            user_identity_id,
            friend_identity_id,
        };
        let mut wallet = Wallet::new_random(
            dashcore::Network::Testnet,
            WalletAccountCreationOptions::Default,
        )
        .unwrap();
        wallet.add_account(account_type, None).unwrap();
        let mut info = ManagedWalletInfo::from_wallet(&wallet, 0);
        let mut conn = migrated_conn();
        conn.execute(
            "INSERT INTO wallets (wallet_id, network, birth_height) VALUES (?1, 'testnet', 0)",
            params![wallet.wallet_id.as_slice()],
        )
        .unwrap();
        let mut accounts = info.accounts.all_accounts_mut();
        let account = accounts
            .iter_mut()
            .find(|a| a.managed_account_type().to_account_type() == account_type)
            .unwrap();
        let mut pools = account.managed_account_type_mut().address_pools_mut();
        let pool = &mut pools[0];
        pool.generate_addresses(4, &wallet.key_source_for_account(account_type))
            .unwrap();
        let stored = AccountAddressPoolEntry {
            account_type,
            pool_type: pool.pool_type(),
            addresses: pool.addresses().values().cloned().collect(),
        };
        let tx = conn.transaction().unwrap();
        apply_pools(&tx, &wallet.wallet_id, &[stored]).unwrap();
        tx.commit().unwrap();
        conn.execute(
            "UPDATE core_address_pool SET script = ?1 WHERE address_index = 3",
            params![hex::decode(format!("76a914{}88ac", "42".repeat(20))).unwrap()],
        )
        .unwrap();
        assert!(restore_pools(
            &conn,
            &wallet.wallet_id,
            &wallet,
            &mut info,
            &LoadCtx::strict()
        )
        .is_err());

        for identity in [user_identity_id, friend_identity_id] {
            for raw in [
                hex::encode(identity),
                format!("{identity:?}"),
                format!("{identity:x?}"),
            ] {
                assert!(!logs_contain(&raw), "identity must not be logged: {raw}");
            }
        }
        let preimage = [wallet.wallet_id, user_identity_id, friend_identity_id].concat();
        let expected_contact = hex::encode(&sha256::Hash::hash(&preimage).to_byte_array()[..4]);
        for coordinate in [
            "account_type=DashpayReceiving{idx:7}".to_string(),
            format!("contact={expected_contact}"),
            "pool_type=Absent".to_string(),
            "address_index=Some(3)".to_string(),
        ] {
            assert!(
                logs_contain(&coordinate),
                "missing from the log: {coordinate}"
            );
        }
    }

    /// The asset-lock writer in `rs-platform-wallet` decides which accounts
    /// hold one-time funding keys; that crate does not export its list, so
    /// it is read from the source. A variant added there fails here until the
    /// label list follows.
    #[test]
    fn one_time_funding_labels_match_the_asset_lock_writer() {
        use key_wallet::account::AccountType;
        use std::collections::BTreeSet;

        let source = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../rs-platform-wallet/src/wallet/asset_lock/build.rs"
        ))
        .expect("the asset-lock writer's source");
        let writer = source
            .split_once("fn asset_lock_account_pool_entries")
            .and_then(|(_, body)| body.split_once("matches!("))
            .and_then(|(_, filter)| filter.split_once(".flat_map("))
            .map(|(filter, _)| filter)
            .expect("the writer's account filter");
        let named_by_writer: BTreeSet<&str> = writer
            .split("AccountType::")
            .skip(1)
            .map(|rest| {
                rest.split(|c: char| !c.is_alphanumeric())
                    .next()
                    .unwrap_or_default()
            })
            .collect();

        let accounts = [
            AccountType::IdentityRegistration,
            AccountType::IdentityTopUp {
                registration_index: ChildIndex::ZERO,
            },
            AccountType::IdentityTopUpNotBoundToIdentity,
            AccountType::IdentityInvitation,
            AccountType::AssetLockAddressTopUp,
            AccountType::AssetLockShieldedAddressTopUp,
        ];
        let named_here: BTreeSet<String> = accounts
            .iter()
            .map(|account| format!("{account:?}"))
            .map(|debug| {
                debug
                    .split([' ', '{'])
                    .next()
                    .unwrap_or_default()
                    .to_string()
            })
            .collect();
        assert_eq!(
            named_by_writer,
            named_here.iter().map(String::as_str).collect(),
            "the asset-lock writer snapshots a different set of accounts"
        );
        assert_eq!(
            accounts
                .iter()
                .map(accounts::account_type_db_label)
                .collect::<BTreeSet<_>>(),
            ONE_TIME_FUNDING_LABELS.into_iter().collect(),
        );
    }

    #[test]
    fn integer_discriminants_match_migration_domains() {
        use std::collections::BTreeSet;

        let pool_variants = [
            AddressPoolType::External,
            AddressPoolType::Internal,
            AddressPoolType::Absent,
            AddressPoolType::AbsentHardened,
        ];
        for variant in pool_variants {
            match variant {
                AddressPoolType::External
                | AddressPoolType::Internal
                | AddressPoolType::Absent
                | AddressPoolType::AbsentHardened => {}
            }
        }
        let pool_discriminants: BTreeSet<_> = pool_variants
            .iter()
            .copied()
            .map(pool_type_to_i64)
            .collect();
        assert_eq!(pool_discriminants, BTreeSet::from([0, 1, 2, 3]));
        assert_eq!(pool_discriminants.len(), pool_variants.len());

        let key_variants = [
            PublicKeyType::ECDSA(Vec::new()),
            PublicKeyType::EdDSA(Vec::new()),
            PublicKeyType::BLS(Vec::new()),
        ];
        for variant in &key_variants {
            match variant {
                PublicKeyType::ECDSA(_) | PublicKeyType::EdDSA(_) | PublicKeyType::BLS(_) => {}
            }
        }
        let key_discriminants: BTreeSet<_> = key_variants.iter().map(key_type_to_i64).collect();
        assert_eq!(key_discriminants, BTreeSet::from([0, 1, 2]));
        assert_eq!(key_discriminants.len(), key_variants.len());
    }

    #[test]
    fn should_not_retain_raw_script_bytes_in_scanned_platform_node_rows() {
        let conn = migrated_conn();
        let w = [0x91u8; 32];
        conn.execute(
            "INSERT INTO wallets (wallet_id, network, birth_height) VALUES (?1, 'testnet', 0)",
            params![&w[..]],
        )
        .unwrap();

        let valid_address = Address::new(
            Network::Testnet,
            Payload::PubkeyHash(dashcore::PubkeyHash::from_byte_array([0x33; 20])),
        );
        let valid_script = valid_address.script_pubkey();
        let large_unreadable_script = vec![0x6au8; 256 * 1024];
        let blob_size_limit = i64::try_from(blob::BLOB_SIZE_LIMIT_BYTES).unwrap();

        conn.execute(
            "INSERT INTO core_address_pool \
                (wallet_id, account_type, account_index, key_class, pool_type, \
                 address_index, script, used) \
             VALUES (?1, 'provider_platform_keys', 0, 0, 3, 0, ?2, 0)",
            params![&w[..], &large_unreadable_script[..]],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO core_address_pool \
                (wallet_id, account_type, account_index, key_class, pool_type, \
                 address_index, script, used) \
             VALUES (?1, 'provider_platform_keys', 0, 0, 3, 1, ?2, 0)",
            params![&w[..], valid_script.as_bytes()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO core_address_pool \
                (wallet_id, account_type, account_index, key_class, pool_type, \
                 address_index, script, used) \
             VALUES (?1, 'provider_platform_keys', 0, 0, 3, 2, 'not-a-blob', 0)",
            params![&w[..]],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO core_address_pool \
                (wallet_id, account_type, account_index, key_class, pool_type, \
                 address_index, script, used) \
             VALUES (?1, 'provider_platform_keys', 0, 0, 3, 3, zeroblob(?2), 0)",
            params![&w[..], blob_size_limit + 1],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO core_address_pool \
                (wallet_id, account_type, account_index, key_class, pool_type, \
                 address_index, script, public_key, key_type, used) \
             VALUES (?1, 'provider_platform_keys', 0, 0, 3, 4, ?2, ?3, 1, 0)",
            params![&w[..], &large_unreadable_script[..], &[0x44u8; 32][..]],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO core_address_pool \
                (wallet_id, account_type, account_index, key_class, pool_type, \
                 address_index, script, public_key, key_type, used) \
             VALUES (?1, 'provider_platform_keys', 0, 0, 3, 5, ?2, zeroblob(?3), 1, 0)",
            params![&w[..], valid_script.as_bytes(), blob_size_limit + 1],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO core_address_pool \
                (wallet_id, account_type, account_index, key_class, pool_type, \
                 address_index, script, public_key, key_type, used) \
             VALUES (?1, 'provider_platform_keys', 0, 0, 3, 6, ?2, ?3, 0, 0)",
            params![&w[..], valid_script.as_bytes(), "a".repeat(33)],
        )
        .unwrap();

        // Decoded addresses carry no heap allocation and staged script /
        // key / keyless row types have a small fixed footprint independent of script length.
        assert!(!std::mem::needs_drop::<Address>());
        assert!(
            std::mem::size_of::<ScannedScript>() <= 128,
            "ScannedScript must stay small and fixed-size"
        );
        assert!(
            std::mem::size_of::<ScannedTypedPublicKey>() <= 128,
            "ScannedTypedPublicKey must stay small and fixed-size"
        );
        assert!(
            std::mem::size_of::<ScannedKeylessRow>() <= 512,
            "ScannedKeylessRow must stay small and fixed-size"
        );

        let mut stmt = conn
            .prepare_cached(
                "SELECT address_index, length(script), \
                 CASE WHEN length(script) <= ?2 THEN script END AS script, \
                 length(public_key), \
                 CASE WHEN length(public_key) <= ?2 THEN public_key END AS public_key, \
                 key_type, used, reserved_at FROM core_address_pool \
                 WHERE wallet_id = ?1 ORDER BY address_index",
            )
            .unwrap();
        let mut rows = stmt.query(params![&w[..], blob_size_limit]).unwrap();
        let mut scanned = Vec::new();
        while let Some(row) = rows.next().unwrap() {
            scanned.push(scan_platform_node_row(row, Network::Testnet));
        }
        assert_eq!(scanned.len(), 7);

        // Row 0: 256 KiB unreadable keyless script reduces to unit error variant;
        // no Vec<u8> is stored on the scanned keyless row.
        assert!(matches!(
            &scanned[0],
            ScannedPlatformNodeRow::Keyless(row)
                if matches!(
                    row.script,
                    ScannedScript::Decoded(Err(AddressError::UnrecognizedScript))
                )
        ));

        // Row 1: valid keyless P2PKH script decodes directly to its Address.
        assert!(matches!(
            &scanned[1],
            ScannedPlatformNodeRow::Keyless(row)
                if matches!(&row.script, ScannedScript::Decoded(Ok(addr)) if *addr == valid_address)
        ));

        // Row 2: TEXT script preserves rusqlite InvalidColumnType naming `script`.
        assert!(matches!(
            &scanned[2],
            ScannedPlatformNodeRow::Keyless(row)
                if matches!(
                    &row.script,
                    ScannedScript::Sqlite(rusqlite::Error::InvalidColumnType(
                        2,
                        col,
                        rusqlite::types::Type::Text,
                    )) if col == "script"
                )
        ));

        // Row 3: script above blob cap is recorded as Oversize without reading column 2.
        assert!(matches!(
            &scanned[3],
            ScannedPlatformNodeRow::Keyless(row)
                if matches!(
                    row.script,
                    ScannedScript::Oversize { len_bytes }
                        if len_bytes == blob::BLOB_SIZE_LIMIT_BYTES + 1
                )
        ));

        // Row 4: 256 KiB unreadable typed script reduces to unit error variant
        // and carries the 32-byte EdDSA key inline.
        assert!(matches!(
            &scanned[4],
            ScannedPlatformNodeRow::Typed(row)
                if matches!(
                    row.script,
                    ScannedScript::Decoded(Err(AddressError::UnrecognizedScript))
                ) && matches!(
                    &row.public_key,
                    ScannedTypedPublicKey::EdDSA(bytes) if *bytes == [0x44; 32]
                )
        ));

        // Row 5: oversize public_key is recorded as Oversize without reading column 4.
        assert!(matches!(
            &scanned[5],
            ScannedPlatformNodeRow::Typed(row)
                if matches!(
                    row.public_key,
                    ScannedTypedPublicKey::Oversize { len_bytes }
                        if len_bytes == blob::BLOB_SIZE_LIMIT_BYTES + 1
                )
        ));

        // Row 6: width-matched TEXT public_key preserves InvalidColumnType naming `public_key`.
        assert!(matches!(
            &scanned[6],
            ScannedPlatformNodeRow::Typed(row)
                if matches!(
                    &row.public_key,
                    ScannedTypedPublicKey::Sqlite(rusqlite::Error::InvalidColumnType(
                        4,
                        col,
                        rusqlite::types::Type::Text,
                    )) if col == "public_key"
                )
        ));

        // SQL NULL length(script) surfaces directly as a SQLite InvalidColumnType error.
        let mut null_stmt = conn
            .prepare_cached(
                "SELECT 0, NULL AS \"length(script)\", NULL AS script, NULL, NULL, NULL, 0, NULL",
            )
            .unwrap();
        let mut null_rows = null_stmt.query([]).unwrap();
        let null_row = scan_platform_node_row(null_rows.next().unwrap().unwrap(), Network::Testnet);
        assert!(matches!(
            null_row,
            ScannedPlatformNodeRow::Keyless(row)
                if matches!(
                    row.script,
                    ScannedScript::Sqlite(rusqlite::Error::InvalidColumnType(
                        1,
                        _,
                        rusqlite::types::Type::Null,
                    ))
                )
        ));
    }

    #[test]
    fn should_preserve_existing_key_and_usage_when_restoring_keyless_platform_node_rows() {
        let conn = migrated_conn();
        let wallet =
            Wallet::new_random(Network::Testnet, WalletAccountCreationOptions::Default).unwrap();
        let mut info = ManagedWalletInfo::from_wallet(&wallet, 0);
        conn.execute(
            "INSERT INTO wallets (wallet_id, network, birth_height) VALUES (?1, 'testnet', 0)",
            params![wallet.wallet_id.as_slice()],
        )
        .unwrap();

        let addr0 = Address::new(
            Network::Testnet,
            Payload::PubkeyHash(PubkeyHash::from_byte_array([0x11; 20])),
        );
        let addr1 = Address::new(
            Network::Testnet,
            Payload::PubkeyHash(PubkeyHash::from_byte_array([0x22; 20])),
        );
        let key0 = [0xAAu8; 32];

        // Pre-populate slot 0 with a typed EdDSA entry before restoring keyless rows.
        let platform_pool = info
            .accounts
            .provider_platform_keys
            .as_mut()
            .expect("managed platform-node account")
            .managed_account_type_mut()
            .address_pools_mut()
            .into_iter()
            .find(|pool| pool.pool_type() == AddressPoolType::AbsentHardened)
            .expect("AbsentHardened pool");
        restore_platform_node_entry(
            platform_pool,
            Network::Testnet,
            0,
            addr0.clone(),
            Some(key0),
            AddressState::Available,
        )
        .expect("pre-populate typed slot 0");

        let label = accounts::account_type_db_label(&AccountType::ProviderPlatformKeys);
        for (index, address, reserved_at) in [(0i64, &addr0, 777i64), (1i64, &addr1, 888i64)] {
            conn.execute(
                "INSERT INTO core_address_pool \
                    (wallet_id, account_type, account_index, key_class, pool_type, \
                     address_index, script, public_key, key_type, used, reserved_at) \
                 VALUES (?1, ?2, 0, 0, 3, ?3, ?4, NULL, NULL, 0, ?5)",
                params![
                    wallet.wallet_id.as_slice(),
                    label,
                    index,
                    address.script_pubkey().as_bytes(),
                    reserved_at,
                ],
            )
            .unwrap();
        }

        let ctx = LoadCtx::strict();
        restore_pools(&conn, &wallet.wallet_id, &wallet, &mut info, &ctx).unwrap();

        let mut expected_path0 =
            AccountType::ProviderPlatformKeys.derivation_path(Network::Testnet);
        expected_path0.push(ChildNumber::Hardened(ChildIndex::ZERO));
        let mut expected_path1 =
            AccountType::ProviderPlatformKeys.derivation_path(Network::Testnet);
        expected_path1.push(ChildNumber::Hardened(ChildIndex::new(1).unwrap()));

        {
            let pool = info
                .accounts
                .provider_platform_keys
                .as_ref()
                .unwrap()
                .managed_account_type()
                .address_pools()
                .into_iter()
                .find(|pool| pool.pool_type() == AddressPoolType::AbsentHardened)
                .unwrap();
            let entry0 = &pool.addresses()[&0];
            assert_eq!(entry0.address, addr0);
            assert_eq!(entry0.public_key, Some(PublicKeyType::EdDSA(key0.to_vec())));
            assert_eq!(entry0.path, expected_path0);
            assert_eq!(entry0.state, AddressState::Reserved { at: 777 });

            let entry1 = &pool.addresses()[&1];
            assert_eq!(entry1.address, addr1);
            assert_eq!(entry1.public_key, None);
            assert_eq!(entry1.path, expected_path1);
            assert_eq!(entry1.state, AddressState::Reserved { at: 888 });
        }

        // Chain-derived usage on slot 0 must survive a repeated keyless restore.
        {
            let pool = info
                .accounts
                .provider_platform_keys
                .as_mut()
                .unwrap()
                .managed_account_type_mut()
                .address_pools_mut()
                .into_iter()
                .find(|pool| pool.pool_type() == AddressPoolType::AbsentHardened)
                .unwrap();
            assert!(pool.mark_used(&addr0));
        }
        restore_pools(&conn, &wallet.wallet_id, &wallet, &mut info, &ctx).unwrap();

        let pool = info
            .accounts
            .provider_platform_keys
            .as_ref()
            .unwrap()
            .managed_account_type()
            .address_pools()
            .into_iter()
            .find(|pool| pool.pool_type() == AddressPoolType::AbsentHardened)
            .unwrap();
        assert_eq!(pool.addresses()[&0].state, AddressState::Used);
        assert_eq!(
            pool.addresses()[&0].public_key,
            Some(PublicKeyType::EdDSA(key0.to_vec()))
        );
    }

    #[test]
    #[tracing_test::traced_test]
    fn should_reject_invalid_hardened_child_index_on_keyless_platform_node_row() {
        const INVALID_INDEX: u32 = 1 << 31;
        let conn = migrated_conn();
        let wallet =
            Wallet::new_random(Network::Testnet, WalletAccountCreationOptions::Default).unwrap();
        let mut info = ManagedWalletInfo::from_wallet(&wallet, 0);
        conn.execute(
            "INSERT INTO wallets (wallet_id, network, birth_height) VALUES (?1, 'testnet', 0)",
            params![wallet.wallet_id.as_slice()],
        )
        .unwrap();

        let addr = Address::new(
            Network::Testnet,
            Payload::PubkeyHash(PubkeyHash::from_byte_array([0x33; 20])),
        );
        let label = accounts::account_type_db_label(&AccountType::ProviderPlatformKeys);
        conn.execute(
            "INSERT INTO core_address_pool \
                (wallet_id, account_type, account_index, key_class, pool_type, \
                 address_index, script, public_key, key_type, used) \
             VALUES (?1, ?2, 0, 0, 3, ?3, ?4, NULL, NULL, 0)",
            params![
                wallet.wallet_id.as_slice(),
                label,
                i64::from(INVALID_INDEX),
                addr.script_pubkey().as_bytes(),
            ],
        )
        .unwrap();

        let err = restore_pools(
            &conn,
            &wallet.wallet_id,
            &wallet,
            &mut info,
            &LoadCtx::strict(),
        )
        .expect_err("invalid hardened index on keyless platform-node row must fail");
        assert!(
            matches!(
                err,
                WalletStorageError::AccountRecordInvalid {
                    e: KeyWalletError::Bip32(_)
                }
            ),
            "unexpected error: {err:?}"
        );
        for coordinate in [
            hex::encode(wallet.wallet_id),
            "account_type=ProviderPlatformKeys".to_string(),
            "pool_type=AbsentHardened".to_string(),
            format!("address_index={INVALID_INDEX}"),
            "provider platform pool row refused".to_string(),
        ] {
            assert!(
                logs_contain(&coordinate),
                "missing coordinate in log: {coordinate}"
            );
        }
    }

    #[test]
    #[tracing_test::traced_test]
    fn should_report_invalid_child_number_before_duplicate_address_on_keyless_platform_node_row() {
        const INVALID_INDEX: u32 = 1 << 31;
        let conn = migrated_conn();
        let wallet =
            Wallet::new_random(Network::Testnet, WalletAccountCreationOptions::Default).unwrap();
        let mut info = ManagedWalletInfo::from_wallet(&wallet, 0);
        conn.execute(
            "INSERT INTO wallets (wallet_id, network, birth_height) VALUES (?1, 'testnet', 0)",
            params![wallet.wallet_id.as_slice()],
        )
        .unwrap();

        let addr = Address::new(
            Network::Testnet,
            Payload::PubkeyHash(PubkeyHash::from_byte_array([0x34; 20])),
        );
        let label = accounts::account_type_db_label(&AccountType::ProviderPlatformKeys);
        for index in [0i64, i64::from(INVALID_INDEX)] {
            conn.execute(
                "INSERT INTO core_address_pool \
                    (wallet_id, account_type, account_index, key_class, pool_type, \
                     address_index, script, public_key, key_type, used) \
                 VALUES (?1, ?2, 0, 0, 3, ?3, ?4, NULL, NULL, 0)",
                params![
                    wallet.wallet_id.as_slice(),
                    label,
                    index,
                    addr.script_pubkey().as_bytes(),
                ],
            )
            .unwrap();
        }

        let err = restore_pools(
            &conn,
            &wallet.wallet_id,
            &wallet,
            &mut info,
            &LoadCtx::strict(),
        )
        .expect_err("out-of-range keyless platform-node row with duplicate address must fail");
        assert!(
            matches!(
                err,
                WalletStorageError::AccountRecordInvalid {
                    e: KeyWalletError::Bip32(key_wallet::bip32::Error::InvalidChildNumber(
                        INVALID_INDEX
                    ))
                }
            ),
            "expected InvalidChildNumber before duplicate BlobDecode, got {err:?}"
        );
        for coordinate in [
            hex::encode(wallet.wallet_id),
            "account_type=ProviderPlatformKeys".to_string(),
            "pool_type=AbsentHardened".to_string(),
            format!("address_index={INVALID_INDEX}"),
            "provider platform pool row refused".to_string(),
        ] {
            assert!(
                logs_contain(&coordinate),
                "missing coordinate in log: {coordinate}"
            );
        }
    }
}
