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

use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use key_wallet::account::{derivation::AccountDerivation, AccountType};
use key_wallet::bip32::{self, ChildIndex};
use key_wallet::managed_account::transaction_record::TransactionRecord;
use key_wallet::transaction_checking::DerivedAddressInfo;
use key_wallet::AddressInfo;
use rusqlite::{params, CachedStatement, Connection, OptionalExtension, Transaction};

use platform_wallet::changeset::{
    asset_lock_credit_outputs, merge_credit_key_state, AccountAddressPoolEntry, CoreChangeSet,
};
use platform_wallet::wallet::platform_wallet::WalletId;

use key_wallet::managed_account::address_pool::{
    AddressPool, AddressPoolType, AddressState, KeySource, PublicKeyType,
};

use crate::sqlite::error::WalletStorageError;
use crate::sqlite::load_ctx::{contact_log_id, LoadCtx, LoadSite, SiteCoords};
use crate::sqlite::rehydrate::MAX_REHYDRATION_DERIVATION_INDEX;
use crate::sqlite::schema::accounts::{self, STANDARD_BIP32_LABEL, STANDARD_BIP44_LABEL};
use crate::sqlite::schema::blob;
use crate::sqlite::util::safe_cast::{i64_to_u32, i64_to_u64, u64_to_i64};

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

// Authoritative Used flips advance an existing Available or Reserved row
// monotonically without inserting missing rows or mutating stored key
// material. Full coordinates, script, and compatible key material must match.
const MARK_POOL_ROW_USED_SQL: &str = "UPDATE core_address_pool \
     SET used = 1, \
         reserved_at = NULL \
     WHERE wallet_id = ?1 AND account_type = ?2 AND account_index = ?3 \
       AND key_class = ?4 AND user_identity_id = ?5 AND friend_identity_id = ?6 \
       AND pool_type = ?7 AND address_index = ?8 \
       AND script = ?9 \
       AND ((public_key IS NULL AND key_type IS NULL) \
            OR (public_key IS NOT NULL AND key_type IS NOT NULL \
                AND ((?10 IS NULL AND ?11 IS NULL) \
                     OR (public_key = ?10 AND key_type = ?11)))) \
       AND (used = 0 OR reserved_at IS NOT NULL)";

const PROBE_POOL_ROW_SQL: &str = "SELECT script, public_key, key_type, used, reserved_at \
     FROM core_address_pool \
     WHERE wallet_id = ?1 AND account_type = ?2 AND account_index = ?3 \
       AND key_class = ?4 AND user_identity_id = ?5 AND friend_identity_id = ?6 \
       AND pool_type = ?7 AND address_index = ?8";

const EVIDENCE_STATE_AVAILABLE: i64 = 0;
const EVIDENCE_STATE_RESERVED: i64 = 1;
const EVIDENCE_STATE_USED: i64 = 2;

// Monotonic state precedence: Used (2) beats Reserved (1) beats Available (0).
// Between two Reserved observations the later `reserved_at` wins (`0` never
// beats a non-zero timestamp). Stored account/pool coordinates and non-null
// public key stand on conflict; a script-only row adopts incoming key material.
// The conflict update runs only when coordinates and key material are compatible
// and at least one column advances, so repeat or stale observations report zero
// changes.
const UPSERT_EVIDENCE_SQL: &str = "INSERT INTO core_credit_key_evidence \
        (wallet_id, script_pubkey, account_type, account_index, key_class, \
         user_identity_id, friend_identity_id, pool_type, address_index, \
         public_key, key_type, state, reserved_at) \
     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13) \
     ON CONFLICT(wallet_id, script_pubkey) DO UPDATE SET \
        public_key = COALESCE(core_credit_key_evidence.public_key, excluded.public_key), \
        key_type = CASE \
            WHEN core_credit_key_evidence.public_key IS NOT NULL \
            THEN core_credit_key_evidence.key_type \
            ELSE excluded.key_type \
        END, \
        state = MAX(core_credit_key_evidence.state, excluded.state), \
        reserved_at = CASE \
            WHEN MAX(core_credit_key_evidence.state, excluded.state) = 2 THEN NULL \
            WHEN core_credit_key_evidence.state = 1 AND excluded.state = 1 \
                THEN MAX(core_credit_key_evidence.reserved_at, excluded.reserved_at) \
            WHEN core_credit_key_evidence.state = 1 THEN core_credit_key_evidence.reserved_at \
            WHEN excluded.state = 1 THEN excluded.reserved_at \
            ELSE NULL \
        END \
     WHERE core_credit_key_evidence.account_type = excluded.account_type \
       AND core_credit_key_evidence.account_index = excluded.account_index \
       AND core_credit_key_evidence.key_class = excluded.key_class \
       AND core_credit_key_evidence.user_identity_id = excluded.user_identity_id \
       AND core_credit_key_evidence.friend_identity_id = excluded.friend_identity_id \
       AND core_credit_key_evidence.pool_type = excluded.pool_type \
       AND core_credit_key_evidence.address_index = excluded.address_index \
       AND ((core_credit_key_evidence.public_key IS NULL \
             AND core_credit_key_evidence.key_type IS NULL) \
            OR (core_credit_key_evidence.public_key IS NOT NULL \
                AND core_credit_key_evidence.key_type IS NOT NULL \
                AND ((excluded.public_key IS NULL AND excluded.key_type IS NULL) \
                     OR (core_credit_key_evidence.public_key = excluded.public_key \
                         AND core_credit_key_evidence.key_type = excluded.key_type)))) \
       AND ((core_credit_key_evidence.public_key IS NULL AND excluded.public_key IS NOT NULL) \
            OR excluded.state > core_credit_key_evidence.state \
            OR (core_credit_key_evidence.state = 1 AND excluded.state = 1 \
                AND excluded.reserved_at > core_credit_key_evidence.reserved_at))";

const UPGRADE_EVIDENCE_USED_SQL: &str = "UPDATE core_credit_key_evidence \
     SET state = 2, reserved_at = NULL \
     WHERE wallet_id = ?1 AND script_pubkey = ?2 \
       AND account_type = ?3 AND account_index = ?4 \
       AND key_class = ?5 AND user_identity_id = ?6 AND friend_identity_id = ?7 \
       AND pool_type = ?8 AND address_index = ?9 \
       AND ((public_key IS NULL AND key_type IS NULL) \
            OR (public_key IS NOT NULL AND key_type IS NOT NULL \
                AND ((?10 IS NULL AND ?11 IS NULL) \
                     OR (public_key = ?10 AND key_type = ?11)))) \
       AND state < 2";

const UPGRADE_EVIDENCE_RESERVED_SQL: &str = "UPDATE core_credit_key_evidence \
     SET state = 1, \
         reserved_at = CASE \
             WHEN state = 1 THEN MAX(reserved_at, ?12) \
             ELSE ?12 \
         END \
     WHERE wallet_id = ?1 AND script_pubkey = ?2 \
       AND account_type = ?3 AND account_index = ?4 \
       AND key_class = ?5 AND user_identity_id = ?6 AND friend_identity_id = ?7 \
       AND pool_type = ?8 AND address_index = ?9 \
       AND ((public_key IS NULL AND key_type IS NULL) \
            OR (public_key IS NOT NULL AND key_type IS NOT NULL \
                AND ((?10 IS NULL AND ?11 IS NULL) \
                     OR (public_key = ?10 AND key_type = ?11)))) \
       AND (state = 0 OR (state = 1 AND reserved_at < ?12))";

const TYPED_POOL_CONFLICT_SQL: &str = "SELECT EXISTS( \
        SELECT 1 FROM core_address_pool \
        WHERE wallet_id = ?1 AND account_type = ?2 AND account_index = ?3 \
          AND key_class = ?4 AND user_identity_id = ?5 AND friend_identity_id = ?6 \
          AND pool_type = ?7 AND address_index = ?8 \
          AND key_type IS NOT NULL AND public_key IS NOT NULL \
          AND (?10 IS NULL OR public_key <> ?9 OR key_type <> ?10) \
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
            let (public_key, key_type) = encode_optional_public_key(
                info.public_key.as_ref(),
                "core_address_pool.public_key has the wrong length for key_type",
            )?;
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
                .map(|at| u64_to_i64("core_address_pool.reserved_at", at))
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

fn encode_optional_public_key<'a>(
    public_key: Option<&'a PublicKeyType>,
    width_label: &'static str,
) -> Result<(Option<&'a [u8]>, Option<i64>), WalletStorageError> {
    let key_type = public_key.map(key_type_to_i64);
    let (bytes, expected_len): (Option<&[u8]>, Option<usize>) = match public_key {
        None => (None, None),
        Some(PublicKeyType::ECDSA(b)) => (Some(b.as_slice()), Some(ECDSA_PUBLIC_KEY_LEN)),
        Some(PublicKeyType::EdDSA(b)) => (Some(b.as_slice()), Some(EDDSA_PUBLIC_KEY_LEN)),
        Some(PublicKeyType::BLS(b)) => (Some(b.as_slice()), Some(BLS_PUBLIC_KEY_LEN)),
    };
    if let (Some(bytes), Some(expected_len)) = (bytes, expected_len) {
        blob::check_fixed_width(
            i64::try_from(bytes.len()).unwrap_or(i64::MAX),
            expected_len,
            width_label,
        )?;
    }
    Ok((bytes, key_type))
}

/// Whether `account_type` is excluded from Core credit-key ownership evidence:
/// contact watch-only chains (`dashpay_external`) and `PlatformPayment` pools
/// sit outside the wallet's Core credit-ownership domain.
fn is_credit_evidence_account_excluded(account_type: &AccountType) -> bool {
    account_type.is_contact_owned() || matches!(account_type, AccountType::PlatformPayment { .. })
}

fn validate_evidence_state(state: AddressState) -> Result<(), WalletStorageError> {
    if let AddressState::Reserved { at } = state {
        u64_to_i64("core_credit_key_evidence.reserved_at", at)?;
    }
    Ok(())
}

fn encode_evidence_state(state: AddressState) -> Result<(i64, Option<i64>), WalletStorageError> {
    match state {
        AddressState::Available => Ok((EVIDENCE_STATE_AVAILABLE, None)),
        AddressState::Reserved { at } => Ok((
            EVIDENCE_STATE_RESERVED,
            Some(u64_to_i64("core_credit_key_evidence.reserved_at", at)?),
        )),
        AddressState::Used => Ok((EVIDENCE_STATE_USED, None)),
    }
}

struct PoolCoords {
    account_type: &'static str,
    account_index: i64,
    key_class: i64,
    user_identity_id: [u8; 32],
    friend_identity_id: [u8; 32],
    pool_type: i64,
}

impl PoolCoords {
    fn from_parts(account_type: &AccountType, pool_type: AddressPoolType) -> Self {
        let (user_identity_id, friend_identity_id) = accounts::account_dashpay_ids(account_type);
        Self {
            account_type: accounts::account_type_db_label(account_type),
            account_index: i64::from(accounts::account_index(account_type)),
            key_class: i64::from(accounts::account_key_class(account_type)),
            user_identity_id,
            friend_identity_id,
            pool_type: pool_type_to_i64(pool_type),
        }
    }
}

struct StoredPoolRow {
    script: Vec<u8>,
    public_key: Option<Vec<u8>>,
    key_type: Option<i64>,
    used: bool,
    reserved_at: Option<i64>,
}

#[derive(Clone, Copy)]
enum PoolRowProbe {
    Absent,
    Compatible(AddressState),
    Conflict,
}

fn probe_pool_row(
    stmt: &mut CachedStatement<'_>,
    wallet_id: &WalletId,
    coords: &PoolCoords,
    address_index: u32,
    script: &[u8],
    encoded_key: (Option<&[u8]>, Option<i64>),
) -> Result<PoolRowProbe, WalletStorageError> {
    let existing = stmt
        .query_row(
            params![
                wallet_id.as_slice(),
                coords.account_type,
                coords.account_index,
                coords.key_class,
                coords.user_identity_id.as_slice(),
                coords.friend_identity_id.as_slice(),
                coords.pool_type,
                i64::from(address_index),
            ],
            |row| {
                Ok(StoredPoolRow {
                    script: row.get(0)?,
                    public_key: row.get(1)?,
                    key_type: row.get(2)?,
                    used: row.get(3)?,
                    reserved_at: row.get(4)?,
                })
            },
        )
        .optional()?;
    let Some(existing) = existing else {
        return Ok(PoolRowProbe::Absent);
    };
    if existing.script.as_slice() != script {
        return Ok(PoolRowProbe::Conflict);
    }
    let keys_ok = match (
        existing.public_key.as_deref(),
        existing.key_type,
        encoded_key.0,
        encoded_key.1,
    ) {
        (None, None, _, _) => true,
        (Some(_), Some(_), None, None) => true,
        (Some(p_pk), Some(p_kt), Some(c_pk), Some(c_kt)) => p_pk == c_pk && p_kt == c_kt,
        _ => false,
    };
    if !keys_ok {
        return Ok(PoolRowProbe::Conflict);
    }
    let pool_state = if existing.used {
        AddressState::Used
    } else if let Some(at) = existing.reserved_at {
        AddressState::Reserved {
            at: i64_to_u64("core_address_pool.reserved_at", at)?,
        }
    } else {
        AddressState::Available
    };
    Ok(PoolRowProbe::Compatible(pool_state))
}

fn evidence_adds_pool_state(probe: PoolRowProbe, evidence_state: AddressState) -> bool {
    match probe {
        PoolRowProbe::Absent => true,
        PoolRowProbe::Compatible(pool_state) => {
            merge_credit_key_state(pool_state, evidence_state) != pool_state
        }
        PoolRowProbe::Conflict => false,
    }
}

fn keys_compatible(stored: Option<&PublicKeyType>, incoming: Option<&PublicKeyType>) -> bool {
    match (stored, incoming) {
        (None, _) | (Some(_), None) => true,
        (Some(a), Some(b)) => a == b,
    }
}

type StagedEvidenceKey = (
    Vec<u8>,
    AccountType,
    AddressPoolType,
    u32,
    Option<(i64, Vec<u8>)>,
);

struct EvidenceRow {
    script: Vec<u8>,
    account_type: AccountType,
    pool_type: AddressPoolType,
    address_index: u32,
    public_key: Option<PublicKeyType>,
    state: AddressState,
    pool_probe: PoolRowProbe,
}

impl EvidenceRow {
    fn from_derived(entry: &DerivedAddressInfo, script: Vec<u8>) -> Self {
        Self {
            script,
            account_type: entry.account_type,
            pool_type: entry.pool_type,
            address_index: entry.info.index,
            public_key: entry.info.public_key.clone(),
            state: entry.info.state,
            pool_probe: PoolRowProbe::Absent,
        }
    }
}

fn stage_evidence_candidate(
    probe_stmt: &mut CachedStatement<'_>,
    wallet_id: &WalletId,
    staged: &mut Vec<EvidenceRow>,
    staged_index: &mut HashMap<StagedEvidenceKey, usize>,
    mut candidate: EvidenceRow,
    allow_new: bool,
) -> Result<(), WalletStorageError> {
    let coords = PoolCoords::from_parts(&candidate.account_type, candidate.pool_type);
    if candidate.script.is_empty() {
        return Err(WalletStorageError::EmptyPoolAddressScript {
            account_type: coords.account_type,
            address_index: candidate.address_index,
        });
    }
    validate_evidence_state(candidate.state)?;
    let encoded_key = encode_optional_public_key(
        candidate.public_key.as_ref(),
        "core_credit_key_evidence.public_key has the wrong length for key_type",
    )?;
    let key: StagedEvidenceKey = (
        candidate.script.clone(),
        candidate.account_type,
        candidate.pool_type,
        candidate.address_index,
        encoded_key
            .1
            .zip(encoded_key.0)
            .map(|(kt, pk)| (kt, pk.to_vec())),
    );
    if let Some(&pos) = staged_index.get(&key) {
        let existing = &mut staged[pos];
        existing.state = merge_credit_key_state(existing.state, candidate.state);
        return Ok(());
    }
    if !allow_new {
        return Ok(());
    }
    let probe = probe_pool_row(
        probe_stmt,
        wallet_id,
        &coords,
        candidate.address_index,
        &candidate.script,
        encoded_key,
    )?;
    if matches!(probe, PoolRowProbe::Conflict) {
        tracing::warn!(
            account_type = coords.account_type,
            address_index = candidate.address_index,
            "asset-lock credit key evidence contradicts the stored pool row; kept the stored row"
        );
        return Ok(());
    }
    candidate.pool_probe = probe;
    staged_index.insert(key, staged.len());
    staged.push(candidate);
    Ok(())
}

/// Advance existing `Available` or `Reserved` rows in `core_address_pool` to
/// `Used` (clearing `reserved_at`) for authoritative `Used` entries in `used`.
///
/// Never inserts missing rows or mutates stored key material; requires exact
/// full-coordinate and script matches plus compatible key material. Returns
/// `true` when at least one `core_address_pool` row actually changed.
pub(super) fn apply_used_flips(
    tx: &Transaction<'_>,
    wallet_id: &WalletId,
    used: &[DerivedAddressInfo],
) -> Result<bool, WalletStorageError> {
    if !used.iter().any(|entry| entry.info.is_used()) {
        return Ok(false);
    }
    let mut stmt = tx.prepare_cached(MARK_POOL_ROW_USED_SQL)?;
    let mut mutated = false;
    for entry in used {
        if !entry.info.is_used() {
            continue;
        }
        let coords = PoolCoords::from_parts(&entry.account_type, entry.pool_type);
        let script_pubkey = entry.info.address.script_pubkey();
        if script_pubkey.as_bytes().is_empty() {
            return Err(WalletStorageError::EmptyPoolAddressScript {
                account_type: coords.account_type,
                address_index: entry.info.index,
            });
        }
        let (public_key, key_type) = encode_optional_public_key(
            entry.info.public_key.as_ref(),
            "core_address_pool.public_key has the wrong length for key_type",
        )?;
        let changed = stmt.execute(params![
            wallet_id.as_slice(),
            coords.account_type,
            coords.account_index,
            coords.key_class,
            coords.user_identity_id.as_slice(),
            coords.friend_identity_id.as_slice(),
            coords.pool_type,
            i64::from(entry.info.index),
            script_pubkey.as_bytes(),
            public_key,
            key_type,
        ])?;
        if changed > 0 {
            mutated = true;
        }
    }
    Ok(mutated)
}

/// Persist ownership evidence for wallet-owned keys paid by asset-lock
/// credits into `core_credit_key_evidence`, leaving `core_address_pool`
/// untouched. Precedence is strictly monotonic (`Used` > `Reserved` >
/// `Available`, with later `reserved_at` breaking `Reserved` ties) both within
/// a single batch and against stored rows; excluded accounts
/// (`dashpay_external`, `platform_payment`) are filtered before folding or
/// upgrading, candidates contradicting an existing `core_address_pool` row are
/// skipped, candidates with distinct coordinates or optional public keys
/// (including `None` vs `Some`) are each checked against durable SQLite state,
/// and a later `addresses_marked_used` or `reserved_credit_keys` transition
/// upgrades matching evidence (requiring full coordinates, script, and
/// compatible key material) even when the asset lock is not re-emitted or a
/// conflicting candidate was staged for the same script.
///
/// Returns `true` when at least one evidence mutation changes effective
/// restored pool state (a new row not already covered at an equal-or-stronger
/// state by `core_address_pool`, or an upgrade beyond `core_address_pool`).
pub(super) fn apply_credit_key_evidence(
    tx: &Transaction<'_>,
    wallet_id: &WalletId,
    cs: &CoreChangeSet,
) -> Result<bool, WalletStorageError> {
    let has_work = !cs.credit_key_evidence.is_empty()
        || !cs.reserved_credit_keys.is_empty()
        || !cs.addresses_marked_used.is_empty()
        || (!cs.records.is_empty() && !cs.addresses_derived.is_empty());
    if !has_work {
        return Ok(false);
    }

    let credits: BTreeSet<_> = cs
        .records
        .iter()
        .flat_map(|record| asset_lock_credit_outputs(&record.transaction))
        .map(|output| &output.script_pubkey)
        .collect();

    let mut probe_stmt = tx.prepare_cached(PROBE_POOL_ROW_SQL)?;
    let mut staged: Vec<EvidenceRow> = Vec::new();
    let mut staged_index: HashMap<StagedEvidenceKey, usize> = HashMap::new();

    for entry in &cs.credit_key_evidence {
        if is_credit_evidence_account_excluded(&entry.account_type) {
            continue;
        }
        let script = entry.info.address.script_pubkey();
        stage_evidence_candidate(
            &mut probe_stmt,
            wallet_id,
            &mut staged,
            &mut staged_index,
            EvidenceRow::from_derived(entry, script.into_bytes()),
            true,
        )?;
    }

    if !credits.is_empty() {
        for derived in &cs.addresses_derived {
            if is_credit_evidence_account_excluded(&derived.account_type) {
                continue;
            }
            let script = derived.address.script_pubkey();
            if !credits.contains(&script) {
                continue;
            }
            stage_evidence_candidate(
                &mut probe_stmt,
                wallet_id,
                &mut staged,
                &mut staged_index,
                EvidenceRow {
                    script: script.into_bytes(),
                    account_type: derived.account_type,
                    pool_type: derived.pool_type,
                    address_index: derived.derivation_index,
                    public_key: Some(PublicKeyType::ECDSA(derived.public_key.to_bytes())),
                    state: AddressState::Available,
                    pool_probe: PoolRowProbe::Absent,
                },
                true,
            )?;
        }
    }

    // Fold reserved/used entries into `staged` whenever their script is paid by
    // an asset lock in this batch OR matches an already-staged candidate with
    // the exact same optional public-key identity (mixed `None` vs `Some`
    // transitions are applied below against the durable SQLite row).
    for entry in &cs.reserved_credit_keys {
        if is_credit_evidence_account_excluded(&entry.account_type)
            || entry.info.reserved_at().is_none()
        {
            continue;
        }
        let script = entry.info.address.script_pubkey();
        let in_credits = credits.contains(&script);
        if in_credits || !staged.is_empty() {
            stage_evidence_candidate(
                &mut probe_stmt,
                wallet_id,
                &mut staged,
                &mut staged_index,
                EvidenceRow::from_derived(entry, script.into_bytes()),
                in_credits,
            )?;
        }
    }
    for entry in &cs.addresses_marked_used {
        if is_credit_evidence_account_excluded(&entry.account_type) || !entry.info.is_used() {
            continue;
        }
        let script = entry.info.address.script_pubkey();
        let in_credits = credits.contains(&script);
        if in_credits || !staged.is_empty() {
            stage_evidence_candidate(
                &mut probe_stmt,
                wallet_id,
                &mut staged,
                &mut staged_index,
                EvidenceRow::from_derived(entry, script.into_bytes()),
                in_credits,
            )?;
        }
    }

    let mut mutated = false;
    if !staged.is_empty() {
        let mut upsert_stmt = tx.prepare_cached(UPSERT_EVIDENCE_SQL)?;
        for row in &staged {
            let coords = PoolCoords::from_parts(&row.account_type, row.pool_type);
            let (public_key, key_type) = encode_optional_public_key(
                row.public_key.as_ref(),
                "core_credit_key_evidence.public_key has the wrong length for key_type",
            )?;
            let (state, reserved_at) = encode_evidence_state(row.state)?;
            let changed = upsert_stmt.execute(params![
                wallet_id.as_slice(),
                row.script.as_slice(),
                coords.account_type,
                coords.account_index,
                coords.key_class,
                coords.user_identity_id.as_slice(),
                coords.friend_identity_id.as_slice(),
                coords.pool_type,
                i64::from(row.address_index),
                public_key,
                key_type,
                state,
                reserved_at,
            ])?;
            if changed > 0 && evidence_adds_pool_state(row.pool_probe, row.state) {
                mutated = true;
            }
        }
    }

    // Apply later used/reserved flips onto already-stored evidence rows even
    // when the asset-lock record itself is not re-emitted in this batch or a
    // conflicting candidate for the same script was staged above. Already-
    // applied transitions match zero rows in SQL, keeping revisions idempotent.
    if cs.addresses_marked_used.iter().any(|entry| {
        !is_credit_evidence_account_excluded(&entry.account_type) && entry.info.is_used()
    }) {
        let mut upgrade_used = tx.prepare_cached(UPGRADE_EVIDENCE_USED_SQL)?;
        for entry in &cs.addresses_marked_used {
            if is_credit_evidence_account_excluded(&entry.account_type) || !entry.info.is_used() {
                continue;
            }
            let script = entry.info.address.script_pubkey();
            let coords = PoolCoords::from_parts(&entry.account_type, entry.pool_type);
            if script.as_bytes().is_empty() {
                return Err(WalletStorageError::EmptyPoolAddressScript {
                    account_type: coords.account_type,
                    address_index: entry.info.index,
                });
            }
            let encoded_key = encode_optional_public_key(
                entry.info.public_key.as_ref(),
                "core_credit_key_evidence.public_key has the wrong length for key_type",
            )?;
            let probe = probe_pool_row(
                &mut probe_stmt,
                wallet_id,
                &coords,
                entry.info.index,
                script.as_bytes(),
                encoded_key,
            )?;
            if matches!(probe, PoolRowProbe::Conflict) {
                tracing::warn!(
                    account_type = coords.account_type,
                    address_index = entry.info.index,
                    "used credit-key update contradicts the stored pool row; kept the stored row"
                );
                continue;
            }
            let changed = upgrade_used.execute(params![
                wallet_id.as_slice(),
                script.as_bytes(),
                coords.account_type,
                coords.account_index,
                coords.key_class,
                coords.user_identity_id.as_slice(),
                coords.friend_identity_id.as_slice(),
                coords.pool_type,
                i64::from(entry.info.index),
                encoded_key.0,
                encoded_key.1,
            ])?;
            if changed > 0 && evidence_adds_pool_state(probe, AddressState::Used) {
                mutated = true;
            }
        }
    }
    if cs.reserved_credit_keys.iter().any(|entry| {
        !is_credit_evidence_account_excluded(&entry.account_type)
            && entry.info.reserved_at().is_some()
    }) {
        let mut upgrade_reserved = tx.prepare_cached(UPGRADE_EVIDENCE_RESERVED_SQL)?;
        for entry in &cs.reserved_credit_keys {
            if is_credit_evidence_account_excluded(&entry.account_type) {
                continue;
            }
            let Some(at) = entry.info.reserved_at() else {
                continue;
            };
            let script = entry.info.address.script_pubkey();
            let coords = PoolCoords::from_parts(&entry.account_type, entry.pool_type);
            if script.as_bytes().is_empty() {
                return Err(WalletStorageError::EmptyPoolAddressScript {
                    account_type: coords.account_type,
                    address_index: entry.info.index,
                });
            }
            let encoded_key = encode_optional_public_key(
                entry.info.public_key.as_ref(),
                "core_credit_key_evidence.public_key has the wrong length for key_type",
            )?;
            let reserved_at = u64_to_i64("core_credit_key_evidence.reserved_at", at)?;
            let probe = probe_pool_row(
                &mut probe_stmt,
                wallet_id,
                &coords,
                entry.info.index,
                script.as_bytes(),
                encoded_key,
            )?;
            if matches!(probe, PoolRowProbe::Conflict) {
                tracing::warn!(
                    account_type = coords.account_type,
                    address_index = entry.info.index,
                    "reserved credit-key update contradicts the stored pool row; kept the stored row"
                );
                continue;
            }
            let changed = upgrade_reserved.execute(params![
                wallet_id.as_slice(),
                script.as_bytes(),
                coords.account_type,
                coords.account_index,
                coords.key_class,
                coords.user_identity_id.as_slice(),
                coords.friend_identity_id.as_slice(),
                coords.pool_type,
                i64::from(entry.info.index),
                encoded_key.0,
                encoded_key.1,
                reserved_at,
            ])?;
            if changed > 0 && evidence_adds_pool_state(probe, AddressState::Reserved { at }) {
                mutated = true;
            }
        }
    }
    Ok(mutated)
}

/// One restored typed-pool row: `(address_index, script_bytes, public_key, used)`.
///
/// `reserved_at` is not part of the row: [`restore_pools`] restores it for
/// every pool, this one included.
pub type TypedPoolEntry = (u32, Vec<u8>, PublicKeyType, bool);

/// Load typed public-key rows for one account pool, ordered by address index.
///
/// These rows carry pre-derived hardened-only batches, such as platform-node
/// EdDSA keys, that cannot be regenerated from a watch-only account xpub.
/// Only rows under all of `account_type`'s coordinates are read, the same
/// ones `restore_pools` reads to restore their reservations.
/// Invalid key discriminants, missing keys, and wrong key widths are errors.
pub fn load_typed_pool_entries(
    conn: &Connection,
    wallet_id: &WalletId,
    account_type: &key_wallet::account::AccountType,
    pool_type: AddressPoolType,
) -> Result<Vec<TypedPoolEntry>, WalletStorageError> {
    let label = accounts::account_type_db_label(account_type);
    let account_index = i64::from(accounts::account_index(account_type));
    let key_class = i64::from(accounts::account_key_class(account_type));
    let (user, friend) = accounts::account_dashpay_ids(account_type);
    let pool_type = pool_type_to_i64(pool_type);
    let pool_rows = params![
        wallet_id.as_slice(),
        label,
        account_index,
        key_class,
        user.as_slice(),
        friend.as_slice(),
        pool_type,
    ];
    let (max_script_len, max_public_key_len): (Option<i64>, Option<i64>) = conn.query_row(
        "SELECT MAX(length(script)), MAX(length(public_key)) FROM core_address_pool \
         WHERE wallet_id = ?1 AND account_type = ?2 AND account_index = ?3 \
           AND key_class = ?4 AND user_identity_id = ?5 AND friend_identity_id = ?6 \
           AND pool_type = ?7 AND (public_key IS NOT NULL OR key_type IS NOT NULL)",
        pool_rows,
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
         WHERE wallet_id = ?1 AND account_type = ?2 AND account_index = ?3 \
           AND key_class = ?4 AND user_identity_id = ?5 AND friend_identity_id = ?6 \
           AND pool_type = ?7 AND (public_key IS NOT NULL OR key_type IS NOT NULL) \
         ORDER BY address_index",
    )?;
    let mut rows = stmt.query(pool_rows)?;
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

/// Highest `address_index` reachable for `pool` across both `core_address_pool`
/// restoration and `core_credit_key_evidence` overlay, sharing one
/// [`UNSTORED_INDEX_ALLOWANCE`] per pool load.
fn pool_derivation_ceiling(pool: &AddressPool, stored_rows: u32) -> u32 {
    let derived = pool
        .highest_generated()
        .map_or(0, |highest| highest.saturating_add(1));
    derived
        .saturating_add(stored_rows.saturating_add(UNSTORED_INDEX_ALLOWANCE))
        .saturating_sub(1)
}

/// Derive `pool` from its account's public key towards `highest_target`, capped
/// at `ceiling` (inclusive).
///
/// Hardened pools are left as they are; see [`restore_pools`].
fn derive_within_ceiling(
    pool: &mut AddressPool,
    key_source: Option<&KeySource>,
    highest_target: u32,
    ceiling: u32,
) -> Result<(), WalletStorageError> {
    if pool.pool_type() == AddressPoolType::AbsentHardened {
        return Ok(());
    }
    let derived = pool
        .highest_generated()
        .map_or(0, |highest| highest.saturating_add(1));
    let target = highest_target.min(ceiling);
    if target < derived {
        return Ok(());
    }
    // Without key material nothing is derived, and the overlay refuses the
    // rows that are left without a derived entry.
    let Some(key_source) = key_source else {
        return Ok(());
    };
    let to_generate = (target - derived).saturating_add(1);
    pool.generate_addresses(to_generate, key_source)
        .map_err(|e| WalletStorageError::AccountRecordInvalid { e })?;
    Ok(())
}

/// Derive `pool` from its account's public key towards `highest_stored`, so
/// the stored rows meet entries this wallet derived itself.
///
/// At most `stored_rows` + [`UNSTORED_INDEX_ALLOWANCE`] indices are derived.
/// A row left above that is not restored: an `AddressPool` holds no gaps.
///
/// Hardened pools are left as they are; see [`restore_pools`].
#[cfg(test)]
fn derive_towards(
    pool: &mut AddressPool,
    key_source: Option<&KeySource>,
    highest_stored: u32,
    stored_rows: u32,
) -> Result<(), WalletStorageError> {
    let ceiling = pool_derivation_ceiling(pool, stored_rows);
    derive_within_ceiling(pool, key_source, highest_stored, ceiling)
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

/// Confirmed on-chain asset-lock credit outputs from one canonical transaction.
struct ConfirmedCreditTx {
    block_hash: dashcore::BlockHash,
    position: Option<u32>,
    addresses: Vec<dashcore::Address>,
}

/// Confirmed asset-lock credit transactions sharing a single block height.
struct ConfirmedCreditHeight {
    /// True when every transaction at this height comes from the same block
    /// hash with a distinct persisted `block.vtx` position; `txs` are then
    /// sorted in ascending position order.
    ordered_by_position: bool,
    txs: Vec<ConfirmedCreditTx>,
}

/// Pre-indexed asset-lock credit history built once per wallet load.
///
/// Separates forward-scan discovery evidence (`confirmed_by_height`, strictly
/// confirmed records in ascending block height order) from spend/duplicate
/// prevention (`confirmed_used_addresses` and `unconfirmed_used_addresses`) so
/// known used historical, out-of-window, or unconfirmed keys are protected
/// whenever reachable without letting their evidence advance lookahead or
/// letting unconfirmed records clobber live reservations.
struct CreditProofHistory {
    confirmed_by_height: BTreeMap<u32, ConfirmedCreditHeight>,
    confirmed_used_addresses: HashSet<dashcore::Address>,
    unconfirmed_used_addresses: HashSet<dashcore::Address>,
}

fn has_reliable_block_positions(txs: &[ConfirmedCreditTx]) -> bool {
    if txs.len() <= 1 {
        return true;
    }
    let first_hash = txs[0].block_hash;
    let mut seen_positions = HashSet::with_capacity(txs.len());
    txs.iter().all(|tx| {
        tx.block_hash == first_hash && tx.position.is_some_and(|pos| seen_positions.insert(pos))
    })
}

impl CreditProofHistory {
    fn from_records(records: &[TransactionRecord], network: dashcore::Network) -> Self {
        let mut confirmed_used_addresses = HashSet::new();
        let mut unconfirmed_used_addresses = HashSet::new();
        let mut confirmed_by_txid: HashMap<dashcore::Txid, (u32, ConfirmedCreditTx)> =
            HashMap::new();

        for record in records {
            if matches!(
                record.account_type,
                AccountType::DashpayExternalAccount { .. }
            ) || record.txid != record.transaction.txid()
            {
                continue;
            }
            let credit_outputs = asset_lock_credit_outputs(&record.transaction);
            if credit_outputs.is_empty() {
                continue;
            }

            let Some(block_info) = record.block_info() else {
                for output in credit_outputs {
                    if let Ok(address) =
                        dashcore::Address::from_script(&output.script_pubkey, network)
                    {
                        if address.script_pubkey() == output.script_pubkey {
                            unconfirmed_used_addresses.insert(address);
                        }
                    }
                }
                continue;
            };

            let mut addresses = Vec::with_capacity(credit_outputs.len());
            let mut tx_seen =
                (credit_outputs.len() > 1).then(|| HashSet::with_capacity(credit_outputs.len()));
            for output in credit_outputs {
                if let Ok(address) = dashcore::Address::from_script(&output.script_pubkey, network)
                {
                    if address.script_pubkey() == output.script_pubkey {
                        confirmed_used_addresses.insert(address.clone());
                        let is_new = match tx_seen.as_mut() {
                            Some(seen) => seen.insert(address.clone()),
                            None => true,
                        };
                        if is_new {
                            addresses.push(address);
                        }
                    }
                }
            }
            if addresses.is_empty() {
                continue;
            }
            let height = block_info.height();
            let block_hash = block_info.block_hash();
            let position = block_info.position();

            match confirmed_by_txid.entry(record.txid) {
                Entry::Vacant(slot) => {
                    slot.insert((
                        height,
                        ConfirmedCreditTx {
                            block_hash,
                            position,
                            addresses,
                        },
                    ));
                }
                Entry::Occupied(mut slot) => {
                    let (existing_height, existing_tx) = slot.get_mut();
                    if height < *existing_height {
                        *existing_height = height;
                        existing_tx.block_hash = block_hash;
                        existing_tx.position = position;
                    } else if height == *existing_height {
                        if existing_tx.block_hash != block_hash {
                            existing_tx.position = None;
                        } else {
                            existing_tx.position = match (existing_tx.position, position) {
                                (Some(a), Some(b)) if a == b => Some(a),
                                (Some(_), Some(_)) => None,
                                (Some(p), None) | (None, Some(p)) => Some(p),
                                (None, None) => None,
                            };
                        }
                    }
                }
            }
        }

        let mut grouped: BTreeMap<u32, Vec<ConfirmedCreditTx>> = BTreeMap::new();
        for (height, tx) in confirmed_by_txid.into_values() {
            grouped.entry(height).or_default().push(tx);
        }

        let confirmed_by_height = grouped
            .into_iter()
            .map(|(height, mut txs)| {
                let ordered_by_position = has_reliable_block_positions(&txs);
                if ordered_by_position && txs.len() > 1 {
                    txs.sort_unstable_by_key(|tx| tx.position);
                }
                (
                    height,
                    ConfirmedCreditHeight {
                        ordered_by_position,
                        txs,
                    },
                )
            })
            .collect();

        Self {
            confirmed_by_height,
            confirmed_used_addresses,
            unconfirmed_used_addresses,
        }
    }
}

fn advance_frontier(index: u32, gap: u32, current: u32) -> u32 {
    match index.checked_add(gap) {
        Some(next) if next > current && ChildIndex::new(next).is_ok() => next,
        _ => current,
    }
}

fn ensure_derived_through(
    pool: &mut AddressPool,
    key_source: &KeySource,
    target: u32,
) -> Result<(), WalletStorageError> {
    let derived = pool
        .highest_generated()
        .map_or(0, |highest| highest.saturating_add(1));
    if target >= derived {
        let needed = target - derived + 1;
        pool.generate_addresses(needed, key_source)
            .map_err(|e| WalletStorageError::AccountRecordInvalid { e })?;
    }
    Ok(())
}

/// Reproduce key-wallet's single-transaction matching and rediscovery loop
/// (`use_addresses_until_settled` + `maintain_gap_limit`) starting from
/// `start_frontier`, returning the settled frontier for `tx`.
fn advance_frontier_for_tx(
    pool: &mut AddressPool,
    key_source: &KeySource,
    tx: &ConfirmedCreditTx,
    start_frontier: u32,
    gap: u32,
) -> Result<u32, WalletStorageError> {
    if let [address] = tx.addresses.as_slice() {
        let Some(index) = pool.address_index(address) else {
            return Ok(start_frontier);
        };
        if index > start_frontier {
            return Ok(start_frontier);
        }
        let next_frontier = advance_frontier(index, gap, start_frontier);
        if next_frontier > start_frontier {
            ensure_derived_through(pool, key_source, next_frontier)?;
        }
        return Ok(next_frontier);
    }

    let mut local_frontier = start_frontier;
    let mut pending: Vec<&dashcore::Address> = tx.addresses.iter().collect();
    while !pending.is_empty() {
        let mut next_frontier = local_frontier;
        pending.retain(|address| match pool.address_index(address) {
            Some(index) if index <= local_frontier => {
                next_frontier = advance_frontier(index, gap, next_frontier);
                false
            }
            _ => true,
        });
        if next_frontier == local_frontier {
            break;
        }
        ensure_derived_through(pool, key_source, next_frontier)?;
        local_frontier = next_frontier;
    }
    Ok(local_frontier)
}

/// Advance a one-time asset-lock funding pool strictly along the forward
/// address-discovery frontier proven by confirmed on-chain asset-lock credits.
///
/// Starting from the initial window `0..gap_limit`, heights are processed in
/// monotone ascending order without reprocessing historical blocks after later
/// discoveries. Within a single transaction, key-wallet's rediscovery loop is
/// reproduced. For same-height transactions, true persisted block positions are
/// followed when complete and unambiguous; otherwise each transaction is
/// evaluated independently against the block-start frontier so the result is
/// safe for any real in-block order. Local `Used` or `Reserved` rows alone
/// never advance the frontier.
fn extend_funding_pool_from_confirmed_credits(
    pool: &mut AddressPool,
    key_source: &KeySource,
    history: &CreditProofHistory,
) -> Result<(), WalletStorageError> {
    if history.confirmed_by_height.is_empty() || pool.pool_type() == AddressPoolType::AbsentHardened
    {
        return Ok(());
    }
    let gap = pool.gap_limit();
    if gap == 0 {
        return Ok(());
    }
    let mut frontier = gap - 1;
    for height_group in history.confirmed_by_height.values() {
        if height_group.ordered_by_position {
            for tx in &height_group.txs {
                frontier = advance_frontier_for_tx(pool, key_source, tx, frontier, gap)?;
            }
        } else {
            let block_start_frontier = frontier;
            let mut block_end_frontier = block_start_frontier;
            for tx in &height_group.txs {
                let tx_frontier =
                    advance_frontier_for_tx(pool, key_source, tx, block_start_frontier, gap)?;
                block_end_frontier = block_end_frontier.max(tx_frontier);
            }
            frontier = block_end_frontier;
        }
    }
    Ok(())
}

/// Mark already-reachable addresses in `pool` that appear in known asset-lock
/// credit history as `Used`, independent of discovery lookahead.
///
/// Confirmed credits (including historical, out-of-window, and same-height
/// unlinked credits) advance `Available` or `Reserved` entries to `Used`.
/// Unconfirmed credits protect `Available` entries from reissue while leaving
/// existing `Reserved` entries intact. Neither ever derives new addresses.
fn protect_known_used_credits(pool: &mut AddressPool, history: &CreditProofHistory) {
    if pool.addresses().is_empty() {
        return;
    }
    if !history.confirmed_used_addresses.is_empty() {
        if history.confirmed_used_addresses.len() <= pool.addresses().len() {
            for address in &history.confirmed_used_addresses {
                pool.mark_used(address);
            }
        } else {
            let to_mark: Vec<dashcore::Address> = pool
                .addresses()
                .values()
                .filter(|info| {
                    !info.is_used() && history.confirmed_used_addresses.contains(&info.address)
                })
                .map(|info| info.address.clone())
                .collect();
            for address in to_mark {
                pool.mark_used(&address);
            }
        }
    }
    if !history.unconfirmed_used_addresses.is_empty() {
        let to_mark: Vec<dashcore::Address> =
            if history.unconfirmed_used_addresses.len() <= pool.addresses().len() {
                history
                    .unconfirmed_used_addresses
                    .iter()
                    .filter(|addr| {
                        pool.address_info(addr)
                            .is_some_and(AddressInfo::is_available)
                    })
                    .cloned()
                    .collect()
            } else {
                pool.addresses()
                    .values()
                    .filter(|info| {
                        info.is_available()
                            && history.unconfirmed_used_addresses.contains(&info.address)
                    })
                    .map(|info| info.address.clone())
                    .collect()
            };
        for address in to_mark {
            pool.mark_used(&address);
        }
    }
}

pub(crate) type StaleContactAddresses = std::collections::HashMap<dashcore::Address, AccountType>;

/// Side-channel outputs from [`restore_pools`] that the wallet snapshot loader
/// forwards to UTXO rehydration and asset-lock issuance guards.
#[derive(Debug, Default)]
pub(crate) struct RestoredPools {
    /// External contact addresses whose stored script differed from the
    /// account's current xpub derivation.
    pub(crate) stale_contacts: StaleContactAddresses,
    /// Per one-time funding account, the highest `Used`/`Reserved` index
    /// guarded without being materialized into the live issuance pool — from
    /// validated sparse `core_address_pool` rows above the justified frontier,
    /// deferred or beyond-ceiling `core_credit_key_evidence` rows, or unmatched
    /// one-time funding evidence rows (including empty-manifest loads).
    pub(crate) funding_issuance_floors: BTreeMap<AccountType, u32>,
    /// Validated sparse `Used` addresses of one-time funding accounts from
    /// `core_address_pool` kept off the live issuance pool and guarded by
    /// `funding_issuance_floors`.
    pub(crate) deferred_used_funding_addresses: Vec<(dashcore::Address, AccountType)>,
}

/// Whether `core_credit_key_evidence` (V027) exists in this database.
/// Migrations V022 and V026 (and pre-V027 loads) run before V027 has created
/// the table.
pub(crate) fn has_credit_key_evidence_table(conn: &Connection) -> Result<bool, WalletStorageError> {
    let mut stmt = conn.prepare_cached(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master \
         WHERE type = 'table' AND name = 'core_credit_key_evidence')",
    )?;
    Ok(stmt.query_row([], |row| row.get(0))?)
}

fn decode_evidence_address_index(raw: i64) -> Result<u32, WalletStorageError> {
    let index = i64_to_u32("core_credit_key_evidence.address_index", raw)?;
    bip32::ChildIndex::new(index).map_err(|source| WalletStorageError::AccountRecordInvalid {
        e: key_wallet::error::Error::Bip32(source),
    })?;
    Ok(index)
}

fn decode_evidence_state(
    state: i64,
    reserved_at: Option<i64>,
) -> Result<AddressState, WalletStorageError> {
    let reserved_at = reserved_at
        .map(|at| i64_to_u64("core_credit_key_evidence.reserved_at", at))
        .transpose()?;
    match (state, reserved_at) {
        (EVIDENCE_STATE_AVAILABLE, None) => Ok(AddressState::Available),
        (EVIDENCE_STATE_RESERVED, Some(at)) => Ok(AddressState::Reserved { at }),
        (EVIDENCE_STATE_USED, None) => Ok(AddressState::Used),
        (EVIDENCE_STATE_RESERVED, None) => Err(WalletStorageError::blob_decode(
            "core_credit_key_evidence reserved row is missing reserved_at",
        )),
        (EVIDENCE_STATE_AVAILABLE | EVIDENCE_STATE_USED, Some(_)) => {
            Err(WalletStorageError::blob_decode(
                "core_credit_key_evidence non-reserved row carries reserved_at",
            ))
        }
        _ => Err(WalletStorageError::blob_decode(
            "core_credit_key_evidence.state is outside 0..=2",
        )),
    }
}

fn funding_account_type_from_coords(
    label: &str,
    account_index: i64,
    key_class: i64,
    user_identity_id: &[u8],
    friend_identity_id: &[u8],
    pool_type: i64,
) -> Option<AccountType> {
    if key_class != 0
        || user_identity_id != [0u8; 32]
        || friend_identity_id != [0u8; 32]
        || !(0..=3).contains(&pool_type)
    {
        return None;
    }
    let account_index = u32::try_from(account_index).ok()?;
    match label {
        "identity_registration" if account_index == 0 => Some(AccountType::IdentityRegistration),
        "identity_topup" => bip32::ChildIndex::new(account_index)
            .ok()
            .map(|registration_index| AccountType::IdentityTopUp { registration_index }),
        "identity_topup_unbound" if account_index == 0 => {
            Some(AccountType::IdentityTopUpNotBoundToIdentity)
        }
        "identity_invitation" if account_index == 0 => Some(AccountType::IdentityInvitation),
        "asset_lock_address_topup" if account_index == 0 => {
            Some(AccountType::AssetLockAddressTopUp)
        }
        "asset_lock_shielded_topup" if account_index == 0 => {
            Some(AccountType::AssetLockShieldedAddressTopUp)
        }
        _ => None,
    }
}

type OneTimePoolCoords = (String, i64, i64, Vec<u8>, Vec<u8>, i64);

fn record_funding_floor(
    floors: &mut BTreeMap<AccountType, u32>,
    account_type: AccountType,
    index: u32,
) {
    floors
        .entry(account_type)
        .and_modify(|prev| *prev = (*prev).max(index))
        .or_insert(index);
}

fn collect_unmatched_one_time_evidence_floors(
    conn: &Connection,
    wallet_id: &WalletId,
    restored_one_time_pools: &HashSet<OneTimePoolCoords>,
    funding_issuance_floors: &mut BTreeMap<AccountType, u32>,
) -> Result<(), WalletStorageError> {
    let [l0, l1, l2, l3, l4, l5] = ONE_TIME_FUNDING_LABELS;
    let mut one_time_evidence_rows = conn.prepare_cached(
        "SELECT account_type, account_index, key_class, \
                length(user_identity_id), user_identity_id, \
                length(friend_identity_id), friend_identity_id, \
                pool_type, address_index, state, reserved_at \
         FROM core_credit_key_evidence \
         WHERE wallet_id = ?1 \
           AND account_type IN (?2, ?3, ?4, ?5, ?6, ?7) \
           AND (state <> 0 OR reserved_at IS NOT NULL)",
    )?;
    let mut rows =
        one_time_evidence_rows.query(params![wallet_id.as_slice(), l0, l1, l2, l3, l4, l5])?;
    while let Some(row) = rows.next()? {
        let label: String = row.get(0)?;
        let account_index: i64 = row.get(1)?;
        let key_class: i64 = row.get(2)?;
        blob::check_size(row.get(3)?)?;
        let user_identity_id: Vec<u8> = row.get(4)?;
        blob::check_size(row.get(5)?)?;
        let friend_identity_id: Vec<u8> = row.get(6)?;
        let pool_type: i64 = row.get(7)?;
        let pool = (
            label,
            account_index,
            key_class,
            user_identity_id,
            friend_identity_id,
            pool_type,
        );
        if restored_one_time_pools.contains(&pool) {
            continue;
        }
        let index = decode_evidence_address_index(row.get(8)?)?;
        let evidence_state = decode_evidence_state(row.get(9)?, row.get(10)?)?;
        if !matches!(
            evidence_state,
            AddressState::Used | AddressState::Reserved { .. }
        ) {
            continue;
        }
        let Some(account_type) =
            funding_account_type_from_coords(&pool.0, pool.1, pool.2, &pool.3, &pool.4, pool.5)
        else {
            return Err(refuse_pool_row(
                wallet_id,
                &format_args!("{}[{}], key class {}", pool.0, pool.1, pool.2),
                None,
                &pool.5,
                Some(index),
                ONE_TIME_ROW_UNMATCHED,
            ));
        };
        record_funding_floor(funding_issuance_floors, account_type, index);
    }
    Ok(())
}

fn log_funding_issuance_floors(
    wallet_id: &WalletId,
    funding_issuance_floors: &BTreeMap<AccountType, u32>,
) {
    for (account_type, floor) in funding_issuance_floors {
        tracing::warn!(
            wallet_id = %hex::encode(wallet_id),
            account_type = ?account_type,
            funding_issuance_floor = *floor,
            "one-time funding keys sit above the restored issuance pool; \
             applying funding issuance floor so keys at or below it cannot be reissued"
        );
    }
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
/// One-time funding keys ([`ONE_TIME_FUNDING_LABELS`]) get no such leniency
/// in `core_address_pool`. A row of theirs that is used or reserved and that
/// no pool restored here takes back — its coordinates match no account, it
/// lies above the budget, or its script cannot be read — fails the wallet:
/// loading without it would hand the same key out again. A row that is gone
/// altogether leaves nothing to notice, and a wallet that rebuilds no account
/// is not asked. For both `core_address_pool` and `core_credit_key_evidence`
/// on one-time funding pools, validation-only derivation stays off the live
/// issuance pool so sparse high rows cannot materialize unseen intermediate
/// `Available` keys. Validated rows above the justified frontier (as well as
/// `core_credit_key_evidence` rows beyond the per-pool derivation ceiling or
/// belonging to an unregistered one-time funding account, including a wallet
/// with an empty account manifest) stay deferred: each healthy one-time
/// funding pool (`beyond_budget == 0`) is extended strictly along the monotone
/// forward-scan frontier proven by confirmed asset-lock credit outputs in
/// `core_records` (never from local `Used`/`Reserved` pool rows or V027 rows
/// alone), deferred rows reached by that frontier are overlaid monotonically
/// (closing unseen gaps below the highest occupied index), unreached `Used` or
/// `Reserved` indices propagate per concrete account via
/// [`RestoredPools::funding_issuance_floors`], and any reachable key with
/// known credit history is independently marked `Used` so it can never be
/// reissued.
///
/// `AbsentHardened` pools are the exception. A hardened child cannot be
/// derived from public key material, and a watch-only load holds nothing
/// else, so their rows — the pre-derived platform-node keys — are trusted as
/// stored, as [`restore_provider_platform_node_pool`] already trusts them.
///
/// [`restore_provider_platform_node_pool`]: crate::sqlite::rehydrate::restore_provider_platform_node_pool
pub(crate) fn restore_pools(
    conn: &Connection,
    wallet_id: &WalletId,
    wallet: &key_wallet::wallet::Wallet,
    wallet_info: &mut key_wallet::wallet::ManagedWalletInfo,
    core_records: &[TransactionRecord],
    has_evidence_table: bool,
    ctx: &LoadCtx,
) -> Result<RestoredPools, WalletStorageError> {
    let mut stale = StaleContactAddresses::new();
    let mut funding_issuance_floors = BTreeMap::new();
    let network = wallet_info.network();
    let accounts = wallet_info.accounts.all_accounts_mut();
    // No account, no pool: there is nothing to restore into, so
    // `core_address_pool` and its key-class / reservation audits wait for a
    // load with an account. Persisted `Used` or `Reserved` one-time funding
    // evidence still propagates per-account issuance floors so an on-demand
    // account registered later in the same session cannot reissue those keys.
    if accounts.is_empty() {
        if has_evidence_table {
            collect_unmatched_one_time_evidence_floors(
                conn,
                wallet_id,
                &HashSet::new(),
                &mut funding_issuance_floors,
            )?;
            log_funding_issuance_floors(wallet_id, &funding_issuance_floors);
        }
        return Ok(RestoredPools {
            stale_contacts: stale,
            funding_issuance_floors,
            deferred_used_funding_addresses: Vec::new(),
        });
    }
    let credit_history = CreditProofHistory::from_records(core_records, network);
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
    let mut one_time_pools: HashSet<OneTimePoolCoords> = HashSet::new();
    let mut deferred_used_funding_addresses = Vec::new();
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
            let pool_rows = params![
                wallet_id.as_slice(),
                label,
                account_index,
                key_class,
                user.as_slice(),
                friend.as_slice(),
                pool_type_to_i64(pool_type)
            ];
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
            let (highest_stored, stored): (Option<i64>, i64) =
                highest_stored_index.query_row(pool_rows, |row| Ok((row.get(0)?, row.get(1)?)))?;
            let highest_stored = highest_stored
                .map(|index| i64_to_u32("core_address_pool.address_index", index))
                .transpose()?;
            // Saturating: a larger count only widens the budget.
            let stored_count = u32::try_from(stored).unwrap_or(u32::MAX);
            let derivation_ceiling = pool_derivation_ceiling(pool, stored_count);
            // Keep validation-only derivation off the live issuance pool for
            // one-time funding accounts so sparse high rows cannot materialize
            // unconfirmed intermediate Available keys.
            let mut validation_pool = match (one_time, highest_stored) {
                (true, Some(highest))
                    if pool.highest_generated().is_none_or(|end| highest > end) =>
                {
                    let mut validation = pool.clone();
                    derive_within_ceiling(
                        &mut validation,
                        key_source,
                        highest,
                        derivation_ceiling,
                    )?;
                    Some(validation)
                }
                (false, Some(highest)) => {
                    derive_within_ceiling(pool, key_source, highest, derivation_ceiling)?;
                    None
                }
                _ => None,
            };
            let mut one_time_restore =
                one_time.then(|| OneTimePoolRestore::new(pool.highest_generated()));
            let mut stale_rows = 0;
            let mut beyond_budget = 0usize;
            let mut rows = stored_rows.query(pool_rows)?;
            while let Some(row) = rows.next()? {
                let check_pool = validation_pool.as_ref().unwrap_or(pool);
                let index = i64_to_u32("core_address_pool.address_index", row.get(0)?)?;
                blob::check_size(row.get(1)?)?;
                let script = dashcore::ScriptBuf::from_bytes(row.get(2)?);
                let address = match dashcore::Address::from_script(&script, check_pool.network()) {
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
                        // Earlier readers already account for used and typed platform rows.
                        if row.get::<_, bool>(6)?
                            || (account_type
                                == key_wallet::account::AccountType::ProviderPlatformKeys
                                && (row.get::<_, Option<i64>>(3)?.is_some()
                                    || row.get::<_, Option<i64>>(5)?.is_some()))
                        {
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
                let key_len: Option<i64> = row.get(3)?;
                let key_type: Option<i64> = row.get(5)?;
                let public_key = match (key_len, key_type) {
                    (None, None) => None,
                    (Some(len), Some(kind)) => {
                        let expected_kind = match account_type {
                            key_wallet::account::AccountType::ProviderOperatorKeys => KEY_TYPE_BLS,
                            key_wallet::account::AccountType::ProviderPlatformKeys => {
                                KEY_TYPE_EDDSA
                            }
                            _ => KEY_TYPE_ECDSA,
                        };
                        if kind != expected_kind {
                            return Err(refuse_pool_row(
                                wallet_id,
                                &account_type,
                                contact.as_deref(),
                                &pool_type,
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
                                    &account_type,
                                    contact.as_deref(),
                                    &pool_type,
                                    Some(index),
                                    "core_address_pool.key_type is outside 0..=2",
                                ))
                            }
                        };
                        blob::check_fixed_width(
                            len,
                            expected,
                            "core_address_pool.public_key has the wrong length for key_type",
                        )?;
                        let bytes = row.get(4)?;
                        Some(match kind {
                            KEY_TYPE_ECDSA => PublicKeyType::ECDSA(bytes),
                            KEY_TYPE_EDDSA => PublicKeyType::EdDSA(bytes),
                            _ => PublicKeyType::BLS(bytes),
                        })
                    }
                    _ => {
                        return Err(refuse_pool_row(
                            wallet_id,
                            &account_type,
                            contact.as_deref(),
                            &pool_type,
                            Some(index),
                            "core_address_pool.public_key and key_type nullability differ",
                        ))
                    }
                };
                let used: bool = row.get(6)?;
                let reserved: Option<i64> = row.get(7)?;
                let reserved = reserved
                    .map(|at| i64_to_u64("core_address_pool.reserved_at", at))
                    .transpose()?;
                let child = if pool_type == AddressPoolType::AbsentHardened {
                    key_wallet::bip32::ChildIndex::new(index)
                        .map(key_wallet::bip32::ChildNumber::Hardened)
                } else {
                    key_wallet::bip32::ChildIndex::new(index)
                        .map(key_wallet::bip32::ChildNumber::Normal)
                }
                .map_err(|source| WalletStorageError::AccountRecordInvalid {
                    e: key_wallet::error::Error::Bip32(source),
                })?;
                let mut path = check_pool.base_path().clone();
                path.push(child);
                if let Some(external) = external {
                    // A sparse row still needs a single child check before its coins can be routed.
                    let derived = match check_pool.address_at_index(index) {
                        Some(current) => current,
                        None => external
                            .derive_address_at(pool_type, index, None)
                            .map_err(|e| WalletStorageError::AccountRecordInvalid { e })?,
                    };
                    if derived != address && check_pool.address_index(&address).is_none() {
                        // A typed row is stale only when its key produces its script.
                        if let Some(PublicKeyType::ECDSA(key)) = &public_key {
                            let coherent = dashcore::PublicKey::from_slice(key).is_ok_and(|key| {
                                dashcore::Address::p2pkh(&key, check_pool.network()) == address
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
                        stale.insert(address, account_type);
                        stale_rows += 1;
                        excluded_reservations += i64::from(!used && reserved.is_some());
                        continue;
                    }
                }
                if !check_pool.addresses().contains_key(&index)
                    && pool_type != AddressPoolType::AbsentHardened
                    // A contact address held at another index still needs the duplicate check below.
                    && (external.is_none() || !check_pool.contains_address(&address))
                {
                    // The pool was derived as far as its budget reaches, so a
                    // row above its end is one the budget left out.
                    if key_source.is_some()
                        && check_pool
                            .highest_generated()
                            .is_some_and(|end| index > end)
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
                let previous = check_pool.addresses().get(&index);
                if previous.is_some_and(|info| {
                    info.address != address
                        || public_key
                            .as_ref()
                            .zip(info.public_key.as_ref())
                            .is_some_and(|(a, b)| a != b)
                }) {
                    return Err(refuse_pool_row(
                        wallet_id,
                        &account_type,
                        contact.as_deref(),
                        &pool_type,
                        Some(index),
                        "core pool row conflicts with its derived address or key",
                    ));
                }
                if check_pool
                    .address_index(&address)
                    .is_some_and(|other| other != index)
                {
                    return Err(refuse_pool_row(
                        wallet_id,
                        &account_type,
                        contact.as_deref(),
                        &pool_type,
                        Some(index),
                        "core pool address has multiple derivation indices",
                    ));
                }
                let stored_occupied = used || reserved.is_some();
                let stored_reservation = !used && reserved.is_some();
                // Chain-derived usage takes precedence over an older pool snapshot.
                let used = used || previous.is_some_and(|info| info.is_used());
                let state = if used {
                    AddressState::Used
                } else if let Some(at) = reserved {
                    AddressState::Reserved { at }
                } else {
                    AddressState::Available
                };
                let info = key_wallet::AddressInfo {
                    address,
                    public_key: public_key
                        .or_else(|| previous.and_then(|info| info.public_key.clone())),
                    index,
                    path,
                    state,
                };
                if let Some(state) = one_time_restore.as_mut() {
                    if let Some(validation) = validation_pool.as_mut() {
                        validation
                            .insert(info.clone())
                            .map_err(|e| WalletStorageError::AccountRecordInvalid { e })?;
                    }
                    state.accept_validated(
                        pool,
                        info,
                        stored_occupied,
                        stored_reservation,
                        &mut restored_reservations,
                    )?;
                } else {
                    pool.insert(info)
                        .map_err(|e| WalletStorageError::AccountRecordInvalid { e })?;
                    restored_reservations += i64::from(stored_reservation);
                }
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
            if has_evidence_table && !is_credit_evidence_account_excluded(&account_type) {
                if let Some(floor) = restore_pool_credit_key_evidence(
                    conn,
                    wallet_id,
                    &account_type,
                    pool,
                    &mut validation_pool,
                    one_time_restore.as_mut(),
                    key_source,
                    derivation_ceiling,
                )? {
                    record_funding_floor(&mut funding_issuance_floors, account_type, floor);
                }
            }
            if one_time && beyond_budget == 0 {
                if let Some(key_source) = key_source {
                    extend_funding_pool_from_confirmed_credits(pool, key_source, &credit_history)?;
                }
            }
            if let Some(state) = one_time_restore {
                state.finalize(
                    pool,
                    account_type,
                    &mut restored_reservations,
                    &mut excluded_reservations,
                    &mut funding_issuance_floors,
                    &mut deferred_used_funding_addresses,
                )?;
            }
            if one_time {
                protect_known_used_credits(pool, &credit_history);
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
    // Check `core_credit_key_evidence` for `Used` or `Reserved` one-time
    // funding rows whose pool was not restored above (for instance, an
    // `IdentityTopUp { registration_index }` account created on demand later).
    // Valid coordinates propagate a funding issuance floor; invalid coordinates
    // fail closed rather than silently dropping a one-time funding guard.
    if has_evidence_table {
        collect_unmatched_one_time_evidence_floors(
            conn,
            wallet_id,
            &one_time_pools,
            &mut funding_issuance_floors,
        )?;
    }
    log_funding_issuance_floors(wallet_id, &funding_issuance_floors);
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
    Ok(RestoredPools {
        stale_contacts: stale,
        funding_issuance_floors,
        deferred_used_funding_addresses,
    })
}

/// Overlay `core_credit_key_evidence` rows onto `pool` (or validate and defer
/// them via `one_time_restore` for one-time funding accounts).
///
/// For non-funding pools, evidence rows whose `address_index` sits within
/// `derivation_ceiling` (the per-pool ceiling computed once before the
/// `core_address_pool` pass) derive `pool` through that index using only the
/// remaining derivation budget and merge their monotonic state (`Used` >
/// `Reserved` > `Available`, later `reserved_at` winning ties) into the
/// derived entry.
///
/// For one-time funding pools (`one_time_restore.is_some()`), validation-only
/// derivation stays on `validation_pool` so V027 evidence never materializes
/// unconfirmed intermediate `Available` keys into the live issuance pool:
/// validated `Used`/`Reserved` rows always record their occupied watermark in
/// `one_time_restore` (merging monotonically in place when `index` is already
/// present in `pool`, or deferring to [`OneTimePoolRestore::finalize`] when
/// above `pool`'s current end so `finalize` closes unstored gaps below it once
/// confirmed credits reach it or propagates `funding_issuance_floors`). Rows
/// beyond `derivation_ceiling` (or with no derived entry when `key_source` is
/// absent) are skipped without unbounded derivation and without failing the
/// wallet load, returning the highest skipped `Used` or `Reserved` index for
/// `funding_issuance_floors`.
///
/// Known limitation: skipped beyond-ceiling rows are not materialized into the
/// reopened in-memory pool; they remain owned for SQLite direction repair
/// (`owned_credit_evidence`, alongside its separate fallback to validated
/// tracked lifecycle outpoints), while live projection (`credit_ownership`)
/// checks reconstructed pools plus its separate fallback to validated tracked
/// lifecycle outpoints — so a subsequent asset lock paying that script without
/// a matching tracked lifecycle outpoint waits for SQLite repair.
#[expect(
    clippy::too_many_arguments,
    reason = "shares per-pool validation and one-time restore state with restore_pools"
)]
fn restore_pool_credit_key_evidence(
    conn: &Connection,
    wallet_id: &WalletId,
    account_type: &AccountType,
    pool: &mut AddressPool,
    validation_pool: &mut Option<AddressPool>,
    mut one_time_restore: Option<&mut OneTimePoolRestore>,
    key_source: Option<&KeySource>,
    derivation_ceiling: u32,
) -> Result<Option<u32>, WalletStorageError> {
    let label = accounts::account_type_db_label(account_type);
    let one_time = ONE_TIME_FUNDING_LABELS.contains(&label);
    let account_index = i64::from(accounts::account_index(account_type));
    let key_class = i64::from(accounts::account_key_class(account_type));
    let (user, friend) = accounts::account_dashpay_ids(account_type);
    let pool_type = pool_type_to_i64(pool.pool_type());
    let highest_in_window: Option<i64> = conn
        .prepare_cached(
            "SELECT MAX(address_index) FROM core_credit_key_evidence \
             WHERE wallet_id = ?1 AND account_type = ?2 AND account_index = ?3 \
               AND key_class = ?4 AND user_identity_id = ?5 AND friend_identity_id = ?6 \
               AND pool_type = ?7 AND address_index <= ?8",
        )?
        .query_row(
            params![
                wallet_id.as_slice(),
                label,
                account_index,
                key_class,
                user.as_slice(),
                friend.as_slice(),
                pool_type,
                i64::from(derivation_ceiling),
            ],
            |row| row.get(0),
        )?;
    if let Some(highest) = highest_in_window {
        let highest = decode_evidence_address_index(highest)?;
        if one_time {
            let current_end = validation_pool.as_ref().unwrap_or(pool).highest_generated();
            if current_end.is_none_or(|end| highest > end) {
                let validation = validation_pool.get_or_insert_with(|| pool.clone());
                derive_within_ceiling(validation, key_source, highest, derivation_ceiling)?;
            }
        } else {
            derive_within_ceiling(pool, key_source, highest, derivation_ceiling)?;
        }
    }
    let pool_end = if one_time {
        None
    } else {
        let Some(pool_end) = pool.highest_generated() else {
            return Ok(None);
        };
        Some(pool_end)
    };
    // Non-funding pools keep the indexed `address_index <= ?8` upper bound.
    // One-time funding pools scan all rows in the pool so far-out `Used` or
    // `Reserved` indices still set a floor and malformed high/non-integer
    // indices still fail validation.
    let sql = if pool_end.is_some() {
        "SELECT address_index, length(script_pubkey), script_pubkey, state, reserved_at, \
                length(public_key), public_key, key_type \
         FROM core_credit_key_evidence \
         WHERE wallet_id = ?1 AND account_type = ?2 AND account_index = ?3 \
           AND key_class = ?4 AND user_identity_id = ?5 AND friend_identity_id = ?6 \
           AND pool_type = ?7 AND address_index <= ?8 \
         ORDER BY address_index"
    } else {
        "SELECT address_index, length(script_pubkey), script_pubkey, state, reserved_at, \
                length(public_key), public_key, key_type \
         FROM core_credit_key_evidence \
         WHERE wallet_id = ?1 AND account_type = ?2 AND account_index = ?3 \
           AND key_class = ?4 AND user_identity_id = ?5 AND friend_identity_id = ?6 \
           AND pool_type = ?7 \
         ORDER BY address_index"
    };
    let mut stmt = conn.prepare_cached(sql)?;
    let mut rows = match pool_end {
        Some(pool_end) => stmt.query(params![
            wallet_id.as_slice(),
            label,
            account_index,
            key_class,
            user.as_slice(),
            friend.as_slice(),
            pool_type,
            i64::from(pool_end),
        ])?,
        None => stmt.query(params![
            wallet_id.as_slice(),
            label,
            account_index,
            key_class,
            user.as_slice(),
            friend.as_slice(),
            pool_type,
        ])?,
    };
    let mut skipped_funding_floor: Option<u32> = None;
    while let Some(row) = rows.next()? {
        let index = decode_evidence_address_index(row.get(0)?)?;
        let existing = validation_pool
            .as_ref()
            .unwrap_or(pool)
            .addresses()
            .get(&index)
            .cloned();
        if existing.is_none() && !one_time {
            continue;
        }
        let script_len: i64 = row.get(1)?;
        blob::check_size(script_len)?;
        if script_len <= 0 {
            return Err(WalletStorageError::blob_decode(
                "core_credit_key_evidence.script_pubkey is empty",
            ));
        }
        let evidence_state = decode_evidence_state(row.get(3)?, row.get(4)?)?;
        let Some(existing) = existing else {
            if matches!(
                evidence_state,
                AddressState::Used | AddressState::Reserved { .. }
            ) {
                skipped_funding_floor =
                    Some(skipped_funding_floor.map_or(index, |prev| prev.max(index)));
            }
            continue;
        };
        let script: Vec<u8> = row.get(2)?;
        if existing.address.script_pubkey().as_bytes() != script.as_slice() {
            tracing::debug!(
                account_type = label,
                address_index = index,
                "credit-key evidence script differs from derived pool entry; skipped overlay"
            );
            continue;
        }
        let key_len: Option<i64> = row.get(5)?;
        let key_type: Option<i64> = row.get(7)?;
        let evidence_public_key = match (key_len, key_type) {
            (None, None) => None,
            (Some(len), Some(kind)) => {
                let expected = match kind {
                    KEY_TYPE_ECDSA => ECDSA_PUBLIC_KEY_LEN,
                    KEY_TYPE_EDDSA => EDDSA_PUBLIC_KEY_LEN,
                    KEY_TYPE_BLS => BLS_PUBLIC_KEY_LEN,
                    _ => {
                        return Err(WalletStorageError::blob_decode(
                            "core_credit_key_evidence.key_type is outside 0..=2",
                        ));
                    }
                };
                blob::check_fixed_width(
                    len,
                    expected,
                    "core_credit_key_evidence.public_key has the wrong length for key_type",
                )?;
                let Some(bytes) = row.get::<_, Option<Vec<u8>>>(6)? else {
                    return Err(WalletStorageError::blob_decode(
                        "core_credit_key_evidence.public_key is NULL for a typed row",
                    ));
                };
                Some(match kind {
                    KEY_TYPE_ECDSA => PublicKeyType::ECDSA(bytes),
                    KEY_TYPE_EDDSA => PublicKeyType::EdDSA(bytes),
                    _ => PublicKeyType::BLS(bytes),
                })
            }
            _ => {
                return Err(WalletStorageError::blob_decode(
                    "core_credit_key_evidence.public_key and key_type nullability differ",
                ));
            }
        };
        if !keys_compatible(existing.public_key.as_ref(), evidence_public_key.as_ref()) {
            tracing::debug!(
                account_type = label,
                address_index = index,
                "credit-key evidence public key differs from derived pool entry; skipped overlay"
            );
            continue;
        }
        if let Some(restore) = one_time_restore.as_deref_mut() {
            restore.accept_validated_evidence(pool, index, evidence_state)?;
        } else {
            overlay_live_evidence(pool, index, evidence_state)?;
        }
    }
    Ok(skipped_funding_floor)
}

/// Tracks validated stored rows for a one-time funding pool separately from
/// validation-only derivation so sparse rows beyond the justified frontier
/// cannot materialize intermediate `Available` keys into the live pool.
struct OneTimePoolRestore {
    initial_end: Option<u32>,
    contiguous_allowed: bool,
    explicitly_restored: BTreeSet<u32>,
    highest_occupied: Option<u32>,
    deferred: Vec<(AddressInfo, bool)>,
    deferred_evidence: Vec<(u32, AddressState)>,
}

impl OneTimePoolRestore {
    fn new(initial_end: Option<u32>) -> Self {
        Self {
            initial_end,
            contiguous_allowed: true,
            explicitly_restored: BTreeSet::new(),
            highest_occupied: None,
            deferred: Vec::new(),
            deferred_evidence: Vec::new(),
        }
    }

    fn record_occupied(&mut self, index: u32) {
        self.highest_occupied = Some(
            self.highest_occupied
                .map_or(index, |current| current.max(index)),
        );
    }

    fn accept_validated(
        &mut self,
        pool: &mut AddressPool,
        info: AddressInfo,
        stored_occupied: bool,
        stored_reservation: bool,
        restored_reservations: &mut i64,
    ) -> Result<(), WalletStorageError> {
        let index = info.index;
        let has_contiguous_predecessor =
            index == 0 || self.explicitly_restored.contains(&(index - 1));
        self.explicitly_restored.insert(index);
        if stored_occupied {
            self.record_occupied(index);
        }
        let within_initial = self.initial_end.is_some_and(|end| index <= end);
        let next_contiguous = pool
            .highest_generated()
            .map_or(0, |highest| highest.saturating_add(1));
        if within_initial
            || (self.contiguous_allowed && has_contiguous_predecessor && index == next_contiguous)
        {
            overlay_pool_entry(pool, info)?;
            *restored_reservations += i64::from(stored_reservation);
        } else {
            self.contiguous_allowed = false;
            self.deferred.push((info, stored_reservation));
        }
        Ok(())
    }

    fn accept_validated_evidence(
        &mut self,
        pool: &mut AddressPool,
        index: u32,
        state: AddressState,
    ) -> Result<(), WalletStorageError> {
        let occupied = matches!(state, AddressState::Used | AddressState::Reserved { .. });
        if occupied {
            self.record_occupied(index);
        }
        if !overlay_live_evidence(pool, index, state)? && occupied {
            self.deferred_evidence.push((index, state));
        }
        Ok(())
    }

    fn finalize(
        self,
        pool: &mut AddressPool,
        account_type: AccountType,
        restored_reservations: &mut i64,
        excluded_reservations: &mut i64,
        funding_issuance_floors: &mut BTreeMap<AccountType, u32>,
        deferred_used_funding_addresses: &mut Vec<(dashcore::Address, AccountType)>,
    ) -> Result<(), WalletStorageError> {
        for (info, stored_reservation) in self.deferred {
            if pool
                .highest_generated()
                .is_some_and(|end| info.index <= end)
            {
                overlay_pool_entry(pool, info)?;
                *restored_reservations += i64::from(stored_reservation);
            } else {
                // Validated sparse reservation/used row stays guarded by the issuance floor below.
                *excluded_reservations += i64::from(stored_reservation);
                if info.is_used() {
                    deferred_used_funding_addresses.push((info.address, account_type));
                }
            }
        }
        for (index, evidence_state) in self.deferred_evidence {
            overlay_live_evidence(pool, index, evidence_state)?;
        }
        if let Some(highest_occupied) = self.highest_occupied {
            if pool
                .highest_generated()
                .is_some_and(|end| end >= highest_occupied)
            {
                let missing: Vec<dashcore::Address> = pool
                    .addresses()
                    .range(..=highest_occupied)
                    .filter(|(index, info)| {
                        !self.explicitly_restored.contains(*index) && info.is_available()
                    })
                    .map(|(_, info)| info.address.clone())
                    .collect();
                for address in missing {
                    pool.mark_used(&address);
                }
            } else {
                record_funding_floor(funding_issuance_floors, account_type, highest_occupied);
            }
        }
        Ok(())
    }
}

fn overlay_live_evidence(
    pool: &mut AddressPool,
    index: u32,
    evidence_state: AddressState,
) -> Result<bool, WalletStorageError> {
    let Some(live) = pool.addresses().get(&index).cloned() else {
        return Ok(false);
    };
    let merged_state = merge_credit_key_state(live.state, evidence_state);
    if merged_state != live.state {
        let mut updated = live;
        updated.state = merged_state;
        pool.insert(updated)
            .map_err(|e| WalletStorageError::AccountRecordInvalid { e })?;
    }
    Ok(true)
}

fn overlay_pool_entry(
    pool: &mut AddressPool,
    mut info: AddressInfo,
) -> Result<(), WalletStorageError> {
    if let Some(previous) = pool.addresses().get(&info.index) {
        // Monotonic merge: chain-derived usage and stronger states survive an
        // older pool snapshot across repeated restores.
        info.state = merge_credit_key_state(previous.state, info.state);
        if info.public_key.is_none() {
            info.public_key = previous.public_key.clone();
        }
    }
    pool.insert(info)
        .map_err(|e| WalletStorageError::AccountRecordInvalid { e })
}

#[cfg(test)]
mod tests {
    use super::*;
    use key_wallet::bip32::ChildIndex;
    use rusqlite::ToSql;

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
            restore_pools(
                &conn,
                &wallet.wallet_id,
                &wallet,
                &mut info,
                &[],
                true,
                &ctx,
            )
            .unwrap();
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
        restore_pools(
            &conn,
            &wallet.wallet_id,
            &wallet,
            &mut info,
            &[],
            true,
            &ctx,
        )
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
            &[],
            true,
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
            &[],
            true,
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

    /// Pool restoration must share one per-pool derivation ceiling across
    /// `core_address_pool` and `core_credit_key_evidence`: the last reachable
    /// index is restored and its successor is left out.
    #[test]
    fn should_share_derivation_budget_between_pool_and_credit_key_evidence() {
        let mut conn = migrated_conn();
        let (wallet, mut info, address) = wallet_with_stored_external_pool(&mut conn);
        let initial_derived = with_pool_of(&mut info, &address, |pool, _| {
            pool.highest_generated().map_or(0, |h| h + 1)
        });
        let account = &wallet.accounts.standard_bip44_accounts[&ChildIndex::ZERO];
        let pool_type = AddressPoolType::External;

        // Replace core_address_pool with a single sparse row that consumes half
        // the unstored-index allowance during the ordinary pool pass.
        let sparse_index = initial_derived + UNSTORED_INDEX_ALLOWANCE / 2;
        let sparse_address = account
            .derive_address_at(pool_type, sparse_index, None)
            .unwrap();
        conn.execute("DELETE FROM core_address_pool", []).unwrap();
        conn.execute(
            "INSERT INTO core_address_pool \
                (wallet_id, account_type, account_index, key_class, pool_type, \
                 address_index, script, used) \
             VALUES (?1, 'standard_bip44', 0, 0, 0, ?2, ?3, 0)",
            params![
                wallet.wallet_id.as_slice(),
                i64::from(sparse_index),
                sparse_address.script_pubkey().as_bytes()
            ],
        )
        .unwrap();

        let stored_rows = 1u32;
        let last_reachable = initial_derived + stored_rows + UNSTORED_INDEX_ALLOWANCE - 1;
        let successor = last_reachable + 1;
        for index in [last_reachable, successor] {
            let derived = account.derive_address_at(pool_type, index, None).unwrap();
            conn.execute(
                "INSERT INTO core_credit_key_evidence \
                    (wallet_id, script_pubkey, account_type, account_index, key_class, \
                     pool_type, address_index, state) \
                 VALUES (?1, ?2, 'standard_bip44', 0, 0, 0, ?3, 2)",
                params![
                    wallet.wallet_id.as_slice(),
                    derived.script_pubkey().as_bytes(),
                    i64::from(index)
                ],
            )
            .unwrap();
        }

        restore_pools(
            &conn,
            &wallet.wallet_id,
            &wallet,
            &mut info,
            &[],
            true,
            &LoadCtx::strict(),
        )
        .unwrap();

        with_pool_of(&mut info, &address, |pool, _| {
            assert_eq!(
                pool.highest_generated(),
                Some(last_reachable),
                "evidence overlay must stop at the shared per-pool derivation ceiling"
            );
            assert!(
                pool.addresses()[&last_reachable].is_used(),
                "last reachable evidence index must be restored"
            );
            assert!(
                !pool.addresses().contains_key(&successor),
                "successor beyond the shared ceiling must not be derived or restored"
            );
        });
    }

    /// `core_credit_key_evidence.address_index` must enforce the integer BIP-32
    /// child index range `[0, 2^31 - 1]` at the DDL level.
    #[test]
    fn should_enforce_child_index_range_on_credit_key_evidence_ddl() {
        let conn = migrated_conn();
        let wallet = [0x61u8; 32];
        conn.execute(
            "INSERT INTO wallets (wallet_id, network, birth_height) VALUES (?1, 'testnet', 0)",
            params![wallet.as_slice()],
        )
        .unwrap();

        let insert = |tag: u8, address_index: &dyn ToSql| {
            conn.execute(
                "INSERT INTO core_credit_key_evidence \
                    (wallet_id, script_pubkey, account_type, account_index, key_class, \
                     pool_type, address_index, state) \
                 VALUES (?1, ?2, 'standard_bip44', 0, 0, 0, ?3, 2)",
                params![wallet.as_slice(), vec![0x51, tag], address_index],
            )
        };

        assert!(
            insert(1, &-1i64).is_err(),
            "negative address_index must violate DDL CHECK"
        );
        assert!(
            insert(2, &(i64::from(i32::MAX) + 1)).is_err(),
            "address_index >= 2^31 must violate DDL CHECK"
        );
        assert!(
            insert(3, &1.5_f64).is_err(),
            "fractional address_index must violate DDL CHECK"
        );
        insert(4, &0i64).expect("address_index = 0 must be accepted");
        insert(5, &i64::from(i32::MAX)).expect("address_index = 2^31 - 1 must be accepted");
    }

    #[test]
    fn should_keep_validation_only_derivation_separate_from_one_time_issuance_pool() {
        use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
        use key_wallet::wallet::{
            initialization::WalletAccountCreationOptions, ManagedWalletInfo, Wallet,
        };

        let mut conn = migrated_conn();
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

        let probe_infos = |account_type: AccountType, count: u32| -> Vec<AddressInfo> {
            let mut scratch = ManagedWalletInfo::from_wallet(&wallet, 0);
            let mut accounts = scratch.accounts.all_accounts_mut();
            let account = accounts
                .iter_mut()
                .find(|a| a.managed_account_type().to_account_type() == account_type)
                .unwrap();
            let pool = &mut account.managed_account_type_mut().address_pools_mut()[0];
            let existing = pool.addresses().len() as u32;
            if count > existing {
                pool.generate_addresses(
                    count - existing,
                    &wallet.key_source_for_account(account_type),
                )
                .unwrap();
            }
            (0..count).map(|i| pool.addresses()[&i].clone()).collect()
        };
        let with_state = |info: &AddressInfo, state: AddressState| {
            let mut copy = info.clone();
            copy.state = state;
            copy
        };

        let topup = probe_infos(AccountType::AssetLockAddressTopUp, 9);
        let reg = probe_infos(AccountType::IdentityRegistration, 11);
        let invite = probe_infos(AccountType::IdentityInvitation, 6);

        let entries = [
            // Occupied 0..=4 plus sparse Used row at index 8 (no 5..=7).
            AccountAddressPoolEntry {
                account_type: AccountType::AssetLockAddressTopUp,
                pool_type: AddressPoolType::Absent,
                addresses: vec![
                    with_state(&topup[0], AddressState::Used),
                    with_state(&topup[1], AddressState::Used),
                    with_state(&topup[2], AddressState::Used),
                    with_state(&topup[3], AddressState::Reserved { at: 1003 }),
                    with_state(&topup[4], AddressState::Reserved { at: 1004 }),
                    with_state(&topup[8], AddressState::Used),
                ],
            },
            // Occupied 0..=4 plus sparse Reserved row at index 10 (no 5..=9).
            AccountAddressPoolEntry {
                account_type: AccountType::IdentityRegistration,
                pool_type: AddressPoolType::Absent,
                addresses: vec![
                    with_state(&reg[0], AddressState::Used),
                    with_state(&reg[1], AddressState::Used),
                    with_state(&reg[2], AddressState::Used),
                    with_state(&reg[3], AddressState::Used),
                    with_state(&reg[4], AddressState::Used),
                    with_state(&reg[10], AddressState::Reserved { at: 4242 }),
                ],
            },
            // Contiguous authoritative snapshot 0..=5 with explicit Available at index 5.
            AccountAddressPoolEntry {
                account_type: AccountType::IdentityInvitation,
                pool_type: AddressPoolType::Absent,
                addresses: vec![
                    with_state(&invite[0], AddressState::Used),
                    with_state(&invite[1], AddressState::Used),
                    with_state(&invite[2], AddressState::Used),
                    with_state(&invite[3], AddressState::Used),
                    with_state(&invite[4], AddressState::Used),
                    with_state(&invite[5], AddressState::Available),
                ],
            },
        ];
        {
            let tx = conn.transaction().unwrap();
            apply_pools(&tx, &wallet.wallet_id, &entries).unwrap();
            tx.commit().unwrap();
        }

        let mut info = ManagedWalletInfo::from_wallet(&wallet, 0);
        let ctx = LoadCtx::strict();
        let restored = restore_pools(
            &conn,
            &wallet.wallet_id,
            &wallet,
            &mut info,
            &[],
            true,
            &ctx,
        )
        .unwrap();
        assert!(
            !ctx.degradation().degraded,
            "floor-guarded sparse reservation must load clean: {:?}",
            ctx.degradation().by_site
        );
        assert_eq!(
            restored.funding_issuance_floors,
            BTreeMap::from([
                (AccountType::AssetLockAddressTopUp, 8),
                (AccountType::IdentityRegistration, 10),
            ])
        );

        let topup_acct = info.accounts.asset_lock_address_topup.as_mut().unwrap();
        assert_eq!(
            topup_acct.managed_account_type().address_pools()[0].highest_generated(),
            Some(4),
            "validation-only derivation for sparse row 8 must not extend the issuance pool"
        );
        assert!(topup_acct.next_address(None).is_err());

        let reg_acct = info.accounts.identity_registration.as_mut().unwrap();
        assert_eq!(
            reg_acct.managed_account_type().address_pools()[0].highest_generated(),
            Some(4),
            "validation-only derivation for sparse row 10 must not extend the issuance pool"
        );
        assert!(reg_acct.next_address(None).is_err());

        let invite_acct = info.accounts.identity_invitation.as_mut().unwrap();
        assert_eq!(
            invite_acct.managed_account_type().address_pools()[0].highest_generated(),
            Some(5),
            "contiguous authoritative snapshot entry at index 5 must be preserved"
        );
        assert_eq!(invite_acct.next_address(None).unwrap(), invite[5].address);

        // Corrupting the sparse row must still fail validation.
        conn.execute(
            "UPDATE core_address_pool SET script = ?1 \
             WHERE wallet_id = ?2 AND account_type = 'asset_lock_address_topup' \
               AND address_index = 8",
            params![
                hex::decode(format!("76a914{}88ac", "42".repeat(20))).unwrap(),
                wallet.wallet_id.as_slice(),
            ],
        )
        .unwrap();
        let mut fresh = ManagedWalletInfo::from_wallet(&wallet, 0);
        let err = restore_pools(
            &conn,
            &wallet.wallet_id,
            &wallet,
            &mut fresh,
            &[],
            true,
            &LoadCtx::strict(),
        )
        .expect_err("a corrupt sparse row must still be refused");
        assert!(
            matches!(
                err,
                WalletStorageError::BlobDecode { reason }
                    if reason == "core pool row conflicts with its derived address or key"
            ),
            "unexpected error: {err:?}"
        );
    }

    #[test]
    fn should_advance_funding_frontier_only_for_connected_confirmed_credits() {
        use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
        use key_wallet::wallet::{
            initialization::WalletAccountCreationOptions, ManagedWalletInfo, Wallet,
        };

        let wallet = Wallet::new_random(
            dashcore::Network::Testnet,
            WalletAccountCreationOptions::Default,
        )
        .unwrap();
        let mut info = ManagedWalletInfo::from_wallet(&wallet, 0);
        let key_source = wallet.key_source_for_account(AccountType::AssetLockAddressTopUp);
        let account = info.accounts.asset_lock_address_topup.as_mut().unwrap();
        let pool = &mut account.managed_account_type_mut().address_pools_mut()[0];

        // Mark indices 1..=4 locally Used while leaving index 0 Available (stale).
        // Confirming only index 0 must mark index 0 Used and unlock index 5 ONLY
        // (not 6..=9 from local Used 1..=4). A sparse unconnected credit at index 12
        // must not be reached.
        let mut probe = pool.clone();
        probe.generate_addresses(8, &key_source).unwrap();
        let addr0 = probe.addresses()[&0].address.clone();
        let addr12 = probe.addresses()[&12].address.clone();
        for idx in 1..5u32 {
            let addr = pool.addresses()[&idx].address.clone();
            assert!(pool.mark_used(&addr));
        }

        let records = vec![
            make_asset_lock_record(1, &[&addr0], in_block_ctx(100, 100, Some(0))),
            make_asset_lock_record(2, &[&addr12], in_block_ctx(101, 101, Some(0))),
        ];
        let history = CreditProofHistory::from_records(&records, dashcore::Network::Testnet);
        extend_funding_pool_from_confirmed_credits(pool, &key_source, &history).unwrap();
        protect_known_used_credits(pool, &history);

        assert!(
            pool.addresses()[&0].is_used(),
            "confirmed index 0 must be marked Used"
        );
        assert_eq!(
            pool.highest_generated(),
            Some(5),
            "only index 0 confirmed => frontier is 0 + 5 = 5, never extended by local Used 1..=4 or sparse 12"
        );
        assert!(pool.addresses()[&5].is_available());
    }

    #[test]
    fn should_preserve_v027_credit_evidence_without_advancing_funding_frontier_alone() {
        use dashcore::transaction::special_transaction::asset_lock::AssetLockPayload;
        use dashcore::transaction::TransactionPayload;
        use dashcore::{BlockHash, ScriptBuf, TxOut};
        use key_wallet::account::StandardAccountType;
        use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
        use key_wallet::managed_account::transaction_record::TransactionDirection;
        use key_wallet::transaction_checking::{BlockInfo, TransactionContext, TransactionType};
        use key_wallet::wallet::{
            initialization::WalletAccountCreationOptions, ManagedWalletInfo, Wallet,
        };
        use platform_wallet::test_support::core_fixtures::{outside, pay, spend_of};

        let mut conn = migrated_conn();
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

        let initial_info = ManagedWalletInfo::from_wallet(&wallet, 0);
        let initial_pool = initial_info
            .accounts
            .asset_lock_address_topup
            .as_ref()
            .unwrap()
            .managed_account_type()
            .address_pools()[0];
        let stored = AccountAddressPoolEntry {
            account_type: AccountType::AssetLockAddressTopUp,
            pool_type: initial_pool.pool_type(),
            addresses: initial_pool.addresses().values().cloned().collect(),
        };
        let tx = conn.transaction().unwrap();
        apply_pools(&tx, &wallet.wallet_id, &[stored]).unwrap();
        tx.commit().unwrap();

        let mut probe = initial_pool.clone();
        probe
            .generate_addresses(
                1,
                &wallet.key_source_for_account(AccountType::AssetLockAddressTopUp),
            )
            .unwrap();
        let addrs: Vec<dashcore::Address> = (0..6u32)
            .map(|idx| probe.addresses()[&idx].address.clone())
            .collect();
        let pool_type = pool_type_to_i64(initial_pool.pool_type());

        // Populate V027 evidence: 0..=4 Used, 5 Reserved { at: 7777 }.
        for (idx, addr) in (0u32..5).zip(&addrs[..5]) {
            conn.execute(
                "INSERT INTO core_credit_key_evidence \
                    (wallet_id, script_pubkey, account_type, account_index, key_class, \
                     pool_type, address_index, state) \
                 VALUES (?1, ?2, 'asset_lock_address_topup', 0, 0, ?3, ?4, 2)",
                params![
                    wallet.wallet_id.as_slice(),
                    addr.script_pubkey().as_bytes(),
                    pool_type,
                    i64::from(idx),
                ],
            )
            .unwrap();
        }
        conn.execute(
            "INSERT INTO core_credit_key_evidence \
                (wallet_id, script_pubkey, account_type, account_index, key_class, \
                 pool_type, address_index, state, reserved_at) \
             VALUES (?1, ?2, 'asset_lock_address_topup', 0, 0, ?3, 5, 1, 7777)",
            params![
                wallet.wallet_id.as_slice(),
                addrs[5].script_pubkey().as_bytes(),
                pool_type,
            ],
        )
        .unwrap();

        let confirmed_lock = |idx: u8, credit_addr: &dashcore::Address| {
            let mut lock = spend_of(
                &[outside(20 + idx)],
                vec![TxOut {
                    value: 60_000,
                    script_pubkey: ScriptBuf::new_op_return(&[]),
                }],
            );
            lock.version = 3;
            lock.special_transaction_payload = Some(TransactionPayload::AssetLockPayloadType(
                AssetLockPayload::new(vec![pay(60_000, credit_addr)]),
            ));
            let height = 100 + u32::from(idx);
            TransactionRecord::new(
                lock,
                AccountType::Standard {
                    index: ChildIndex::ZERO,
                    standard_account_type: StandardAccountType::BIP44Account,
                },
                TransactionContext::InBlock(BlockInfo::new(
                    height,
                    BlockHash::all_zeros(),
                    1_000 + u32::from(idx),
                )),
                TransactionType::AssetLock,
                TransactionDirection::Internal,
                Vec::new(),
                Vec::new(),
                -60_000,
            )
        };

        // 1. V027 rows alone (no confirmed records) overlay in-window 0..=4
        //    and keep unreached V027 index 5 off the live issuance pool while
        //    propagating its floor guard.
        let mut info_no_records = ManagedWalletInfo::from_wallet(&wallet, 0);
        let restored_no_records = restore_pools(
            &conn,
            &wallet.wallet_id,
            &wallet,
            &mut info_no_records,
            &[],
            true,
            &LoadCtx::strict(),
        )
        .unwrap();
        let pool_no_records = &info_no_records
            .accounts
            .asset_lock_address_topup
            .as_ref()
            .unwrap()
            .managed_account_type()
            .address_pools()[0];
        for idx in 0..5u32 {
            assert!(pool_no_records.addresses()[&idx].is_used());
        }
        assert!(
            !pool_no_records.addresses().contains_key(&5),
            "unconfirmed V027 index 5 must stay off the live issuance pool"
        );
        assert_eq!(
            pool_no_records.highest_generated(),
            Some(4),
            "V027 rows alone must never advance the funding gap window"
        );
        assert_eq!(
            restored_no_records.funding_issuance_floors,
            BTreeMap::from([(AccountType::AssetLockAddressTopUp, 5)]),
            "unreached V027 Reserved row at 5 must propagate its funding issuance floor"
        );

        // 2. Confirmed records for 0..=4 unlock 5..=9 while preserving V027 Reserved
        //    at 5 and clearing the floor; unconfirmed V027 Reserved at 5 must not
        //    advance the frontier to 10.
        let records_0_to_4: Vec<TransactionRecord> = (0u8..5)
            .zip(&addrs[..5])
            .map(|(idx, addr)| confirmed_lock(idx, addr))
            .collect();
        let mut info_confirmed_5 = ManagedWalletInfo::from_wallet(&wallet, 0);
        let restored_confirmed_5 = restore_pools(
            &conn,
            &wallet.wallet_id,
            &wallet,
            &mut info_confirmed_5,
            &records_0_to_4,
            true,
            &LoadCtx::strict(),
        )
        .unwrap();
        assert!(restored_confirmed_5.funding_issuance_floors.is_empty());
        let pool_confirmed_5 = &info_confirmed_5
            .accounts
            .asset_lock_address_topup
            .as_ref()
            .unwrap()
            .managed_account_type()
            .address_pools()[0];
        for idx in 0..5u32 {
            assert!(pool_confirmed_5.addresses()[&idx].is_used());
        }
        assert_eq!(
            pool_confirmed_5.addresses()[&5].state,
            AddressState::Reserved { at: 7777 },
            "V027 Reserved state on index 5 must survive confirmed-credit extension of 0..=4"
        );
        assert_eq!(
            pool_confirmed_5.highest_generated(),
            Some(9),
            "confirmed 0..=4 unlock 5..=9, and unconfirmed V027 index 5 must not unlock 10"
        );
        for idx in 6..=9u32 {
            assert!(pool_confirmed_5.addresses()[&idx].is_available());
        }

        // 3. Confirming index 5 on chain monotonically upgrades V027 Reserved -> Used
        //    and advances the frontier to 5 + 5 = 10.
        let mut records_0_to_5 = records_0_to_4;
        records_0_to_5.push(confirmed_lock(5, &addrs[5]));
        let mut info_confirmed_6 = ManagedWalletInfo::from_wallet(&wallet, 0);
        let restored_confirmed_6 = restore_pools(
            &conn,
            &wallet.wallet_id,
            &wallet,
            &mut info_confirmed_6,
            &records_0_to_5,
            true,
            &LoadCtx::strict(),
        )
        .unwrap();
        assert!(restored_confirmed_6.funding_issuance_floors.is_empty());
        let pool_confirmed_6 = &info_confirmed_6
            .accounts
            .asset_lock_address_topup
            .as_ref()
            .unwrap()
            .managed_account_type()
            .address_pools()[0];
        assert!(
            pool_confirmed_6.addresses()[&5].is_used(),
            "confirmed credit on index 5 must monotonically upgrade V027 Reserved to Used"
        );
        assert_eq!(pool_confirmed_6.highest_generated(), Some(10));
        assert!(pool_confirmed_6.addresses()[&10].is_available());
    }

    fn make_asset_lock_record(
        tag: u8,
        credit_addresses: &[&dashcore::Address],
        context: key_wallet::transaction_checking::TransactionContext,
    ) -> TransactionRecord {
        use dashcore::blockdata::transaction::special_transaction::asset_lock::AssetLockPayload;
        use dashcore::blockdata::transaction::TransactionPayload;
        use dashcore::{OutPoint, ScriptBuf, Transaction, TxIn, TxOut};
        use key_wallet::managed_account::transaction_record::TransactionDirection;
        use key_wallet::transaction_checking::TransactionType;

        let credit_outputs: Vec<TxOut> = credit_addresses
            .iter()
            .map(|addr| TxOut {
                value: 60_000,
                script_pubkey: addr.script_pubkey(),
            })
            .collect();
        let tx = Transaction {
            version: 3,
            lock_time: 0,
            input: vec![TxIn {
                previous_output: OutPoint::new(
                    dashcore::Txid::from_byte_array([tag; 32]),
                    u32::from(tag),
                ),
                ..Default::default()
            }],
            output: vec![TxOut {
                value: 60_000 * credit_outputs.len() as u64,
                script_pubkey: ScriptBuf::new_op_return(&[]),
            }],
            special_transaction_payload: Some(TransactionPayload::AssetLockPayloadType(
                AssetLockPayload::new(credit_outputs),
            )),
        };
        TransactionRecord::new(
            tx,
            AccountType::AssetLockAddressTopUp,
            context,
            TransactionType::AssetLock,
            TransactionDirection::Internal,
            Vec::new(),
            Vec::new(),
            0,
        )
    }

    fn in_block_ctx(
        height: u32,
        hash_byte: u8,
        position: Option<u32>,
    ) -> key_wallet::transaction_checking::TransactionContext {
        use dashcore::BlockHash;
        use key_wallet::transaction_checking::{BlockInfo, TransactionContext};

        let info = BlockInfo::new(height, BlockHash::from_byte_array([hash_byte; 32]), height);
        let info = match position {
            Some(pos) => info.with_position(pos),
            None => info,
        };
        TransactionContext::InBlock(info)
    }

    fn topup_fixture() -> (
        rusqlite::Connection,
        key_wallet::wallet::Wallet,
        key_wallet::wallet::ManagedWalletInfo,
        Vec<dashcore::Address>,
    ) {
        use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
        use key_wallet::wallet::{
            initialization::WalletAccountCreationOptions, ManagedWalletInfo, Wallet,
        };

        let conn = migrated_conn();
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
        let info = ManagedWalletInfo::from_wallet(&wallet, 0);
        let key_source = wallet.key_source_for_account(AccountType::AssetLockAddressTopUp);
        let mut probe = info
            .accounts
            .asset_lock_address_topup
            .as_ref()
            .unwrap()
            .managed_account_type()
            .address_pools()[0]
            .clone();
        probe.generate_addresses(16, &key_source).unwrap();
        let addrs = (0..20u32)
            .map(|idx| probe.addresses()[&idx].address.clone())
            .collect();
        (conn, wallet, info, addrs)
    }

    #[test]
    fn should_not_join_older_out_of_window_credit_with_later_in_window_credit_and_still_protect_it()
    {
        use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;

        let (conn, wallet, mut info, addrs) = topup_fixture();
        // Older block 100 pays out-of-window index 5; later block 101 pays in-window index 0.
        let records = vec![
            make_asset_lock_record(1, &[&addrs[5]], in_block_ctx(100, 100, Some(0))),
            make_asset_lock_record(2, &[&addrs[0]], in_block_ctx(101, 101, Some(0))),
        ];
        restore_pools(
            &conn,
            &wallet.wallet_id,
            &wallet,
            &mut info,
            &records,
            true,
            &LoadCtx::strict(),
        )
        .unwrap();

        let pool = &info
            .accounts
            .asset_lock_address_topup
            .as_ref()
            .unwrap()
            .managed_account_type()
            .address_pools()[0];
        assert_eq!(
            pool.highest_generated(),
            Some(5),
            "older out-of-window credit at height 100 must not join later height 101 to reach index 10"
        );
        assert!(pool.addresses()[&0].is_used());
        assert!(
            pool.addresses()[&5].is_used(),
            "historical out-of-window index 5 must still be marked Used once reachable"
        );

        // Adding a later in-window credit at height 102 (index 1) extends to 6, skipping protected 5.
        let (conn2, wallet2, mut info2, addrs2) = topup_fixture();
        let records2 = vec![
            make_asset_lock_record(1, &[&addrs2[5]], in_block_ctx(100, 100, Some(0))),
            make_asset_lock_record(2, &[&addrs2[0]], in_block_ctx(101, 101, Some(0))),
            make_asset_lock_record(3, &[&addrs2[1]], in_block_ctx(102, 102, Some(0))),
        ];
        restore_pools(
            &conn2,
            &wallet2.wallet_id,
            &wallet2,
            &mut info2,
            &records2,
            true,
            &LoadCtx::strict(),
        )
        .unwrap();
        let pool2 = &info2
            .accounts
            .asset_lock_address_topup
            .as_ref()
            .unwrap()
            .managed_account_type()
            .address_pools()[0];
        assert_eq!(pool2.highest_generated(), Some(6));
        assert!(pool2.addresses()[&5].is_used());
        assert!(pool2.addresses()[&6].is_available());
    }

    #[test]
    fn should_handle_same_height_multiple_txs_safely_with_and_without_positions() {
        use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;

        // 1. Order unavailable (`position: None`): safe for any real order & permutation-invariant.
        for reversed in [false, true] {
            let (conn, wallet, mut info, addrs) = topup_fixture();
            let mut records = vec![
                make_asset_lock_record(10, &[&addrs[0]], in_block_ctx(100, 100, None)),
                make_asset_lock_record(11, &[&addrs[5]], in_block_ctx(100, 100, None)),
            ];
            if reversed {
                records.reverse();
            }
            restore_pools(
                &conn,
                &wallet.wallet_id,
                &wallet,
                &mut info,
                &records,
                true,
                &LoadCtx::strict(),
            )
            .unwrap();
            let pool = &info
                .accounts
                .asset_lock_address_topup
                .as_ref()
                .unwrap()
                .managed_account_type()
                .address_pools()[0];
            assert_eq!(
                pool.highest_generated(),
                Some(5),
                "unordered same-height txs must use block-start frontier (reversed={reversed})"
            );
            assert!(pool.addresses()[&0].is_used());
            assert!(
                pool.addresses()[&5].is_used(),
                "unlinked same-height credit at index 5 must still be protected once reachable"
            );
        }

        // 2. Order unavailable, both in block-start window (0 and 3 <= 4): frontier advances to 3 + 5 = 8.
        {
            let (conn, wallet, mut info, addrs) = topup_fixture();
            let records = vec![
                make_asset_lock_record(12, &[&addrs[0]], in_block_ctx(100, 100, None)),
                make_asset_lock_record(13, &[&addrs[3]], in_block_ctx(100, 100, None)),
            ];
            restore_pools(
                &conn,
                &wallet.wallet_id,
                &wallet,
                &mut info,
                &records,
                true,
                &LoadCtx::strict(),
            )
            .unwrap();
            let pool = &info
                .accounts
                .asset_lock_address_topup
                .as_ref()
                .unwrap()
                .managed_account_type()
                .address_pools()[0];
            assert_eq!(pool.highest_generated(), Some(8));
            assert!(pool.addresses()[&0].is_used());
            assert!(pool.addresses()[&3].is_used());
        }

        // 3. Duplicate positions or differing block hashes at same height fall back to block-start frontier.
        for (hash_b, pos_b) in [(100u8, Some(0u32)), (101u8, Some(1u32))] {
            let (conn, wallet, mut info, addrs) = topup_fixture();
            let records = vec![
                make_asset_lock_record(14, &[&addrs[0]], in_block_ctx(100, 100, Some(0))),
                make_asset_lock_record(15, &[&addrs[5]], in_block_ctx(100, hash_b, pos_b)),
            ];
            restore_pools(
                &conn,
                &wallet.wallet_id,
                &wallet,
                &mut info,
                &records,
                true,
                &LoadCtx::strict(),
            )
            .unwrap();
            let pool = &info
                .accounts
                .asset_lock_address_topup
                .as_ref()
                .unwrap()
                .managed_account_type()
                .address_pools()[0];
            assert_eq!(pool.highest_generated(), Some(5));
            assert!(pool.addresses()[&5].is_used());
        }

        // 4. True persisted distinct positions in same block: forward order chains, reverse stops at 5.
        {
            let (conn, wallet, mut info, addrs) = topup_fixture();
            // Supplied out of position order to prove sorting by true persisted position.
            let records = vec![
                make_asset_lock_record(16, &[&addrs[5]], in_block_ctx(100, 100, Some(2))),
                make_asset_lock_record(17, &[&addrs[0]], in_block_ctx(100, 100, Some(1))),
            ];
            restore_pools(
                &conn,
                &wallet.wallet_id,
                &wallet,
                &mut info,
                &records,
                true,
                &LoadCtx::strict(),
            )
            .unwrap();
            let pool = &info
                .accounts
                .asset_lock_address_topup
                .as_ref()
                .unwrap()
                .managed_account_type()
                .address_pools()[0];
            assert_eq!(
                pool.highest_generated(),
                Some(10),
                "true persisted forward positions (1 then 2) must chain 0 -> 5 -> 10"
            );
            assert!(pool.addresses()[&0].is_used());
            assert!(pool.addresses()[&5].is_used());
        }
        {
            let (conn, wallet, mut info, addrs) = topup_fixture();
            let records = vec![
                make_asset_lock_record(18, &[&addrs[5]], in_block_ctx(100, 100, Some(1))),
                make_asset_lock_record(19, &[&addrs[0]], in_block_ctx(100, 100, Some(2))),
            ];
            restore_pools(
                &conn,
                &wallet.wallet_id,
                &wallet,
                &mut info,
                &records,
                true,
                &LoadCtx::strict(),
            )
            .unwrap();
            let pool = &info
                .accounts
                .asset_lock_address_topup
                .as_ref()
                .unwrap()
                .managed_account_type()
                .address_pools()[0];
            assert_eq!(
                pool.highest_generated(),
                Some(5),
                "reverse persisted positions (5 at pos 1, 0 at pos 2) must not advance past 5"
            );
            assert!(pool.addresses()[&0].is_used());
            assert!(pool.addresses()[&5].is_used());
        }
    }

    #[test]
    fn should_rediscover_chained_credit_outputs_within_a_single_transaction() {
        use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;

        let (conn, wallet, mut info, addrs) = topup_fixture();
        // Reverse credit output order within one tx: mirrors key-wallet's `use_addresses_until_settled`.
        let records = vec![make_asset_lock_record(
            20,
            &[&addrs[10], &addrs[5], &addrs[0]],
            in_block_ctx(100, 100, None),
        )];
        restore_pools(
            &conn,
            &wallet.wallet_id,
            &wallet,
            &mut info,
            &records,
            true,
            &LoadCtx::strict(),
        )
        .unwrap();
        let pool = &info
            .accounts
            .asset_lock_address_topup
            .as_ref()
            .unwrap()
            .managed_account_type()
            .address_pools()[0];
        assert_eq!(pool.highest_generated(), Some(15));
        for idx in [0, 5, 10] {
            assert!(pool.addresses()[&idx].is_used());
        }
        assert!(pool.addresses()[&15].is_available());

        // Single tx paying [0, 6] cannot bridge gap 5 (0 + 5 = 5 < 6).
        let (conn2, wallet2, mut info2, addrs2) = topup_fixture();
        let records2 = vec![make_asset_lock_record(
            21,
            &[&addrs2[0], &addrs2[6]],
            in_block_ctx(100, 100, None),
        )];
        restore_pools(
            &conn2,
            &wallet2.wallet_id,
            &wallet2,
            &mut info2,
            &records2,
            true,
            &LoadCtx::strict(),
        )
        .unwrap();
        let pool2 = &info2
            .accounts
            .asset_lock_address_topup
            .as_ref()
            .unwrap()
            .managed_account_type()
            .address_pools()[0];
        assert_eq!(pool2.highest_generated(), Some(5));
        assert!(pool2.addresses()[&0].is_used());
        assert!(!pool2.addresses().contains_key(&6));
    }

    #[test]
    fn should_handle_repeat_credits_duplicate_records_and_unconfirmed_protection() {
        use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
        use key_wallet::transaction_checking::TransactionContext;

        // 1. Repeat credit to index 5 at a later in-window height advances to 10.
        {
            let (conn, wallet, mut info, addrs) = topup_fixture();
            let records = vec![
                make_asset_lock_record(30, &[&addrs[5]], in_block_ctx(100, 100, Some(0))),
                make_asset_lock_record(31, &[&addrs[0]], in_block_ctx(101, 101, Some(0))),
                make_asset_lock_record(32, &[&addrs[5]], in_block_ctx(102, 102, Some(0))),
            ];
            restore_pools(
                &conn,
                &wallet.wallet_id,
                &wallet,
                &mut info,
                &records,
                true,
                &LoadCtx::strict(),
            )
            .unwrap();
            let pool = &info
                .accounts
                .asset_lock_address_topup
                .as_ref()
                .unwrap()
                .managed_account_type()
                .address_pools()[0];
            assert_eq!(
                pool.highest_generated(),
                Some(10),
                "later repeat credit to index 5 (now in-window) must advance frontier to 10"
            );
            assert!(pool.addresses()[&5].is_used());
        }

        // 2. Repeated credits to index 0, duplicate records for same txid, and repeated restore_pools
        //    must stay idempotent at frontier 5.
        {
            let (conn, wallet, mut info, addrs) = topup_fixture();
            let rec = make_asset_lock_record(33, &[&addrs[0]], in_block_ctx(100, 100, Some(0)));
            let records = vec![
                rec.clone(),
                rec,
                make_asset_lock_record(34, &[&addrs[0]], in_block_ctx(101, 101, Some(0))),
            ];
            for round in 1..=2 {
                restore_pools(
                    &conn,
                    &wallet.wallet_id,
                    &wallet,
                    &mut info,
                    &records,
                    true,
                    &LoadCtx::strict(),
                )
                .unwrap();
                let pool = &info
                    .accounts
                    .asset_lock_address_topup
                    .as_ref()
                    .unwrap()
                    .managed_account_type()
                    .address_pools()[0];
                assert_eq!(pool.highest_generated(), Some(5), "round {round}");
            }
        }

        // 3. Stored reservation at index 2 (even with a mempool record) stays Reserved and
        //    never advances discovery; an unconfirmed credit at index 5 protects index 5 as
        //    Used once reachable without advancing discovery to 10.
        {
            let (mut conn, wallet, mut info, addrs) = topup_fixture();
            let mut stored_entries: Vec<AddressInfo> = info
                .accounts
                .asset_lock_address_topup
                .as_ref()
                .unwrap()
                .managed_account_type()
                .address_pools()[0]
                .addresses()
                .values()
                .cloned()
                .collect();
            stored_entries[2].state = AddressState::Reserved { at: 42 };
            let tx = conn.transaction().unwrap();
            apply_pools(
                &tx,
                &wallet.wallet_id,
                &[AccountAddressPoolEntry {
                    account_type: AccountType::AssetLockAddressTopUp,
                    pool_type: AddressPoolType::Absent,
                    addresses: stored_entries,
                }],
            )
            .unwrap();
            tx.commit().unwrap();

            let records = vec![
                make_asset_lock_record(35, &[&addrs[2]], TransactionContext::Mempool),
                make_asset_lock_record(38, &[&addrs[5]], TransactionContext::Mempool),
                make_asset_lock_record(36, &[&addrs[0]], in_block_ctx(101, 101, Some(0))),
                make_asset_lock_record(37, &[&addrs[1]], in_block_ctx(102, 102, Some(0))),
            ];
            restore_pools(
                &conn,
                &wallet.wallet_id,
                &wallet,
                &mut info,
                &records,
                true,
                &LoadCtx::strict(),
            )
            .unwrap();
            let pool = &info
                .accounts
                .asset_lock_address_topup
                .as_ref()
                .unwrap()
                .managed_account_type()
                .address_pools()[0];
            assert_eq!(pool.highest_generated(), Some(6));
            assert_eq!(
                pool.addresses()[&2].reserved_at(),
                Some(42),
                "mempool record must not overwrite an existing reservation"
            );
            assert!(
                pool.addresses()[&5].is_used(),
                "unconfirmed credit at index 5 must be marked Used once reachable without advancing frontier"
            );
            assert!(pool.addresses()[&6].is_available());
        }
    }

    #[test]
    fn should_combine_sparse_finalize_and_credit_protection_across_repeated_restores() {
        use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
        use key_wallet::transaction_checking::TransactionContext;

        // 1. Deferred sparse Reserved row at 8 + mempool credit at 8 + older tx-only
        //    confirmed credit at 6 + later confirmed 0..=4 (frontier 9):
        //    finalize must overlay Reserved 8 before protect_known_used_credits so the
        //    unconfirmed credit does not clobber the reservation, and older height-100
        //    credit at 6 stays protected without chaining past 9.
        {
            let (mut conn, wallet, mut info, addrs) = topup_fixture();
            let key_source = wallet.key_source_for_account(AccountType::AssetLockAddressTopUp);
            let mut probe = info
                .accounts
                .asset_lock_address_topup
                .as_ref()
                .unwrap()
                .managed_account_type()
                .address_pools()[0]
                .clone();
            probe.generate_addresses(5, &key_source).unwrap();
            let mut stored: Vec<AddressInfo> = (0..5u32)
                .map(|idx| {
                    let mut entry = probe.addresses()[&idx].clone();
                    entry.state = AddressState::Used;
                    entry
                })
                .collect();
            let mut sparse_reserved = probe.addresses()[&8].clone();
            sparse_reserved.state = AddressState::Reserved { at: 77 };
            stored.push(sparse_reserved);
            let tx = conn.transaction().unwrap();
            apply_pools(
                &tx,
                &wallet.wallet_id,
                &[AccountAddressPoolEntry {
                    account_type: AccountType::AssetLockAddressTopUp,
                    pool_type: AddressPoolType::Absent,
                    addresses: stored,
                }],
            )
            .unwrap();
            tx.commit().unwrap();

            let mut records = vec![
                make_asset_lock_record(40, &[&addrs[6]], in_block_ctx(100, 100, Some(0))),
                make_asset_lock_record(41, &[&addrs[8]], TransactionContext::Mempool),
            ];
            for idx in 0..5u32 {
                records.push(make_asset_lock_record(
                    42 + idx as u8,
                    &[&addrs[idx as usize]],
                    in_block_ctx(101 + idx, 101 + idx as u8, Some(0)),
                ));
            }
            for round in 1..=2 {
                let restored = restore_pools(
                    &conn,
                    &wallet.wallet_id,
                    &wallet,
                    &mut info,
                    &records,
                    true,
                    &LoadCtx::strict(),
                )
                .unwrap();
                assert!(restored.funding_issuance_floors.is_empty(), "round {round}");
                let pool = &info
                    .accounts
                    .asset_lock_address_topup
                    .as_ref()
                    .unwrap()
                    .managed_account_type()
                    .address_pools()[0];
                assert_eq!(pool.highest_generated(), Some(9), "round {round}");
                assert!(pool.addresses()[&6].is_used(), "round {round}");
                assert_eq!(
                    pool.addresses()[&8].reserved_at(),
                    Some(77),
                    "deferred sparse reservation must survive mempool credit (round {round})"
                );
                assert!(pool.addresses()[&9].is_available(), "round {round}");
            }
        }

        // 2. Deferred sparse Available row at 6 (no row at 5) + older confirmed credit
        //    at 6 (height 100) + later confirmed 1..=2 (heights 101..=102, frontier 7):
        //    deferred Available snapshot must not erase confirmed proof at 6, and
        //    repeated restore_pools must keep index 5 Available and frontier at 7.
        {
            let (mut conn, wallet, mut info, addrs) = topup_fixture();
            let key_source = wallet.key_source_for_account(AccountType::AssetLockAddressTopUp);
            let mut probe = info
                .accounts
                .asset_lock_address_topup
                .as_ref()
                .unwrap()
                .managed_account_type()
                .address_pools()[0]
                .clone();
            probe.generate_addresses(3, &key_source).unwrap();
            let mut stored: Vec<AddressInfo> = (0..5u32)
                .map(|idx| probe.addresses()[&idx].clone())
                .collect();
            stored.push(probe.addresses()[&6].clone());
            let tx = conn.transaction().unwrap();
            apply_pools(
                &tx,
                &wallet.wallet_id,
                &[AccountAddressPoolEntry {
                    account_type: AccountType::AssetLockAddressTopUp,
                    pool_type: AddressPoolType::Absent,
                    addresses: stored,
                }],
            )
            .unwrap();
            tx.commit().unwrap();

            let records = vec![
                make_asset_lock_record(50, &[&addrs[6]], in_block_ctx(100, 100, Some(0))),
                make_asset_lock_record(51, &[&addrs[1]], in_block_ctx(101, 101, Some(0))),
                make_asset_lock_record(52, &[&addrs[2]], in_block_ctx(102, 102, Some(0))),
            ];
            for round in 1..=2 {
                let restored = restore_pools(
                    &conn,
                    &wallet.wallet_id,
                    &wallet,
                    &mut info,
                    &records,
                    true,
                    &LoadCtx::strict(),
                )
                .unwrap();
                assert!(restored.funding_issuance_floors.is_empty(), "round {round}");
                let pool = &info
                    .accounts
                    .asset_lock_address_topup
                    .as_ref()
                    .unwrap()
                    .managed_account_type()
                    .address_pools()[0];
                assert_eq!(pool.highest_generated(), Some(7), "round {round}");
                assert!(pool.addresses()[&5].is_available(), "round {round}");
                assert!(
                    pool.addresses()[&6].is_used(),
                    "confirmed out-of-window credit at deferred Available row 6 must be protected (round {round})"
                );
                assert!(pool.addresses()[&7].is_available(), "round {round}");
            }
        }
    }

    #[test]
    fn should_combine_sparse_pool_and_v027_evidence_floors_without_double_counting() {
        use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
        use key_wallet::wallet::ManagedWalletInfo;

        let (mut conn, wallet, mut info, addrs) = topup_fixture();
        let key_source = wallet.key_source_for_account(AccountType::AssetLockAddressTopUp);
        let mut probe = info
            .accounts
            .asset_lock_address_topup
            .as_ref()
            .unwrap()
            .managed_account_type()
            .address_pools()[0]
            .clone();
        probe.generate_addresses(10, &key_source).unwrap();
        let pool_type = pool_type_to_i64(probe.pool_type());

        // Sparse core_address_pool: 0..=4 Used, 7 Used, 8 Reserved.
        let mut stored: Vec<AddressInfo> = (0..5u32)
            .map(|idx| {
                let mut e = probe.addresses()[&idx].clone();
                e.state = AddressState::Used;
                e
            })
            .collect();
        let mut sparse_used = probe.addresses()[&7].clone();
        sparse_used.state = AddressState::Used;
        let mut sparse_reserved = probe.addresses()[&8].clone();
        sparse_reserved.state = AddressState::Reserved { at: 555 };
        stored.push(sparse_used.clone());
        stored.push(sparse_reserved);
        {
            let tx = conn.transaction().unwrap();
            apply_pools(
                &tx,
                &wallet.wallet_id,
                &[AccountAddressPoolEntry {
                    account_type: AccountType::AssetLockAddressTopUp,
                    pool_type: AddressPoolType::Absent,
                    addresses: stored,
                }],
            )
            .unwrap();
            tx.commit().unwrap();
        }

        // V027 evidence: in-ceiling Reserved at 9 (higher than pool's 8),
        // in-ceiling Used at 6 (lower than 8/9), plus orphan IdentityTopUp[2] at 14.
        conn.execute(
            "INSERT INTO core_credit_key_evidence \
                (wallet_id, script_pubkey, account_type, account_index, key_class, \
                 pool_type, address_index, state, reserved_at) \
             VALUES (?1, ?2, 'asset_lock_address_topup', 0, 0, ?3, 9, 1, 999)",
            params![
                wallet.wallet_id.as_slice(),
                addrs[9].script_pubkey().as_bytes(),
                pool_type,
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO core_credit_key_evidence \
                (wallet_id, script_pubkey, account_type, account_index, key_class, \
                 pool_type, address_index, state) \
             VALUES (?1, ?2, 'asset_lock_address_topup', 0, 0, ?3, 6, 2)",
            params![
                wallet.wallet_id.as_slice(),
                addrs[6].script_pubkey().as_bytes(),
                pool_type,
            ],
        )
        .unwrap();
        let orphan_script = dashcore::Address::new(
            dashcore::Network::Testnet,
            dashcore::address::Payload::PubkeyHash(dashcore::PubkeyHash::from_byte_array(
                [0x33; 20],
            )),
        )
        .script_pubkey();
        conn.execute(
            "INSERT INTO core_credit_key_evidence \
                (wallet_id, script_pubkey, account_type, account_index, key_class, \
                 pool_type, address_index, state) \
             VALUES (?1, ?2, 'identity_topup', 2, 0, 2, 14, 2)",
            params![wallet.wallet_id.as_slice(), orphan_script.as_bytes()],
        )
        .unwrap();

        let orphan_topup = AccountType::IdentityTopUp {
            registration_index: ChildIndex::new_const(2),
        };
        let ctx = LoadCtx::strict();
        let restored = restore_pools(
            &conn,
            &wallet.wallet_id,
            &wallet,
            &mut info,
            &[],
            true,
            &ctx,
        )
        .unwrap();
        assert!(
            !ctx.degradation().degraded,
            "combined sparse pool + V027 reservations must account cleanly: {:?}",
            ctx.degradation().by_site
        );
        assert_eq!(
            restored.funding_issuance_floors,
            BTreeMap::from([(AccountType::AssetLockAddressTopUp, 9), (orphan_topup, 14),])
        );
        assert_eq!(
            restored.deferred_used_funding_addresses,
            vec![(
                sparse_used.address.clone(),
                AccountType::AssetLockAddressTopUp
            )],
            "only deferred core_address_pool Used rows belong in deferred_used_funding_addresses"
        );
        let pool = &info
            .accounts
            .asset_lock_address_topup
            .as_ref()
            .unwrap()
            .managed_account_type()
            .address_pools()[0];
        assert_eq!(pool.highest_generated(), Some(4));

        // Add a beyond-ceiling V027 Used row at 50_000: higher floor must not be lost.
        let far_script = dashcore::Address::new(
            dashcore::Network::Testnet,
            dashcore::address::Payload::PubkeyHash(dashcore::PubkeyHash::from_byte_array(
                [0x44; 20],
            )),
        )
        .script_pubkey();
        conn.execute(
            "INSERT INTO core_credit_key_evidence \
                (wallet_id, script_pubkey, account_type, account_index, key_class, \
                 pool_type, address_index, state) \
             VALUES (?1, ?2, 'asset_lock_address_topup', 0, 0, ?3, 50000, 2)",
            params![
                wallet.wallet_id.as_slice(),
                far_script.as_bytes(),
                pool_type
            ],
        )
        .unwrap();
        let mut info2 = ManagedWalletInfo::from_wallet(&wallet, 0);
        let restored2 = restore_pools(
            &conn,
            &wallet.wallet_id,
            &wallet,
            &mut info2,
            &[],
            true,
            &LoadCtx::strict(),
        )
        .unwrap();
        assert_eq!(
            restored2.funding_issuance_floors,
            BTreeMap::from([
                (AccountType::AssetLockAddressTopUp, 50_000),
                (orphan_topup, 14),
            ])
        );
    }

    #[test]
    fn should_enforce_in_window_v027_occupied_floor_while_preserving_explicit_available_and_chronology(
    ) {
        use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
        use key_wallet::wallet::ManagedWalletInfo;

        let (mut conn, wallet, mut info, addrs) = topup_fixture();
        let pool_type = pool_type_to_i64(
            info.accounts
                .asset_lock_address_topup
                .as_ref()
                .unwrap()
                .managed_account_type()
                .address_pools()[0]
                .pool_type(),
        );

        // 1. V027-only authenticated Reserved at index 4 with no core_address_pool rows:
        //    must close unstored 0..=3, preserve Reserved 4, and keep frontier at 4.
        conn.execute(
            "INSERT INTO core_credit_key_evidence \
                (wallet_id, script_pubkey, account_type, account_index, key_class, \
                 pool_type, address_index, state, reserved_at) \
             VALUES (?1, ?2, 'asset_lock_address_topup', 0, 0, ?3, 4, 1, 777)",
            params![
                wallet.wallet_id.as_slice(),
                addrs[4].script_pubkey().as_bytes(),
                pool_type,
            ],
        )
        .unwrap();
        let restored = restore_pools(
            &conn,
            &wallet.wallet_id,
            &wallet,
            &mut info,
            &[],
            true,
            &LoadCtx::strict(),
        )
        .unwrap();
        assert!(restored.funding_issuance_floors.is_empty());
        let pool = &info
            .accounts
            .asset_lock_address_topup
            .as_ref()
            .unwrap()
            .managed_account_type()
            .address_pools()[0];
        assert_eq!(pool.highest_generated(), Some(4));
        for idx in 0..4u32 {
            assert!(
                pool.addresses()[&idx].is_used(),
                "unstored index {idx} below in-window V027 Reserved at 4 must be closed"
            );
        }
        assert_eq!(
            pool.addresses()[&4].state,
            AddressState::Reserved { at: 777 }
        );

        // 2. Explicitly-restored Available row at index 0 (valid release) must be
        //    preserved while unstored 1..=3 remain closed, and confirmed credit at
        //    index 4 independently extends the frontier to 9 (chronology-only).
        let mut explicit_row0 = pool.addresses()[&0].clone();
        explicit_row0.state = AddressState::Available;
        {
            let tx = conn.transaction().unwrap();
            apply_pools(
                &tx,
                &wallet.wallet_id,
                &[AccountAddressPoolEntry {
                    account_type: AccountType::AssetLockAddressTopUp,
                    pool_type: AddressPoolType::Absent,
                    addresses: vec![explicit_row0],
                }],
            )
            .unwrap();
            tx.commit().unwrap();
        }
        let mut info2 = ManagedWalletInfo::from_wallet(&wallet, 0);
        let records = vec![make_asset_lock_record(
            61,
            &[&addrs[4]],
            in_block_ctx(100, 100, Some(0)),
        )];
        let restored2 = restore_pools(
            &conn,
            &wallet.wallet_id,
            &wallet,
            &mut info2,
            &records,
            true,
            &LoadCtx::strict(),
        )
        .unwrap();
        assert!(restored2.funding_issuance_floors.is_empty());
        let pool2 = &info2
            .accounts
            .asset_lock_address_topup
            .as_ref()
            .unwrap()
            .managed_account_type()
            .address_pools()[0];
        assert_eq!(pool2.highest_generated(), Some(9));
        assert!(
            pool2.addresses()[&0].is_available(),
            "explicitly-restored Available row 0 must be preserved"
        );
        for idx in 1..4u32 {
            assert!(
                pool2.addresses()[&idx].is_used(),
                "unstored index {idx} below V027 occupied index 4 must remain closed"
            );
        }
        assert!(pool2.addresses()[&4].is_used());
        for idx in 5..=9u32 {
            assert!(pool2.addresses()[&idx].is_available());
        }

        // 3. Unauthenticated (script-mismatched) or Available V027 rows at index 4
        //    must not close unstored indices 0..=3.
        conn.execute("DELETE FROM core_address_pool", []).unwrap();
        conn.execute("DELETE FROM core_credit_key_evidence", [])
            .unwrap();
        conn.execute(
            "INSERT INTO core_credit_key_evidence \
                (wallet_id, script_pubkey, account_type, account_index, key_class, \
                 pool_type, address_index, state) \
             VALUES (?1, ?2, 'asset_lock_address_topup', 0, 0, ?3, 4, 2)",
            params![
                wallet.wallet_id.as_slice(),
                addrs[9].script_pubkey().as_bytes(),
                pool_type,
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO core_credit_key_evidence \
                (wallet_id, script_pubkey, account_type, account_index, key_class, \
                 pool_type, address_index, state) \
             VALUES (?1, ?2, 'asset_lock_address_topup', 0, 0, ?3, 4, 0)",
            params![
                wallet.wallet_id.as_slice(),
                addrs[4].script_pubkey().as_bytes(),
                pool_type,
            ],
        )
        .unwrap();
        let mut info3 = ManagedWalletInfo::from_wallet(&wallet, 0);
        restore_pools(
            &conn,
            &wallet.wallet_id,
            &wallet,
            &mut info3,
            &[],
            true,
            &LoadCtx::strict(),
        )
        .unwrap();
        let pool3 = &info3
            .accounts
            .asset_lock_address_topup
            .as_ref()
            .unwrap()
            .managed_account_type()
            .address_pools()[0];
        for idx in 0..=4u32 {
            assert!(
                pool3.addresses()[&idx].is_available(),
                "unauthenticated or Available V027 row must not close index {idx}"
            );
        }
    }
}
