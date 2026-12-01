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

use rusqlite::{params, Connection, Transaction};

use platform_wallet::changeset::AccountAddressPoolEntry;
use platform_wallet::wallet::platform_wallet::WalletId;

use key_wallet::account::AccountType;
use key_wallet::managed_account::address_pool::{AddressPoolType, PublicKeyType};

use crate::sqlite::error::WalletStorageError;
use crate::sqlite::load_ctx::{LoadCtx, LoadSite};
use crate::sqlite::schema::accounts;
use crate::sqlite::schema::blob;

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

/// [`TYPED_POOL_CONFLICT_SQL`] for an asset-lock funding account: only a row
/// that stores the same address (`?11`) conflicts. A stored address that is
/// not the incoming one is a damaged row the load replaced by the account's
/// derivation (`restore_asset_lock_funding_pools`), and the snapshot repairs
/// it, key and address together. Funding keys derive from the account xpub,
/// so the snapshot's are the authoritative ones.
const FUNDING_POOL_CONFLICT_SQL: &str = "SELECT EXISTS( \
        SELECT 1 FROM core_address_pool \
        WHERE wallet_id = ?1 AND account_type = ?2 AND account_index = ?3 \
          AND key_class = ?4 AND user_identity_id = ?5 AND friend_identity_id = ?6 \
          AND pool_type = ?7 AND address_index = ?8 \
          AND key_type IS NOT NULL AND public_key IS NOT NULL \
          AND (?10 IS NULL OR public_key <> ?9 OR key_type <> ?10) \
          AND script = ?11 \
    )";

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
    let mut funding_conflict_stmt = tx.prepare_cached(FUNDING_POOL_CONFLICT_SQL)?;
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
            let conflicts = if is_asset_lock_funding_account(&entry.account_type) {
                funding_conflict_stmt.query_row(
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
                        script_pubkey.as_bytes(),
                    ],
                    |row| row.get::<_, bool>(0),
                )?
            } else {
                conflict_stmt.query_row(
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
                )?
            };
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
/// pools [`restore_asset_lock_funding_pools`](crate::sqlite::rehydrate) brings
/// back from their stored rows.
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

/// One stored funding-address row: `(address_index, script, public_key, used)`,
/// the public key only when an ECDSA key of the right width is stored. The
/// index is the stored value as is: the column has no range constraint, and
/// one no account can derive is the loader's to tolerate or refuse
/// (`restore_asset_lock_funding_pools`), not a reason to fail this read.
pub type FundingPoolRow = (i64, Vec<u8>, Option<Vec<u8>>, bool);

/// Load every stored row of one funding account's pool, ordered by index,
/// whether or not it carries key material.
///
/// Older writers stored the addresses sync derived without a public key, and
/// those rows still say how far the pool reached and which indices were
/// used; the restore takes the key from the account xpub where it can.
pub fn load_funding_pool_rows(
    conn: &Connection,
    wallet_id: &WalletId,
    account_type: &AccountType,
    pool_type: AddressPoolType,
) -> Result<Vec<FundingPoolRow>, WalletStorageError> {
    let account_index = i64::from(accounts::account_index(account_type));
    let key_class = i64::from(accounts::account_key_class(account_type));
    let (user_identity_id, friend_identity_id) = accounts::account_dashpay_ids(account_type);
    let account_type = accounts::account_type_db_label(account_type);
    let mut stmt = conn.prepare(
        "SELECT address_index, length(script), script, key_type, length(public_key), \
                public_key, used FROM core_address_pool \
         WHERE wallet_id = ?1 AND account_type = ?2 AND pool_type = ?3 \
           AND account_index = ?4 AND key_class = ?5 \
           AND user_identity_id = ?6 AND friend_identity_id = ?7 \
         ORDER BY address_index",
    )?;
    let mut rows = stmt.query(params![
        wallet_id.as_slice(),
        account_type,
        pool_type_to_i64(pool_type),
        account_index,
        key_class,
        user_identity_id.as_slice(),
        friend_identity_id.as_slice(),
    ])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        let address_index = row.get::<_, i64>(0)?;
        blob::check_size(row.get::<_, i64>(1)?)?;
        let script = row.get::<_, Vec<u8>>(2)?;
        let ecdsa_key = row.get::<_, Option<i64>>(3)? == Some(KEY_TYPE_ECDSA)
            && row.get::<_, Option<i64>>(4)? == Some(ECDSA_PUBLIC_KEY_LEN as i64);
        let public_key = if ecdsa_key {
            row.get::<_, Option<Vec<u8>>>(5)?
        } else {
            None
        };
        out.push((address_index, script, public_key, row.get(6)?));
    }
    Ok(out)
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

// TODO(#4188): `reserved_at` is persisted but deliberately not consumed here;
// restoring it requires widening `provider_accounts::insert_platform_node_pool_entry`.
/// One restored typed-pool row: `(address_index, script_bytes, public_key, used)`.
pub type TypedPoolEntry = (u32, Vec<u8>, PublicKeyType, bool);

/// Load typed public-key rows for one account pool, ordered by address index.
///
/// These rows carry pre-derived hardened-only batches, such as platform-node
/// EdDSA keys, that cannot be regenerated from a watch-only account xpub.
/// Invalid key discriminants, missing keys, and wrong key widths are errors.
pub fn load_typed_pool_entries(
    conn: &Connection,
    wallet_id: &WalletId,
    account_type: &key_wallet::account::AccountType,
    pool_type: AddressPoolType,
) -> Result<Vec<TypedPoolEntry>, WalletStorageError> {
    // The writer's account discriminators beside the label: accounts of one
    // type are told apart by them (one bound top-up account per registration
    // index), so a pool loads only its own account's rows.
    let account_index = i64::from(accounts::account_index(account_type));
    let key_class = i64::from(accounts::account_key_class(account_type));
    let (user_identity_id, friend_identity_id) = accounts::account_dashpay_ids(account_type);
    let account_type = accounts::account_type_db_label(account_type);
    let pool_type = pool_type_to_i64(pool_type);
    let (max_script_len, max_public_key_len): (Option<i64>, Option<i64>) = conn.query_row(
        "SELECT MAX(length(script)), MAX(length(public_key)) FROM core_address_pool \
         WHERE wallet_id = ?1 AND account_type = ?2 AND pool_type = ?3 \
           AND account_index = ?4 AND key_class = ?5 \
           AND user_identity_id = ?6 AND friend_identity_id = ?7 \
           AND (public_key IS NOT NULL OR key_type IS NOT NULL)",
        params![
            wallet_id.as_slice(),
            account_type,
            pool_type,
            account_index,
            key_class,
            user_identity_id.as_slice(),
            friend_identity_id.as_slice(),
        ],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    if let Some(len) = max_script_len {
        blob::check_size(len)?;
    }
    if let Some(len) = max_public_key_len {
        blob::check_size(len)?;
    }

    let mut stmt = conn.prepare(
        "SELECT address_index, length(script), script, length(public_key), public_key, \
                key_type, used FROM core_address_pool \
         WHERE wallet_id = ?1 AND account_type = ?2 AND pool_type = ?3 \
           AND account_index = ?4 AND key_class = ?5 \
           AND user_identity_id = ?6 AND friend_identity_id = ?7 \
           AND (public_key IS NOT NULL OR key_type IS NOT NULL) \
         ORDER BY address_index",
    )?;
    let mut rows = stmt.query(params![
        wallet_id.as_slice(),
        account_type,
        pool_type,
        account_index,
        key_class,
        user_identity_id.as_slice(),
        friend_identity_id.as_slice(),
    ])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        let address_index = crate::sqlite::util::safe_cast::i64_to_u32(
            "core_address_pool.address_index",
            row.get::<_, i64>(0)?,
        )?;
        blob::check_size(row.get::<_, i64>(1)?)?;
        let script = row.get::<_, Vec<u8>>(2)?;
        let public_key_len = row.get::<_, Option<i64>>(3)?;
        let key_type = row.get::<_, Option<i64>>(5)?;
        let (public_key_len, key_type) = match (public_key_len, key_type) {
            (Some(public_key_len), Some(key_type)) => (public_key_len, key_type),
            _ => {
                return Err(WalletStorageError::blob_decode(
                    "core_address_pool.public_key and key_type nullability differ",
                ));
            }
        };
        let expected_key_len = match key_type {
            KEY_TYPE_ECDSA => ECDSA_PUBLIC_KEY_LEN,
            KEY_TYPE_EDDSA => EDDSA_PUBLIC_KEY_LEN,
            KEY_TYPE_BLS => BLS_PUBLIC_KEY_LEN,
            _ => {
                return Err(WalletStorageError::blob_decode(
                    "core_address_pool.key_type is outside 0..=2",
                ));
            }
        };
        blob::check_fixed_width(
            public_key_len,
            expected_key_len,
            "core_address_pool.public_key has the wrong length for key_type",
        )?;
        let Some(public_key) = row.get::<_, Option<Vec<u8>>>(4)? else {
            return Err(WalletStorageError::blob_decode(
                "core_address_pool.public_key is NULL for a typed row",
            ));
        };
        let public_key = match key_type {
            KEY_TYPE_ECDSA => PublicKeyType::ECDSA(public_key),
            KEY_TYPE_EDDSA => PublicKeyType::EdDSA(public_key),
            KEY_TYPE_BLS => PublicKeyType::BLS(public_key),
            _ => {
                return Err(WalletStorageError::blob_decode(
                    "core_address_pool.key_type is outside 0..=2",
                ));
            }
        };
        out.push((address_index, script, public_key, row.get(6)?));
    }
    Ok(out)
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
    // Order by script then the pool PK so the first row per script is the
    // tie-break winner; a `HashSet` on script drops the trailing duplicates.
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
        if !seen.insert(raw_script.clone()) {
            continue;
        }
        let address = match blob::decode_script_to_address(raw_script, network) {
            Ok(address) => address,
            Err(error) => {
                ctx.tolerate(LoadSite::UndecodableAddressScript, error)?;
                continue;
            }
        };
        let account_index =
            crate::sqlite::util::safe_cast::i64_to_u32("core_address_pool.account_index", index)?;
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
