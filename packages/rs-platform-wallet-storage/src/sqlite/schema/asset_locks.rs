//! `asset_locks` table writer + reader.
//!
//! Each row stores the lifecycle status as a string column for direct
//! SQL queries, plus a bincode-serde encoded [`AssetLockEntryWire`] in the
//! `lifecycle_blob` column.
//!
//! `AssetLockEntry.proof`'s `#[serde(tag = "$type")]` enum is rejected by
//! bincode-serde (needs `deserialize_any`), so [`AssetLockEntryWire`]
//! pre-encodes the proof with bincode's native `Encode`/`Decode` and rides
//! the surrounding fields on the serde encoder — mirroring `IdentityKeyWire`
//! in `identity_keys.rs`.

use rusqlite::{params, OptionalExtension, Transaction};
use serde::{Deserialize, Serialize};

use dpp::prelude::AssetLockProof;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
use platform_wallet::changeset::{
    asset_lock_credit_outputs, tracked_asset_lock_matches_credit, AssetLockChangeSet,
    AssetLockCreditAccountingState, SHIELDED_RECIPIENT_SIZE,
};
use platform_wallet::wallet::asset_lock::tracked::AssetLockStatus;
use platform_wallet::wallet::platform_wallet::WalletId;

use crate::sqlite::error::WalletStorageError;
use crate::sqlite::load_ctx::{LoadCtx, LoadSite};
use crate::sqlite::schema::blob;
use crate::sqlite::util::safe_cast::{i64_to_u32, i64_to_u64, u64_to_i64};

use {
    dashcore::{OutPoint, TxOut, Txid},
    platform_wallet::changeset::AssetLockEntry,
    platform_wallet::wallet::asset_lock::tracked::TrackedAssetLock,
    rusqlite::Connection,
    std::collections::{BTreeMap, BTreeSet},
};

use crate::sqlite::schema::blob::impl_persistable_blob;

/// On-disk wire shape for [`AssetLockEntry`]. `proof` rides as a natively
/// bincode-encoded `Option<Vec<u8>>` rather than routing the internally-tagged
/// [`AssetLockProof`] enum through the `bincode::serde` bridge — that bridge
/// cannot service the `deserialize_any` an internally-tagged serde enum needs,
/// which made a `proof: Some(..)` row write-once/read-never (issue #4133).
///
/// Fields 1–7 preserve the historical `AssetLockEntry` order and serde encodings
/// (including the shared `asset_lock_funding_type` adapter) so a pre-fix
/// `proof: None` row decodes byte-identically under this type — no migration
/// needed for those rows. The later operation UUID lives in a separate nullable
/// column so adding it never changes this published bincode layout.
#[derive(Serialize, Deserialize)]
struct AssetLockEntryWire {
    out_point: OutPoint,
    transaction: dashcore::Transaction,
    account_index: u32,
    #[serde(with = "platform_wallet::changeset::serde_adapters::asset_lock_funding_type")]
    funding_type: AssetLockFundingType,
    identity_index: u32,
    amount_duffs: u64,
    status: AssetLockStatus,
    /// Natively bincode-encoded [`AssetLockProof`]; see the type docs.
    proof: Option<Vec<u8>>,
}

// PUBLIC material only: asset-lock lifecycle reaching `lifecycle_blob`.
impl_persistable_blob!(AssetLockEntryWire);

/// Nullable recovery columns read independently of the frozen lifecycle blob.
struct AssetLockRecoveryRow {
    operation_id: Option<Vec<u8>>,
    shielded_recipient: Option<Vec<u8>>,
    lifecycle_blob: Vec<u8>,
}

/// Raw columns read lazily from one `asset_locks` row before decoding so an
/// oversized or mistyped column is never materialized past `SQLITE_LIMIT_LENGTH`.
struct RawCreditLockRow {
    account_index: Option<i64>,
    identity_index: Option<i64>,
    amount_duffs: Option<i64>,
    status: Option<String>,
    lifecycle_blob: Option<Vec<u8>>,
    operation_id: Option<Vec<u8>>,
    operation_id_valid: bool,
    shielded_recipient: Option<Vec<u8>>,
    shielded_recipient_valid: bool,
}

/// Encode an [`AssetLockEntry`] to its on-disk `lifecycle_blob` form via the
/// wire type. Test-only seam so integration tests can forge a lifecycle blob
/// without naming the crate-internal [`AssetLockEntryWire`].
#[cfg(any(test, feature = "__test-helpers"))]
pub fn encode_entry_for_test(entry: &AssetLockEntry) -> Result<Vec<u8>, WalletStorageError> {
    blob::encode(&AssetLockEntryWire::from_entry(entry)?)
}

impl AssetLockEntryWire {
    /// Project an [`AssetLockEntry`] onto its wire shape, pre-encoding the
    /// proof natively (see the type docs).
    fn from_entry(entry: &AssetLockEntry) -> Result<Self, WalletStorageError> {
        let proof = entry
            .proof
            .as_ref()
            .map(|p| bincode::encode_to_vec(p, blob::bounded_config()))
            .transpose()?;
        Ok(Self {
            out_point: entry.out_point,
            transaction: entry.transaction.clone(),
            account_index: entry.account_index,
            funding_type: entry.funding_type,
            identity_index: entry.identity_index,
            amount_duffs: entry.amount_duffs,
            status: entry.status.clone(),
            proof,
        })
    }

    /// Reconstruct the [`AssetLockEntry`], natively decoding the proof.
    /// Rejects trailing bytes past the typed proof length, mirroring
    /// `IdentityKeyWire::into_entry` and the outer `blob::decode` guard.
    fn into_entry(self) -> Result<AssetLockEntry, WalletStorageError> {
        let proof = match self.proof {
            Some(bytes) => {
                let (proof, consumed): (AssetLockProof, usize) =
                    bincode::decode_from_slice(&bytes, blob::bounded_config())?;
                if consumed != bytes.len() {
                    return Err(WalletStorageError::blob_decode(
                        "unexpected trailing bytes in asset_locks proof bincode",
                    ));
                }
                Some(proof)
            }
            None => None,
        };
        Ok(AssetLockEntry {
            out_point: self.out_point,
            transaction: self.transaction,
            account_index: self.account_index,
            funding_type: self.funding_type,
            identity_index: self.identity_index,
            amount_duffs: self.amount_duffs,
            status: self.status,
            proof,
            operation_id: None,
            shielded_recipient: None,
        })
    }
}

pub fn apply(
    tx: &Transaction<'_>,
    wallet_id: &WalletId,
    cs: &AssetLockChangeSet,
) -> Result<(), WalletStorageError> {
    apply_returning_accepted_txids(tx, wallet_id, cs).map(|_| ())
}

/// Apply `cs` and return the transaction IDs of asset-lock rows accepted by the
/// upsert (inserted or updated) or deleted by removal, excluding rows skipped
/// or rejected by terminal lifecycle guards.
pub(crate) fn apply_returning_accepted_txids(
    tx: &Transaction<'_>,
    wallet_id: &WalletId,
    cs: &AssetLockChangeSet,
) -> Result<BTreeSet<Txid>, WalletStorageError> {
    let mut accepted_txids = BTreeSet::new();
    if !cs.asset_locks.is_empty() {
        // The upsert's WHERE clause enforces the one terminal lifecycle
        // rule: a stored `consumed` row is never overwritten by a
        // non-consumed snapshot. Racing writers persist through
        // different paths (the wallet-event adapter's batched drain vs
        // the live flows' synchronous changeset queue), so a stale
        // reconstruction/enrichment snapshot can land AFTER the
        // consumption write — this guard makes that arrival order
        // immaterial. Every other transition is deliberately
        // last-write-wins: non-terminal statuses move both ways (live
        // advances overwrite `recovered_from_chain`, defensive resumes
        // re-enter `broadcast`), so terminality is the only ordering
        // the store can enforce without vetoing legitimate writes.
        // `AssetLockChangeSet::merge` applies the same rule when
        // batches fold before reaching the store.
        let mut stmt = tx.prepare_cached(
            "INSERT INTO asset_locks \
                (wallet_id, outpoint, status, account_index, identity_index, amount_duffs, lifecycle_blob, operation_id, shielded_recipient) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9) \
             ON CONFLICT(wallet_id, outpoint) DO UPDATE SET \
                status = excluded.status, \
                account_index = excluded.account_index, \
                identity_index = excluded.identity_index, \
                amount_duffs = excluded.amount_duffs, \
                lifecycle_blob = excluded.lifecycle_blob, \
                operation_id = COALESCE(excluded.operation_id, asset_locks.operation_id), \
                shielded_recipient = COALESCE(excluded.shielded_recipient, asset_locks.shielded_recipient) \
             WHERE asset_locks.status != 'consumed' OR excluded.status = 'consumed'",
        )?;
        for (op, entry) in &cs.asset_locks {
            let op_bytes = blob::encode_outpoint(op)?;
            let lifecycle_blob = blob::encode(&AssetLockEntryWire::from_entry(entry)?)?;
            let existing: Option<AssetLockRecoveryRow> = tx.query_row(
                "SELECT operation_id, shielded_recipient, lifecycle_blob FROM asset_locks WHERE wallet_id = ?1 AND outpoint = ?2",
                params![wallet_id.as_slice(), &op_bytes[..]],
                |row| Ok(AssetLockRecoveryRow {
                    operation_id: row.get(0)?,
                    shielded_recipient: row.get(1)?,
                    lifecycle_blob: row.get(2)?,
                }),
            ).optional()?;
            // The operation UUID and the shielded recipient are immutable once
            // stored. Reject the whole snapshot before any lifecycle or
            // sidecar write.
            if let (Some(incoming), Some(stored)) = (
                entry.operation_id.as_ref(),
                existing
                    .as_ref()
                    .and_then(|row| row.operation_id.as_deref()),
            ) {
                if incoming.as_slice() != stored {
                    return Err(WalletStorageError::blob_decode(
                        "asset lock operation ID cannot change",
                    ));
                }
            }
            let shielded_recipient = entry.shielded_recipient;
            if let (Some(incoming), Some(stored)) = (
                shielded_recipient.as_ref(),
                existing
                    .as_ref()
                    .and_then(|row| row.shielded_recipient.as_deref()),
            ) {
                if incoming.as_slice() != stored {
                    return Err(WalletStorageError::blob_decode(
                        "asset lock shielded recipient cannot change",
                    ));
                }
            }
            // Both terminal variants project to SQL `consumed`, but the blob
            // retains stronger proof-gated completion and must never regress.
            if let Some(stored) = &existing {
                let old: AssetLockEntryWire = blob::decode(&stored.lifecycle_blob)?;
                if old.status == AssetLockStatus::DrainCompleted
                    && entry.status != AssetLockStatus::DrainCompleted
                {
                    continue;
                }
            }
            let changed = stmt.execute(params![
                wallet_id.as_slice(),
                &op_bytes[..],
                status_str(&entry.status),
                i64::from(entry.account_index),
                i64::from(entry.identity_index),
                crate::sqlite::util::safe_cast::u64_to_i64(
                    "asset_locks.amount_duffs",
                    entry.amount_duffs,
                )?,
                lifecycle_blob,
                entry.operation_id.as_ref().map(|id| id.as_slice()),
                shielded_recipient
                    .as_ref()
                    .map(|recipient| recipient.as_slice()),
            ])?;
            if changed > 0 {
                accepted_txids.insert(op.txid);
            }
        }
    }
    if !cs.removed.is_empty() {
        // Same terminal rule as the upsert guard: a stored `consumed`
        // row is never deleted by a stale tombstone. Consumed rows are
        // deliberately retained for historical lookup, and neither
        // removal producer can legitimately name one — a Built row
        // rejected at broadcast (`untrack_asset_lock`) never got that
        // far, and the sweep-driven removal that arrives with the
        // producer only tombstones entries still tracked, which a
        // consumed lock no longer is — so a removal reaching a consumed
        // row is by construction a stale write.
        //
        // Ordering note, scoped honestly: this applies upserts before
        // removals. On this branch that is layout rather than a
        // guarantee — the fold-level cancellation that would make an
        // upsert and a tombstone for one outpoint impossible lands with
        // the producer, and even there it does not cover every status.
        // The `status != 'consumed'` predicate is what this statement
        // actually relies on, and it holds regardless of the fold.
        let mut stmt = tx.prepare_cached(
            "DELETE FROM asset_locks \
             WHERE wallet_id = ?1 AND outpoint = ?2 AND status != 'consumed'",
        )?;
        for op in &cs.removed {
            let op_bytes = blob::encode_outpoint(op)?;
            let changed = stmt.execute(params![wallet_id.as_slice(), &op_bytes[..]])?;
            if changed > 0 {
                accepted_txids.insert(op.txid);
            }
        }
    }
    Ok(accepted_txids)
}

/// Test-only drift guard for the `asset_locks.status` TEXT-column
/// domain **as the writer sees it** (production code never reads this
/// — the writer maps through [`status_str`] and the on-disk CHECK
/// lives frozen inside the migrations).
///
/// Mirrors every variant of
/// [`platform_wallet::wallet::asset_lock::tracked::AssetLockStatus`]
/// (writer side: [`status_str`]). The on-disk `CHECK (status IN (...))`
/// clause rejects an unknown label at insert time rather than letting
/// it land as silent garbage — but the migrations do NOT interpolate
/// this const: each migration freezes its own copy of the domain,
/// because a generated-SQL change breaks that migration's Refinery
/// checksum on every database that already applied it
/// (`abort_divergent` default). `V001__initial.rs` carries the original
/// five labels; `V004__asset_lock_recovered_status.rs` rebuilt the
/// table with the current six.
///
/// Two unit tests below keep the three copies honest:
/// - `asset_lock_status_labels_match_enum` — this array ⇔ the writer's
///   codomain ([`status_str`]);
/// - `asset_lock_status_labels_frozen_in_latest_migration` — this array
///   ⇔ the latest migration's frozen list, so ADDING a variant fails
///   with instructions to append a new table-rebuild migration (V018+)
///   instead of editing a shipped one.
#[cfg(test)]
pub(crate) const ASSET_LOCK_STATUS_LABELS: &[&str] = &[
    "built",
    "broadcast",
    "is_locked",
    "chain_locked",
    "consumed",
    "recovered_from_chain",
];

fn status_str(s: &AssetLockStatus) -> &'static str {
    match s {
        AssetLockStatus::Built => "built",
        AssetLockStatus::Broadcast => "broadcast",
        AssetLockStatus::InstantSendLocked => "is_locked",
        AssetLockStatus::ChainLocked => "chain_locked",
        AssetLockStatus::Consumed | AssetLockStatus::DrainCompleted => "consumed",
        AssetLockStatus::RecoveredFromChain => "recovered_from_chain",
    }
}

/// Per-wallet asset-lock slice as returned by the readers — outer-keyed
/// by `account_index`, inner-keyed by outpoint.
pub type AssetLocksByAccount = BTreeMap<u32, BTreeMap<OutPoint, TrackedAssetLock>>;

/// Decode one raw `(outpoint_bytes, account_index, lifecycle_blob, status)`
/// tuple into the typed `(account_index, OutPoint, TrackedAssetLock)`
/// triple that the reader functions consume.
///
/// Malformed fields and entry mismatches are always fatal. Status drift is
/// policy-controlled: Recovery uses the blob status with consumption sticky.
fn decode_row(
    op_bytes: &[u8],
    account_index: i64,
    blob_bytes: &[u8],
    typed_status: &str,
    operation_id: Option<Vec<u8>>,
    shielded_recipient: Option<Vec<u8>>,
    ctx: &LoadCtx,
) -> Result<(u32, OutPoint, TrackedAssetLock), WalletStorageError> {
    let (account_index, outpoint, tracked, _) = decode_row_checked(
        op_bytes,
        account_index,
        blob_bytes,
        typed_status,
        operation_id,
        shielded_recipient,
        ctx,
    )?;
    Ok((account_index, outpoint, tracked))
}

/// Like [`decode_row`], also reporting whether the typed `status` column
/// disagreed with `lifecycle_blob` (which is only `Ok(.., true)` under a
/// policy that tolerates [`LoadSite::AssetLockStatusDrift`]).
fn decode_row_checked(
    op_bytes: &[u8],
    account_index: i64,
    blob_bytes: &[u8],
    typed_status: &str,
    operation_id: Option<Vec<u8>>,
    shielded_recipient: Option<Vec<u8>>,
    ctx: &LoadCtx,
) -> Result<(u32, OutPoint, TrackedAssetLock, bool), WalletStorageError> {
    let outpoint = blob::decode_outpoint(op_bytes)?;
    let wire: AssetLockEntryWire = blob::decode(blob_bytes)?;
    let mut entry = wire.into_entry()?;
    entry.operation_id = operation_id
        .map(|bytes| {
            bytes.try_into().map_err(|_| {
                WalletStorageError::blob_decode("asset_locks.operation_id must contain 16 bytes")
            })
        })
        .transpose()?;
    entry.shielded_recipient = shielded_recipient
        .map(|bytes| {
            <[u8; SHIELDED_RECIPIENT_SIZE]>::try_from(bytes).map_err(|_| {
                WalletStorageError::blob_decode(
                    "asset_locks.shielded_recipient must contain 43 bytes",
                )
            })
        })
        .transpose()?;
    let account_index =
        crate::sqlite::util::safe_cast::i64_to_u32("asset_locks.account_index", account_index)?;
    // Typed-column vs blob cross-check: corruption that passes PRAGMA
    // integrity_check would otherwise mis-bucket the lock or report a
    // different outpoint / account index than the indexed columns it was
    // selected by.
    if entry.out_point != outpoint || entry.account_index != account_index {
        return Err(WalletStorageError::AssetLockEntryMismatch {
            typed_outpoint: outpoint.to_string(),
            blob_outpoint: entry.out_point.to_string(),
            typed_account_index: account_index,
            blob_account_index: entry.account_index,
        });
    }
    let blob_status = status_str(&entry.status);
    let status_drifted = blob_status != typed_status;
    if status_drifted {
        let consumed = typed_status == "consumed" || entry.status.is_consumed();
        ctx.tolerate(
            LoadSite::AssetLockStatusDrift,
            WalletStorageError::AssetLockStatusMismatch {
                outpoint: outpoint.to_string(),
                typed_status: typed_status.to_owned(),
                blob_status: blob_status.to_owned(),
            },
        )?;
        // `load_unconsumed` pre-filters typed `consumed` rows, so the blob can
        // only withdraw a lock there. Sticky consumption also keeps the
        // unfiltered test/inspection reader conservative.
        if consumed && entry.status != AssetLockStatus::DrainCompleted {
            entry.status = AssetLockStatus::Consumed;
        }
    }
    let tracked = TrackedAssetLock {
        out_point: entry.out_point,
        transaction: entry.transaction,
        account_index: entry.account_index,
        funding_type: entry.funding_type,
        identity_index: entry.identity_index,
        amount: entry.amount_duffs,
        status: entry.status,
        proof: entry.proof,
        operation_id: entry.operation_id,
        shielded_recipient: entry.shielded_recipient,
    };
    Ok((account_index, outpoint, tracked, status_drifted))
}

/// Whether the typed SQLite metadata columns (`identity_index`, `amount_duffs`)
/// are valid integers matching `tracked`'s decoded lifecycle fields.
fn typed_metadata_matches_tracked(
    tracked: &TrackedAssetLock,
    typed_identity_index: Option<i64>,
    typed_amount_duffs: Option<i64>,
) -> bool {
    let (Some(identity_index), Some(amount_duffs)) = (typed_identity_index, typed_amount_duffs)
    else {
        return false;
    };
    let Ok(identity_index) = i64_to_u32("asset_locks.identity_index", identity_index) else {
        return false;
    };
    let Ok(amount_duffs) = i64_to_u64("asset_locks.amount_duffs", amount_duffs) else {
        return false;
    };
    tracked.identity_index == identity_index && tracked.amount == amount_duffs
}

/// Whether `tracked` strictly vouches for its own `(txid, vout)` credit output
/// in `tracked.transaction`, reusing [`tracked_asset_lock_matches_credit`].
fn tracked_matches_own_credit(tracked: &TrackedAssetLock, outpoint: OutPoint) -> bool {
    let Ok(credit_index) = usize::try_from(outpoint.vout) else {
        return false;
    };
    let credits = asset_lock_credit_outputs(&tracked.transaction);
    tracked_asset_lock_matches_credit(tracked, outpoint.txid, credits, credit_index)
}

/// Full-history asset-lock slice bucketed by account index, **including**
/// terminal `Consumed` rows (inspection reader for this crate's tests). Use
/// [`load_unconsumed`] for the rehydration feed. Status drift is fatal under
/// Strict; Recovery uses the blob status with consumption kept sticky.
#[cfg(any(test, feature = "__test-helpers"))]
pub fn load_state(
    conn: &Connection,
    wallet_id: &WalletId,
    ctx: &LoadCtx,
) -> Result<AssetLocksByAccount, WalletStorageError> {
    let mut stmt = conn.prepare(
        "SELECT length(outpoint), outpoint, account_index, length(lifecycle_blob), lifecycle_blob, status, operation_id, shielded_recipient \
         FROM asset_locks WHERE wallet_id = ?1",
    )?;
    let mut rows = stmt.query(params![wallet_id.as_slice()])?;
    let mut out: AssetLocksByAccount = BTreeMap::new();
    while let Some(row) = rows.next()? {
        blob::check_size(row.get::<_, i64>(0)?)?;
        let op_bytes: Vec<u8> = row.get(1)?;
        let account_index: i64 = row.get(2)?;
        blob::check_size(row.get::<_, i64>(3)?)?;
        let blob_bytes: Vec<u8> = row.get(4)?;
        let status: String = row.get(5)?;
        let operation_id: Option<Vec<u8>> = row.get(6)?;
        let shielded_recipient: Option<Vec<u8>> = row.get(7)?;
        let (acct, outpoint, tracked) = decode_row(
            &op_bytes,
            account_index,
            &blob_bytes,
            &status,
            operation_id,
            shielded_recipient,
            ctx,
        )?;
        out.entry(acct).or_default().insert(outpoint, tracked);
    }
    Ok(out)
}

/// One asset lock's status by outpoint, **including** a terminal `Consumed`
/// row, or `None` when `wallet_id` has no row for it. The point lookup a
/// host uses to tell a lock this wallet spent from one it never stored:
/// [`load_unconsumed`] drops a consumed lock without an operation ID, so
/// absence there proves nothing.
/// Decoding and status drift follow [`load_state`].
pub fn status_of(
    conn: &Connection,
    wallet_id: &WalletId,
    outpoint: &OutPoint,
    ctx: &LoadCtx,
) -> Result<Option<AssetLockStatus>, WalletStorageError> {
    let op_bytes = blob::encode_outpoint(outpoint)?;
    let mut stmt = conn.prepare_cached(
        "SELECT length(outpoint), outpoint, account_index, length(lifecycle_blob), lifecycle_blob, status, operation_id, shielded_recipient \
         FROM asset_locks WHERE wallet_id = ?1 AND outpoint = ?2",
    )?;
    let mut rows = stmt.query(params![wallet_id.as_slice(), &op_bytes[..]])?;
    let Some(row) = rows.next()? else {
        return Ok(None);
    };
    blob::check_size(row.get::<_, i64>(0)?)?;
    let op_bytes: Vec<u8> = row.get(1)?;
    let account_index: i64 = row.get(2)?;
    blob::check_size(row.get::<_, i64>(3)?)?;
    let blob_bytes: Vec<u8> = row.get(4)?;
    let status: String = row.get(5)?;
    let operation_id: Option<Vec<u8>> = row.get(6)?;
    let shielded_recipient: Option<Vec<u8>> = row.get(7)?;
    let (_, _, tracked) = decode_row(
        &op_bytes,
        account_index,
        &blob_bytes,
        &status,
        operation_id,
        shielded_recipient,
        ctx,
    )?;
    Ok(Some(tracked.status))
}

/// Whether `wallet_id` holds a valid tracked `asset_locks` row matching the
/// `credit_index`-th credit output of a transaction whose verified canonical
/// txid is `verified_txid` and whose payload credit outputs are
/// `credit_outputs`.
///
/// Reuses [`decode_row`] under [`LoadCtx::strict`] so status drift, corrupt
/// blobs, and outpoint/account mismatches are rejected as ownership evidence,
/// then delegates semantic matching (independent tracked-transaction hash,
/// indexed output/amount, and proof checks) to
/// [`tracked_asset_lock_matches_credit`].
/// Oversized or malformed rows return `Ok(false)` rather than failing repair;
/// SQLite errors (including transient ones) still propagate.
pub(crate) fn has_validated_credit_lock(
    conn: &Connection,
    wallet_id: &WalletId,
    verified_txid: Txid,
    credit_outputs: &[TxOut],
    credit_index: usize,
) -> Result<bool, WalletStorageError> {
    let Ok(vout) = u32::try_from(credit_index) else {
        return Ok(false);
    };
    let expected_outpoint = OutPoint::new(verified_txid, vout);
    let op_bytes = blob::encode_outpoint(&expected_outpoint)?;
    let limit = u64_to_i64(
        "asset_locks.lifecycle_blob.limit",
        blob::BLOB_SIZE_LIMIT_BYTES as u64,
    )?;
    // CASE is lazy in SQLite: oversized or mistyped columns evaluate to NULL
    // without materializing past SQLITE_LIMIT_LENGTH.
    let mut stmt = conn.prepare_cached(
        "SELECT \
             CASE WHEN typeof(account_index) = 'integer' THEN account_index END, \
             CASE WHEN typeof(identity_index) = 'integer' THEN identity_index END, \
             CASE WHEN typeof(amount_duffs) = 'integer' THEN amount_duffs END, \
             CASE WHEN typeof(status) = 'text' AND length(status) <= 64 THEN status END, \
             CASE WHEN typeof(lifecycle_blob) = 'blob' AND length(lifecycle_blob) <= ?3 THEN lifecycle_blob END, \
             CASE WHEN typeof(operation_id) = 'blob' AND length(operation_id) = 16 THEN operation_id END, \
             operation_id IS NULL OR (typeof(operation_id) = 'blob' AND length(operation_id) = 16), \
             CASE WHEN typeof(shielded_recipient) = 'blob' AND length(shielded_recipient) = 43 THEN shielded_recipient END, \
             shielded_recipient IS NULL OR (typeof(shielded_recipient) = 'blob' AND length(shielded_recipient) = 43) \
         FROM asset_locks \
         WHERE wallet_id = ?1 AND outpoint = ?2",
    )?;
    let Some(raw) = stmt
        .query_row(params![wallet_id.as_slice(), &op_bytes[..], limit], |row| {
            Ok(RawCreditLockRow {
                account_index: row.get(0)?,
                identity_index: row.get(1)?,
                amount_duffs: row.get(2)?,
                status: row.get(3)?,
                lifecycle_blob: row.get(4)?,
                operation_id: row.get(5)?,
                operation_id_valid: row.get(6)?,
                shielded_recipient: row.get(7)?,
                shielded_recipient_valid: row.get(8)?,
            })
        })
        .optional()?
    else {
        return Ok(false);
    };
    if !raw.operation_id_valid || !raw.shielded_recipient_valid {
        return Ok(false);
    }
    let (Some(account_index), Some(status), Some(blob_bytes)) =
        (raw.account_index, raw.status, raw.lifecycle_blob)
    else {
        return Ok(false);
    };
    let Ok((_, decoded_outpoint, tracked, status_drifted)) = decode_row_checked(
        &op_bytes,
        account_index,
        &blob_bytes,
        &status,
        raw.operation_id,
        raw.shielded_recipient,
        &LoadCtx::strict(),
    ) else {
        return Ok(false);
    };
    if status_drifted
        || decoded_outpoint != expected_outpoint
        || !typed_metadata_matches_tracked(&tracked, raw.identity_index, raw.amount_duffs)
    {
        return Ok(false);
    }
    Ok(tracked_asset_lock_matches_credit(
        &tracked,
        verified_txid,
        credit_outputs,
        credit_index,
    ))
}

/// Single-pass startup reader returning both the status-filtered active
/// asset-lock rehydration slice (identical to [`load_unconsumed`]) and the
/// accounting-only credit ownership state for `wallet_id`.
///
/// - Active rows (`status != 'consumed' OR operation_id IS NOT NULL`) follow
///   [`load_unconsumed`]'s exact decode and [`LoadCtx`] semantics; any restored
///   active row failing strict accounting validation (status drift, corrupt or
///   mismatched typed `identity_index`/`amount_duffs`, or failed
///   [`tracked_asset_lock_matches_credit`]) is recorded in
///   `excluded_restored_locks` without dropping it from active recovery.
/// - Non-active rows (terminal `consumed` rows without an `operation_id`) are
///   never restored into active tracking and never fail wallet load if
///   malformed or oversized; those passing strict validation are recorded in
///   `historic_owned_credits` as `(txid, vout)` accounting evidence.
pub(crate) fn load_unconsumed_with_credit_accounting(
    conn: &Connection,
    wallet_id: &WalletId,
    ctx: &LoadCtx,
) -> Result<(AssetLocksByAccount, AssetLockCreditAccountingState), WalletStorageError> {
    let limit = u64_to_i64(
        "asset_locks.lifecycle_blob.limit",
        blob::BLOB_SIZE_LIMIT_BYTES as u64,
    )?;
    let mut stmt = conn.prepare_cached(
        "SELECT \
             CASE WHEN status != 'consumed' OR operation_id IS NOT NULL THEN 1 ELSE 0 END, \
             CASE WHEN status != 'consumed' OR operation_id IS NOT NULL THEN length(outpoint) END, \
             CASE WHEN status != 'consumed' OR operation_id IS NOT NULL THEN outpoint \
                  WHEN typeof(outpoint) = 'blob' AND length(outpoint) <= ?2 THEN outpoint END, \
             CASE WHEN status != 'consumed' OR operation_id IS NOT NULL THEN account_index \
                  WHEN typeof(account_index) = 'integer' THEN account_index END, \
             CASE WHEN status != 'consumed' OR operation_id IS NOT NULL THEN length(lifecycle_blob) END, \
             CASE WHEN status != 'consumed' OR operation_id IS NOT NULL THEN lifecycle_blob \
                  WHEN typeof(lifecycle_blob) = 'blob' AND length(lifecycle_blob) <= ?2 THEN lifecycle_blob END, \
             CASE WHEN status != 'consumed' OR operation_id IS NOT NULL THEN status \
                  WHEN typeof(status) = 'text' AND length(status) <= 64 THEN status END, \
             CASE WHEN status != 'consumed' OR operation_id IS NOT NULL THEN operation_id \
                  WHEN typeof(operation_id) = 'blob' AND length(operation_id) = 16 THEN operation_id END, \
             CASE WHEN status != 'consumed' OR operation_id IS NOT NULL THEN shielded_recipient \
                  WHEN typeof(shielded_recipient) = 'blob' AND length(shielded_recipient) = 43 THEN shielded_recipient END, \
             CASE WHEN typeof(identity_index) = 'integer' THEN identity_index END, \
             CASE WHEN typeof(amount_duffs) = 'integer' THEN amount_duffs END, \
             operation_id IS NULL OR (typeof(operation_id) = 'blob' AND length(operation_id) = 16), \
             shielded_recipient IS NULL OR (typeof(shielded_recipient) = 'blob' AND length(shielded_recipient) = 43) \
         FROM asset_locks \
         WHERE wallet_id = ?1",
    )?;
    let mut rows = stmt.query(params![wallet_id.as_slice(), limit])?;
    let mut unused: AssetLocksByAccount = BTreeMap::new();
    let mut accounting = AssetLockCreditAccountingState::default();
    while let Some(row) = rows.next()? {
        let is_active = row.get::<_, i64>(0)? != 0;
        let typed_identity_index: Option<i64> = row.get(9)?;
        let typed_amount_duffs: Option<i64> = row.get(10)?;
        let operation_id_valid: bool = row.get(11)?;
        let shielded_recipient_valid: bool = row.get(12)?;

        if is_active {
            blob::check_size(row.get::<_, i64>(1)?)?;
            let op_bytes: Vec<u8> = row.get(2)?;
            let account_index: i64 = row.get(3)?;
            blob::check_size(row.get::<_, i64>(4)?)?;
            let blob_bytes: Vec<u8> = row.get(5)?;
            let status: String = row.get(6)?;
            let operation_id: Option<Vec<u8>> = row.get(7)?;
            let shielded_recipient: Option<Vec<u8>> = row.get(8)?;
            let (acct, outpoint, tracked, status_drifted) = decode_row_checked(
                &op_bytes,
                account_index,
                &blob_bytes,
                &status,
                operation_id,
                shielded_recipient,
                ctx,
            )?;
            let accounting_valid = !status_drifted
                && operation_id_valid
                && shielded_recipient_valid
                && typed_metadata_matches_tracked(
                    &tracked,
                    typed_identity_index,
                    typed_amount_duffs,
                )
                && tracked_matches_own_credit(&tracked, outpoint);
            if tracked.status.is_consumed() && tracked.operation_id.is_none() {
                if accounting_valid {
                    accounting.historic_owned_credits.insert(outpoint);
                }
                continue;
            }
            if !accounting_valid {
                accounting.excluded_restored_locks.insert(outpoint);
            }
            unused.entry(acct).or_default().insert(outpoint, tracked);
        } else {
            if !operation_id_valid || !shielded_recipient_valid {
                continue;
            }
            let (Some(op_bytes), Some(account_index), Some(blob_bytes), Some(status)) = (
                row.get::<_, Option<Vec<u8>>>(2)?,
                row.get::<_, Option<i64>>(3)?,
                row.get::<_, Option<Vec<u8>>>(5)?,
                row.get::<_, Option<String>>(6)?,
            ) else {
                continue;
            };
            let operation_id: Option<Vec<u8>> = row.get(7)?;
            let shielded_recipient: Option<Vec<u8>> = row.get(8)?;
            let Ok((_, outpoint, tracked, status_drifted)) = decode_row_checked(
                &op_bytes,
                account_index,
                &blob_bytes,
                &status,
                operation_id,
                shielded_recipient,
                &LoadCtx::strict(),
            ) else {
                continue;
            };
            if !status_drifted
                && typed_metadata_matches_tracked(
                    &tracked,
                    typed_identity_index,
                    typed_amount_duffs,
                )
                && tracked_matches_own_credit(&tracked, outpoint)
            {
                accounting.historic_owned_credits.insert(outpoint);
            }
        }
    }
    Ok((unused, accounting))
}

/// Status-filtered rehydration feed: every asset lock **except** terminal
/// `Consumed` rows without an operation ID, bucketed by account index.
/// Consumed wallet-drain locks are non-actionable recovery tombstones: retaining
/// their ID prevents a restart from mistaking a completed operation for a new one.
/// Legacy consumed locks remain excluded; full history is available via
/// [`load_state`]. Malformed rows remain fatal. Recovery keeps consumption
/// sticky when the typed column and blob disagree.
pub fn load_unconsumed(
    conn: &Connection,
    wallet_id: &WalletId,
    ctx: &LoadCtx,
) -> Result<AssetLocksByAccount, WalletStorageError> {
    let mut stmt = conn.prepare(
        "SELECT length(outpoint), outpoint, account_index, length(lifecycle_blob), lifecycle_blob, status, operation_id, shielded_recipient \
         FROM asset_locks WHERE wallet_id = ?1 AND (status != 'consumed' OR operation_id IS NOT NULL)",
    )?;
    let mut rows = stmt.query(params![wallet_id.as_slice()])?;
    let mut out: AssetLocksByAccount = BTreeMap::new();
    while let Some(row) = rows.next()? {
        blob::check_size(row.get::<_, i64>(0)?)?;
        let op_bytes: Vec<u8> = row.get(1)?;
        let account_index: i64 = row.get(2)?;
        blob::check_size(row.get::<_, i64>(3)?)?;
        let blob_bytes: Vec<u8> = row.get(4)?;
        let status: String = row.get(5)?;
        let operation_id: Option<Vec<u8>> = row.get(6)?;
        let shielded_recipient: Option<Vec<u8>> = row.get(7)?;
        let (acct, outpoint, tracked) = decode_row(
            &op_bytes,
            account_index,
            &blob_bytes,
            &status,
            operation_id,
            shielded_recipient,
            ctx,
        )?;
        if tracked.status.is_consumed() && tracked.operation_id.is_none() {
            continue;
        }
        out.entry(acct).or_default().insert(outpoint, tracked);
    }
    Ok(out)
}

/// Every asset lock bucketed by account index, **including** terminal
/// `Consumed` — history/inspection only; use [`load_unconsumed`] for the
/// rehydration feed. A row that fails to decode is a hard
/// [`WalletStorageError`].
#[cfg(any(test, feature = "__test-helpers"))]
pub fn list_active(
    conn: &Connection,
    wallet_id: &WalletId,
) -> Result<AssetLocksByAccount, WalletStorageError> {
    load_state(conn, wallet_id, &LoadCtx::strict())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    /// Open an in-memory connection with the full schema applied.
    fn migrated_conn() -> rusqlite::Connection {
        let mut conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::sqlite::migrations::run(&mut conn).unwrap();
        conn
    }

    fn sample_outpoint(b: u8) -> OutPoint {
        OutPoint {
            txid: dashcore::Txid::from_byte_array([b; 32]),
            vout: 0,
        }
    }

    fn sample_transaction() -> dashcore::Transaction {
        dashcore::Transaction {
            version: 3,
            lock_time: 0,
            input: vec![],
            output: vec![],
            special_transaction_payload: None,
        }
    }

    /// An `AssetLockEntry` at the given status carrying `proof`.
    fn entry_with_proof(
        op: OutPoint,
        status: AssetLockStatus,
        proof: Option<AssetLockProof>,
    ) -> AssetLockEntry {
        AssetLockEntry {
            out_point: op,
            transaction: sample_transaction(),
            account_index: 0,
            funding_type: AssetLockFundingType::IdentityRegistration,
            identity_index: 0,
            operation_id: None,
            shielded_recipient: None,
            amount_duffs: 1000,
            status,
            proof,
        }
    }

    /// Store `entry` through the real `apply` writer, then read it back
    /// with `load_state`. Returns the reconstructed entry so a test can
    /// pin a full DB round-trip including the proof.
    fn roundtrip_through_db(entry: &AssetLockEntry) -> AssetLockEntry {
        let mut conn = migrated_conn();
        let w = [0xAAu8; 32];
        conn.execute(
            "INSERT INTO wallets (wallet_id, network, birth_height) VALUES (?1, 'testnet', 0)",
            params![&w[..]],
        )
        .unwrap();
        let mut cs = AssetLockChangeSet::default();
        cs.asset_locks.insert(entry.out_point, entry.clone());
        {
            let tx = conn.transaction().unwrap();
            apply(&tx, &w, &cs).unwrap();
            tx.commit().unwrap();
        }
        let mut locks = load_state(&conn, &w, &LoadCtx::strict()).unwrap();
        locks
            .remove(&entry.account_index)
            .and_then(|mut by_op| by_op.remove(&entry.out_point))
            .map(|tracked| AssetLockEntry {
                out_point: tracked.out_point,
                transaction: tracked.transaction,
                account_index: tracked.account_index,
                funding_type: tracked.funding_type,
                identity_index: tracked.identity_index,
                amount_duffs: tracked.amount,
                status: tracked.status,
                proof: tracked.proof,
                operation_id: tracked.operation_id,
                shielded_recipient: tracked.shielded_recipient,
            })
            .expect("stored asset lock must load back")
    }

    #[test]
    fn should_preserve_proven_drain_completion_over_stale_consumed_snapshot() {
        let mut conn = migrated_conn();
        let wallet = [0xAA; 32];
        conn.execute(
            "INSERT INTO wallets (wallet_id, network, birth_height) VALUES (?1, 'testnet', 0)",
            params![&wallet[..]],
        )
        .unwrap();
        let mut entry =
            entry_with_proof(sample_outpoint(90), AssetLockStatus::DrainCompleted, None);
        entry.operation_id = Some([9; 16]);
        assert_eq!(
            roundtrip_through_db(&entry).status,
            AssetLockStatus::DrainCompleted
        );
        for status in [
            AssetLockStatus::DrainCompleted,
            AssetLockStatus::Consumed,
            AssetLockStatus::Built,
        ] {
            entry.status = status;
            let mut cs = AssetLockChangeSet::default();
            cs.asset_locks.insert(entry.out_point, entry.clone());
            let tx = conn.transaction().unwrap();
            apply(&tx, &wallet, &cs).unwrap();
            tx.commit().unwrap();
        }
        let restored = load_state(&conn, &wallet, &LoadCtx::strict()).unwrap();
        assert_eq!(
            restored[&0][&entry.out_point].status,
            AssetLockStatus::DrainCompleted
        );
        let projection: String = conn
            .query_row("SELECT status FROM asset_locks", [], |row| row.get(0))
            .unwrap();
        assert_eq!(projection, "consumed");
    }

    /// Repro for #4133: a `proof: Some(AssetLockProof::Chain(..))` row must
    /// survive a full `apply` → `load_state` round-trip. Before the wire-type
    /// fix this failed at decode with `BincodeDecode`/`AnyNotSupported`, because
    /// the internally-tagged proof enum was routed through the `bincode::serde`
    /// bridge — write-once, read-never.
    #[test]
    fn wire_round_trips_chain_proof() {
        use dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;
        let op = sample_outpoint(0x31);
        let proof = AssetLockProof::Chain(ChainAssetLockProof::new(42, [0x07u8; 36]));
        let entry = entry_with_proof(op, AssetLockStatus::ChainLocked, Some(proof));
        let restored = roundtrip_through_db(&entry);
        assert_eq!(restored, entry, "Chain proof must survive the round-trip");
    }

    /// Repro for #4133 (Instant variant): a `proof:
    /// Some(AssetLockProof::Instant(..))` row must also survive the round-trip.
    #[test]
    fn wire_round_trips_instant_proof() {
        use dpp::identity::state_transition::asset_lock_proof::instant::InstantAssetLockProof;
        let op = sample_outpoint(0x32);
        // Distinct, non-default field values so the round-trip proves field
        // fidelity, not merely that `default() == default()`.
        let inner = {
            let mut p = InstantAssetLockProof::default();
            p.transaction.version = 3;
            p.transaction.lock_time = 111;
            p.output_index = 2;
            // `default()` leaves the nested `InstantLock.inputs` empty; a real
            // IS-lock always carries at least one input, so populate it to
            // exercise the length-prefixed-vec encoding path a genuine proof
            // uses.
            p.instant_lock.inputs = vec![sample_outpoint(0xA1), sample_outpoint(0xA2)];
            p
        };
        let proof = AssetLockProof::Instant(inner);
        let entry = entry_with_proof(op, AssetLockStatus::InstantSendLocked, Some(proof));
        let restored = roundtrip_through_db(&entry);
        assert_eq!(restored, entry, "Instant proof must survive the round-trip");
    }

    /// The wire type rejects a `proof` payload whose `AssetLockProof` prefix is
    /// valid but carries trailing garbage, rather than silently dropping the
    /// tail — mirrors `into_entry_rejects_trailing_bytes_in_public_key_bincode`.
    #[test]
    fn into_entry_rejects_trailing_bytes_in_proof_bincode() {
        use dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;
        let proof = AssetLockProof::Chain(ChainAssetLockProof::new(7, [0x01u8; 36]));
        let mut proof_bincode = bincode::encode_to_vec(&proof, blob::bounded_config()).unwrap();
        proof_bincode.push(0xFF); // trailing garbage past the typed length

        let wire = AssetLockEntryWire {
            out_point: sample_outpoint(0x33),
            transaction: sample_transaction(),
            account_index: 0,
            funding_type: AssetLockFundingType::IdentityRegistration,
            identity_index: 0,
            amount_duffs: 1000,
            status: AssetLockStatus::ChainLocked,
            proof: Some(proof_bincode),
        };
        let err = wire.into_entry().expect_err("trailing bytes must error");
        assert!(
            matches!(err, WalletStorageError::BlobDecode { .. }),
            "expected BlobDecode for trailing-byte garbage, got {err:?}"
        );
    }

    /// Compat pin: a pre-fix `proof: None` row (serialized straight from
    /// `AssetLockEntry`, the old on-disk shape) encodes byte-identically to the
    /// new `AssetLockEntryWire` and decodes back unchanged. Guarantees the
    /// common case rehydrates with no migration.
    #[test]
    fn none_proof_row_is_byte_identical_across_shapes() {
        let entry = entry_with_proof(sample_outpoint(0x34), AssetLockStatus::Built, None);

        // Freeze the historical shape rather than following new fields on the
        // live entry. UUIDs were added later and deliberately live outside this blob.
        #[derive(Serialize)]
        struct LegacyEntry<'a> {
            out_point: OutPoint,
            transaction: &'a dashcore::Transaction,
            account_index: u32,
            #[serde(with = "platform_wallet::changeset::serde_adapters::asset_lock_funding_type")]
            funding_type: AssetLockFundingType,
            identity_index: u32,
            amount_duffs: u64,
            status: &'a AssetLockStatus,
            proof: &'a Option<AssetLockProof>,
        }
        let legacy = LegacyEntry {
            out_point: entry.out_point,
            transaction: &entry.transaction,
            account_index: entry.account_index,
            funding_type: entry.funding_type,
            identity_index: entry.identity_index,
            amount_duffs: entry.amount_duffs,
            status: &entry.status,
            proof: &entry.proof,
        };
        let old_bytes = bincode::serde::encode_to_vec(&legacy, blob::bounded_config()).unwrap();
        let new_bytes = blob::encode(&AssetLockEntryWire::from_entry(&entry).unwrap()).unwrap();
        assert_eq!(
            old_bytes, new_bytes,
            "a None-proof row must be byte-identical old vs new"
        );

        // And the old bytes still decode under the new wire type.
        let wire: AssetLockEntryWire = blob::decode(&old_bytes).unwrap();
        assert_eq!(
            wire.into_entry().unwrap(),
            entry,
            "pre-fix None row must decode under the new wire type"
        );
    }

    /// Strict rejects status drift with a typed error; Recovery keeps
    /// consumption sticky so a stale blob cannot resurrect a spent lock.
    #[test]
    fn load_state_rejects_status_column_mismatch() {
        let mut conn = migrated_conn();
        let w = [0xAAu8; 32];
        conn.execute(
            "INSERT INTO wallets (wallet_id, network, birth_height) VALUES (?1, 'testnet', 0)",
            params![&w[..]],
        )
        .unwrap();

        // Build a minimal `AssetLockEntry` with `status = Built`.
        let outpoint = dashcore::OutPoint {
            txid: dashcore::Txid::from_byte_array([0x01u8; 32]),
            vout: 0,
        };
        let entry = AssetLockEntry {
            out_point: outpoint,
            // Dashcore Transaction with integer version and lock_time.
            transaction: dashcore::Transaction {
                version: 3,
                lock_time: 0,
                input: vec![],
                output: vec![],
                special_transaction_payload: None,
            },
            account_index: 0,
            funding_type: AssetLockFundingType::IdentityTopUp,
            identity_index: 0,
            operation_id: None,
            shielded_recipient: None,
            amount_duffs: 1000,
            status: AssetLockStatus::Built,
            proof: None,
        };
        let lifecycle_blob =
            blob::encode(&AssetLockEntryWire::from_entry(&entry).unwrap()).unwrap();
        let op_bytes = blob::encode_outpoint(&outpoint).unwrap();

        // Insert with status column = 'consumed' but blob says 'built'.
        {
            let tx = conn.transaction().unwrap();
            tx.execute(
                "INSERT INTO asset_locks \
                    (wallet_id, outpoint, status, account_index, identity_index, \
                     amount_duffs, lifecycle_blob) \
                 VALUES (?1, ?2, 'consumed', 0, 0, 1000, ?3)",
                params![&w[..], &op_bytes[..], lifecycle_blob],
            )
            .unwrap();
            tx.commit().unwrap();
        }

        // Strict rejects the disagreement with the purpose-built error.
        let err = load_state(&conn, &w, &LoadCtx::strict())
            .expect_err("load_state must reject a status column vs blob mismatch");
        assert!(
            matches!(err, WalletStorageError::AssetLockStatusMismatch { .. }),
            "expected AssetLockStatusMismatch, got {err:?}"
        );

        // Recovery keeps consumption sticky even though the blob says Built.
        let ctx = LoadCtx::recovery();
        let state = load_state(&conn, &w, &ctx).expect("recovery tolerates status drift");
        assert_eq!(state[&0][&outpoint].status, AssetLockStatus::Consumed);
        assert_eq!(
            ctx.degradation()
                .by_site
                .get(&LoadSite::AssetLockStatusDrift),
            Some(&1)
        );
    }

    /// Every [`AssetLockStatus`] variant; the wildcard-free match below fails
    /// to compile if upstream adds one.
    fn all_asset_lock_status_variants() -> Vec<AssetLockStatus> {
        let variants = vec![
            AssetLockStatus::Built,
            AssetLockStatus::Broadcast,
            AssetLockStatus::InstantSendLocked,
            AssetLockStatus::ChainLocked,
            AssetLockStatus::Consumed,
            AssetLockStatus::RecoveredFromChain,
            AssetLockStatus::DrainCompleted,
        ];
        for v in &variants {
            match v {
                AssetLockStatus::Built
                | AssetLockStatus::Broadcast
                | AssetLockStatus::InstantSendLocked
                | AssetLockStatus::ChainLocked
                | AssetLockStatus::Consumed
                | AssetLockStatus::RecoveredFromChain
                | AssetLockStatus::DrainCompleted => {}
            }
        }
        variants
    }

    #[test]
    fn asset_lock_status_labels_match_enum() {
        let from_writer: HashSet<&'static str> = all_asset_lock_status_variants()
            .iter()
            .map(status_str)
            .collect();
        let from_const: HashSet<&'static str> = ASSET_LOCK_STATUS_LABELS.iter().copied().collect();
        assert_eq!(
            from_writer, from_const,
            "ASSET_LOCK_STATUS_LABELS ({:?}) drifted from status_str codomain ({:?})",
            from_const, from_writer
        );
    }

    /// Pins the live label set to the domain frozen in the LATEST
    /// asset-lock migration (`V004__asset_lock_recovered_status.rs`).
    /// Shipped migrations interpolate nothing — their generated SQL is
    /// checksummed by Refinery, so widening the domain means APPENDING
    /// a new table-rebuild migration (V018+) with the new frozen list
    /// and updating this pin, never editing V001/V004 in place.
    ///
    /// IF THIS FAILS: do NOT edit a shipped migration (its Refinery
    /// checksum would diverge on already-migrated databases). Append a
    /// new migration that rebuilds `asset_locks` with the widened
    /// CHECK, then update this pin to the new migration's list.
    #[test]
    fn asset_lock_status_labels_frozen_in_latest_migration() {
        let frozen_in_v004 = [
            "built",
            "broadcast",
            "is_locked",
            "chain_locked",
            "consumed",
            "recovered_from_chain",
        ];
        assert_eq!(ASSET_LOCK_STATUS_LABELS, &frozen_in_v004);
    }
}
