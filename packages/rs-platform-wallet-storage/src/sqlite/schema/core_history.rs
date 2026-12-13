//! Wallet accounting repaired from historical owned outputs, independent of live UTXOs.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use dashcore::{Address, OutPoint, ScriptBuf, Txid};
use key_wallet::managed_account::transaction_record::{
    InputDetail, OutputDetail, OutputRole, TransactionRecord,
};
use key_wallet::transaction_checking::TransactionContext;
use platform_wallet::changeset::{
    asset_lock_credit_outputs, is_owned, wallet_accounting_with_tracked_credits, CoreChangeSet,
};
use platform_wallet::wallet::platform_wallet::WalletId;
use rusqlite::{params, Connection, OptionalExtension, Transaction};

use super::accounts::{DASHPAY_EXTERNAL_LABEL, PLATFORM_PAYMENT_LABEL};
use super::{asset_locks, blob, core_state, wallets};
use crate::sqlite::error::WalletStorageError;
use crate::sqlite::load_ctx::LoadCtx;
use crate::sqlite::util::safe_cast::i64_to_u64;

/// Preserve proven ownership when a partial account snapshot replaces the wallet record.
pub(super) fn preserve_known_details(
    tx: &Transaction<'_>,
    wallet_id: &WalletId,
    incoming: &TransactionRecord,
) -> Result<TransactionRecord, WalletStorageError> {
    let mut merged = incoming.clone();
    let Some(previous) = prior_record(tx, wallet_id, &incoming.txid)? else {
        return Ok(merged);
    };
    // Compare only txid-committed content: a peer may attach BIP144 witnesses
    // to a known txid, and that must neither conflict nor replace the stored body.
    if previous.transaction.txid() != incoming.transaction.txid() {
        return Err(WalletStorageError::TransactionBodyConflict {
            wallet_id: *wallet_id,
            txid: incoming.txid,
        });
    }
    merged.transaction = previous.transaction;
    let mut inputs: BTreeMap<_, _> = previous
        .input_details
        .into_iter()
        .map(|d| (d.index, d))
        .collect();
    for detail in &incoming.input_details {
        inputs.insert(detail.index, detail.clone());
    }
    let mut outputs: BTreeMap<_, _> = previous
        .output_details
        .into_iter()
        .map(|d| (d.index, d))
        .collect();
    for detail in &incoming.output_details {
        let keep_previous = outputs
            .get(&detail.index)
            .is_some_and(|old| is_owned(old.role))
            && !is_owned(detail.role);
        if !keep_previous {
            outputs.insert(detail.index, detail.clone());
        }
    }
    merged.input_details = inputs.into_values().collect();
    merged.output_details = outputs.into_values().collect();
    Ok(merged)
}

/// Read a stored record strictly: corrupt history is an error, never skipped.
fn prior_record(
    conn: &Connection,
    wallet_id: &WalletId,
    txid: &Txid,
) -> Result<Option<TransactionRecord>, WalletStorageError> {
    core_state::get_tx_record(conn, wallet_id, txid, &LoadCtx::strict())
}

/// Index raw inputs independently of when their ownership becomes known.
pub(crate) fn index_record(
    tx: &Transaction<'_>,
    wallet_id: &WalletId,
    record: &TransactionRecord,
) -> Result<(), WalletStorageError> {
    let mut stmt = tx.prepare_cached(
        "INSERT OR IGNORE INTO core_transaction_inputs (wallet_id, txid, outpoint) \
         VALUES (?1, ?2, ?3)",
    )?;
    for input in &record.transaction.input {
        stmt.execute(params![
            wallet_id.as_slice(),
            record.txid.as_byte_array().as_slice(),
            blob::encode_outpoint(&input.previous_output)?,
        ])?;
    }
    Ok(())
}

/// Repair changed records and consumers of newly materialized historical outputs.
pub(crate) fn apply(
    tx: &Transaction<'_>,
    wallet_id: &WalletId,
    cs: &CoreChangeSet,
) -> Result<(), WalletStorageError> {
    let mut affected: HashSet<Txid> = cs.records.iter().map(|r| r.txid).collect();
    let mut consumers = tx.prepare_cached(
        "SELECT txid FROM core_transaction_inputs WHERE wallet_id = ?1 AND outpoint = ?2",
    )?;
    for utxo in cs.new_utxos.iter().chain(&cs.spent_utxos) {
        affected.insert(utxo.outpoint.txid);
        let mut rows = consumers.query(params![
            wallet_id.as_slice(),
            blob::encode_outpoint(&utxo.outpoint)?
        ])?;
        while let Some(row) = rows.next()? {
            let bytes: Vec<u8> = row.get(0)?;
            affected.insert(Txid::from_slice(&bytes)?);
        }
    }
    if affected.is_empty() {
        return Ok(());
    }
    let network = network(tx, wallet_id)?;
    for txid in affected {
        repair_record(tx, wallet_id, &txid, network)?;
    }
    Ok(())
}

/// Repair stored history rows for `txids` and report whether any row changed.
pub(crate) fn repair_txids(
    tx: &Transaction<'_>,
    wallet_id: &WalletId,
    txids: &BTreeSet<Txid>,
) -> Result<bool, WalletStorageError> {
    if txids.is_empty() {
        return Ok(false);
    }
    let mut wallet_network = None;
    let mut repaired_any = false;
    for txid in txids {
        let Some(record) = prior_record(tx, wallet_id, txid)? else {
            continue;
        };
        let net = match wallet_network {
            Some(net) => net,
            None => {
                let net = network(tx, wallet_id)?;
                wallet_network = Some(net);
                net
            }
        };
        if repair_loaded_record(tx, wallet_id, txid, record, net)? {
            repaired_any = true;
        }
    }
    Ok(repaired_any)
}

fn network(
    tx: &Transaction<'_>,
    wallet_id: &WalletId,
) -> Result<dashcore::Network, WalletStorageError> {
    let label: String = tx.query_row(
        "SELECT network FROM wallets WHERE wallet_id = ?1",
        params![wallet_id.as_slice()],
        |r| r.get(0),
    )?;
    wallets::parse_network(&label).ok_or_else(|| WalletStorageError::UnknownWalletNetwork {
        wallet_id: *wallet_id,
        label,
    })
}

fn owned_output(
    tx: &Transaction<'_>,
    wallet_id: &WalletId,
    outpoint: &OutPoint,
    network: dashcore::Network,
) -> Result<Option<(u64, Address)>, WalletStorageError> {
    let encoded = blob::encode_outpoint(outpoint)?;
    let key = params![wallet_id.as_slice(), encoded];
    // Gate the script length in its own statement: SQLite evaluates every
    // result column before a row is returned.
    let Some((value, len)) = tx
        .prepare_cached(
            "SELECT value, length(script) FROM core_utxos \
             WHERE wallet_id = ?1 AND outpoint = ?2 AND is_sweep_placeholder = 0",
        )?
        .query_row(key, |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))
        })
        .optional()?
    else {
        return Ok(None);
    };
    let value = i64_to_u64("core_utxos.value", value)?;
    blob::check_size(len)?;
    let script: Vec<u8> = tx
        .prepare_cached(
            "SELECT script FROM core_utxos \
             WHERE wallet_id = ?1 AND outpoint = ?2 AND is_sweep_placeholder = 0",
        )?
        .query_row(key, |row| row.get(0))?;
    if contact_only_script(tx, wallet_id, &script)? {
        return Ok(None);
    }
    let address = Address::from_script(&ScriptBuf::from_bytes(script), network)?;
    Ok(Some((value, address)))
}

/// Whether `core_credit_key_evidence` (V027) exists in this database.
/// Migrations V022 and V026 call [`apply`] before V027 has created the table.
fn has_credit_key_evidence_table(conn: &Connection) -> Result<bool, WalletStorageError> {
    let mut stmt = conn.prepare_cached(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master \
         WHERE type = 'table' AND name = 'core_credit_key_evidence')",
    )?;
    Ok(stmt.query_row([], |row| row.get(0))?)
}

/// Whether `script` is tracked only by a contact's watch-only (DashPay external) chain.
pub(crate) fn contact_only_script(
    conn: &Connection,
    wallet_id: &WalletId,
    script: &[u8],
) -> Result<bool, WalletStorageError> {
    let sql = if has_credit_key_evidence_table(conn)? {
        "SELECT EXISTS(SELECT 1 FROM core_address_pool WHERE wallet_id = ?1 AND script = ?2) \
         AND NOT EXISTS(SELECT 1 FROM core_address_pool \
             WHERE wallet_id = ?1 AND script = ?2 AND account_type != ?3) \
         AND NOT EXISTS(SELECT 1 FROM core_credit_key_evidence \
             WHERE wallet_id = ?1 AND script_pubkey = ?2 AND account_type != ?3)"
    } else {
        "SELECT EXISTS(SELECT 1 FROM core_address_pool WHERE wallet_id = ?1 AND script = ?2) \
         AND NOT EXISTS(SELECT 1 FROM core_address_pool \
             WHERE wallet_id = ?1 AND script = ?2 AND account_type != ?3)"
    };
    let mut probe = conn.prepare_cached(sql)?;
    let key = params![wallet_id.as_slice(), script, DASHPAY_EXTERNAL_LABEL];
    Ok(probe.query_row(key, |r| r.get(0))?)
}

fn repair_record(
    tx: &Transaction<'_>,
    wallet_id: &WalletId,
    txid: &Txid,
    network: dashcore::Network,
) -> Result<(), WalletStorageError> {
    let Some(record) = prior_record(tx, wallet_id, txid)? else {
        return Ok(());
    };
    let _ = repair_loaded_record(tx, wallet_id, txid, record, network)?;
    Ok(())
}

fn repair_loaded_record(
    tx: &Transaction<'_>,
    wallet_id: &WalletId,
    txid: &Txid,
    mut record: TransactionRecord,
    network: dashcore::Network,
) -> Result<bool, WalletStorageError> {
    let original = blob::encode(&record)?;
    let mut inputs = BTreeMap::new();
    for detail in record.input_details.drain(..) {
        if !contact_only_script(tx, wallet_id, detail.address.script_pubkey().as_bytes())? {
            inputs.insert(detail.index, detail);
        }
    }
    for (index, input) in record.transaction.input.iter().enumerate() {
        if let Some((value, address)) =
            owned_output(tx, wallet_id, &input.previous_output, network)?
        {
            inputs.insert(
                index as u32,
                InputDetail {
                    index: index as u32,
                    value,
                    address,
                },
            );
        }
    }
    let mut outputs = BTreeMap::new();
    for mut detail in record.output_details.drain(..) {
        if let Some(address) = &detail.address {
            if contact_only_script(tx, wallet_id, address.script_pubkey().as_bytes())? {
                detail.role = OutputRole::Sent;
            }
        }
        outputs.insert(detail.index, detail);
    }
    for (index, output) in record.transaction.output.iter().enumerate() {
        let index = index as u32;
        if let Some((_, address)) = owned_output(
            tx,
            wallet_id,
            &OutPoint {
                txid: *txid,
                vout: index,
            },
            network,
        )? {
            let role = outputs.get(&index).map_or(OutputRole::Received, |d| {
                if d.role == OutputRole::Change {
                    OutputRole::Change
                } else {
                    OutputRole::Received
                }
            });
            outputs.insert(
                index,
                OutputDetail {
                    index,
                    role,
                    address: Some(address),
                    value: output.value,
                },
            );
        }
    }
    // Empty metadata is not accounting evidence (e.g. confirmation-only placeholders).
    if inputs.is_empty() && outputs.is_empty() {
        return Ok(false);
    }
    record.input_details = inputs.into_values().collect();
    record.output_details = outputs.into_values().collect();
    // The live projection computes the same accounting, so repair never
    // flips a row it just wrote; only the overflow policy differs.
    let (credit_scripts, tracked_credits) = owned_credit_evidence(tx, wallet_id, &record)?;
    let (net, direction) =
        wallet_accounting_with_tracked_credits(&record, &credit_scripts, &tracked_credits);
    record.net_amount = match i64::try_from(net) {
        Ok(net) => net,
        // Nothing authenticates a mempool transaction: this is peer-supplied data,
        // not corruption. Keep its stored accounting until representable evidence arrives.
        Err(_) if matches!(record.context, TransactionContext::Mempool) => return Ok(false),
        Err(_) => {
            return Err(WalletStorageError::NetAmountOverflow {
                wallet_id: *wallet_id,
                txid: *txid,
                value: net,
            })
        }
    };
    record.direction = direction;
    let repaired = blob::encode(&record)?;
    if repaired != original {
        // Append-only: the first pre-repair blob is kept verbatim and never
        // replaced, so a wrong repair can always be undone.
        tx.execute(
            "INSERT OR IGNORE INTO core_transaction_record_originals (wallet_id, txid, record_blob) \
             SELECT wallet_id, txid, record_blob FROM core_transactions \
             WHERE wallet_id = ?1 AND txid = ?2",
            params![wallet_id.as_slice(), txid.as_byte_array().as_slice()],
        )?;
        tx.execute(
            "UPDATE core_transactions SET record_blob = ?1 WHERE wallet_id = ?2 AND txid = ?3",
            params![
                repaired,
                wallet_id.as_slice(),
                txid.as_byte_array().as_slice()
            ],
        )?;
        return Ok(true);
    }
    Ok(false)
}

/// The credit ownership evidence of `record`'s asset-lock payload:
/// - global wallet-owned credit scripts from the union of `core_address_pool`
///   and `core_credit_key_evidence` (when V027 is present), excluding
///   `DashpayExternalAccount` and `PlatformPayment`, mirroring the live
///   projection's pool domain; and
/// - per-`(txid, credit_index)` tracked outpoints from `asset_locks` for
///   credits absent from both tables, preserving ownership for restored
///   wallets without leaking identical scripts across credit indices (persisted
///   before core history repair in the same batch, and re-evaluated on late
///   lifecycle arrival via [`repair_txids`]).
fn owned_credit_evidence(
    conn: &Connection,
    wallet_id: &WalletId,
    record: &TransactionRecord,
) -> Result<(BTreeSet<ScriptBuf>, BTreeSet<OutPoint>), WalletStorageError> {
    let mut owned_scripts = BTreeSet::new();
    let mut tracked_credits = BTreeSet::new();
    let credits = asset_lock_credit_outputs(&record.transaction);
    if credits.is_empty() {
        return Ok((owned_scripts, tracked_credits));
    }
    let sql = if has_credit_key_evidence_table(conn)? {
        "SELECT EXISTS(SELECT 1 FROM core_address_pool \
             WHERE wallet_id = ?1 AND script = ?2 AND account_type NOT IN (?3, ?4)) \
         OR EXISTS(SELECT 1 FROM core_credit_key_evidence \
             WHERE wallet_id = ?1 AND script_pubkey = ?2 AND account_type NOT IN (?3, ?4))"
    } else {
        "SELECT EXISTS(SELECT 1 FROM core_address_pool \
             WHERE wallet_id = ?1 AND script = ?2 AND account_type NOT IN (?3, ?4))"
    };
    let mut probe = conn.prepare_cached(sql)?;
    let mut missing_from_pool = Vec::new();
    let mut non_pool_scripts = BTreeSet::new();
    for (credit_index, output) in credits.iter().enumerate() {
        if owned_scripts.contains(&output.script_pubkey) {
            continue;
        }
        if non_pool_scripts.contains(&output.script_pubkey) {
            missing_from_pool.push(credit_index);
            continue;
        }
        let key = params![
            wallet_id.as_slice(),
            output.script_pubkey.as_bytes(),
            DASHPAY_EXTERNAL_LABEL,
            PLATFORM_PAYMENT_LABEL
        ];
        if probe.query_row(key, |row| row.get::<_, bool>(0))? {
            owned_scripts.insert(output.script_pubkey.clone());
        } else {
            non_pool_scripts.insert(&output.script_pubkey);
            missing_from_pool.push(credit_index);
        }
    }
    // `record` was loaded via `core_state::get_tx_record`, whose decode already
    // verified `record.txid == record.transaction.txid()` for asset-lock rows.
    for credit_index in missing_from_pool {
        let Ok(vout) = u32::try_from(credit_index) else {
            break;
        };
        if asset_locks::has_validated_credit_lock(
            conn,
            wallet_id,
            record.txid,
            credits,
            credit_index,
        )? {
            tracked_credits.insert(OutPoint::new(record.txid, vout));
        } else {
            break;
        }
    }
    Ok((owned_scripts, tracked_credits))
}

#[cfg(test)]
mod tests {
    use dashcore::transaction::special_transaction::asset_lock::AssetLockPayload;
    use dashcore::transaction::TransactionPayload;
    use dashcore::TxOut;
    use key_wallet::account::{AccountType, StandardAccountType};
    use key_wallet::bip32::ChildIndex;
    use key_wallet::managed_account::transaction_record::TransactionDirection;
    use key_wallet::transaction_checking::{BlockInfo, TransactionType};
    use platform_wallet::changeset::wallet_direction;
    use platform_wallet::test_support::core_fixtures::{
        foreign_address as address, outside, pay, spend_of,
    };
    use platform_wallet::test_support::fold_wallet_records;

    use super::*;
    use crate::sqlite::migrations::oversize_script_db;
    use crate::sqlite::schema::accounts::account_type_db_label;

    const WALLET_ID: WalletId = [0x5Au8; 32];

    #[test]
    fn should_reject_oversize_owned_output_script_before_reading_it() {
        const WALLET: WalletId = WALLET_ID;
        let (mut conn, outpoint) = oversize_script_db(&WALLET);
        let tx = conn.transaction().unwrap();

        let err = owned_output(&tx, &WALLET, &outpoint, dashcore::Network::Testnet).unwrap_err();

        assert!(
            matches!(err, WalletStorageError::BlobTooLarge { .. }),
            "got {err:?}"
        );
    }

    fn wallet_db(network: &str) -> Connection {
        let mut conn = Connection::open_in_memory().unwrap();
        crate::sqlite::migrations::run(&mut conn).unwrap();
        // The schema CHECK rejects unknown labels; a corrupt or newer file may still carry one.
        conn.pragma_update(None, "ignore_check_constraints", true)
            .unwrap();
        conn.execute(
            "INSERT INTO wallets (wallet_id, network, birth_height) VALUES (?1, ?2, 0)",
            params![&WALLET_ID[..], network],
        )
        .unwrap();
        conn
    }

    fn record(output_values: &[u64], received: &[u64]) -> TransactionRecord {
        let owner = address(7);
        let body = spend_of(&[], output_values.iter().map(|&v| pay(v, &owner)).collect());
        let details = received
            .iter()
            .enumerate()
            .map(|(index, &value)| OutputDetail {
                index: index as u32,
                role: OutputRole::Received,
                address: None,
                value,
            })
            .collect();
        TransactionRecord::new(
            body,
            AccountType::Standard {
                index: ChildIndex::ZERO,
                standard_account_type: StandardAccountType::BIP44Account,
            },
            TransactionContext::Mempool,
            TransactionType::Standard,
            TransactionDirection::Incoming,
            Vec::new(),
            details,
            0,
        )
    }

    fn store(conn: &Connection, record: &TransactionRecord) {
        conn.execute(
            "INSERT INTO core_transactions (wallet_id, txid, finalized, record_blob) \
             VALUES (?1, ?2, 0, ?3)",
            params![
                &WALLET_ID[..],
                record.txid.as_byte_array().as_slice(),
                blob::encode(record).unwrap()
            ],
        )
        .unwrap();
    }

    #[test]
    fn should_report_a_body_conflict_for_the_same_txid_with_another_body() {
        let mut conn = wallet_db("testnet");
        let stored = record(&[1_000], &[]);
        store(&conn, &stored);
        let mut incoming = record(&[2_000], &[]);
        incoming.txid = stored.txid;

        let tx = conn.transaction().unwrap();
        let err = preserve_known_details(&tx, &WALLET_ID, &incoming).unwrap_err();

        assert!(
            matches!(
                err,
                WalletStorageError::TransactionBodyConflict { wallet_id, txid }
                    if wallet_id == WALLET_ID && txid == stored.txid
            ),
            "got {err:?}"
        );
    }

    /// A peer can serve a known txid with BIP144 witnesses attached; the txid
    /// does not commit to them, so the stored body stands and the flush goes on.
    #[test]
    fn should_keep_the_stored_body_when_a_same_txid_body_differs_only_in_witness() {
        let mut conn = wallet_db("testnet");
        let mut stored = record(&[1_000], &[]);
        stored.transaction.input.push(dashcore::TxIn::default());
        stored.txid = stored.transaction.txid();
        store(&conn, &stored);
        let mut incoming = stored.clone();
        incoming.transaction.input[0].witness = dashcore::Witness::from_slice(&[[0xAB]]);
        assert_eq!(incoming.transaction.txid(), stored.txid);
        assert_ne!(incoming.transaction, stored.transaction);

        let tx = conn.transaction().unwrap();
        let merged = preserve_known_details(&tx, &WALLET_ID, &incoming).unwrap();

        assert_eq!(merged.transaction, stored.transaction);
    }

    #[test]
    fn should_report_an_unknown_wallet_network_label() {
        let mut conn = wallet_db("moonnet");
        let tx = conn.transaction().unwrap();

        let err = network(&tx, &WALLET_ID).unwrap_err();

        assert!(
            matches!(
                &err,
                WalletStorageError::UnknownWalletNetwork { wallet_id, label }
                    if *wallet_id == WALLET_ID && label == "moonnet"
            ),
            "got {err:?}"
        );
    }

    #[test]
    fn should_store_mempool_record_with_unrepresentable_net_without_failing_the_round() {
        let mut conn = wallet_db("testnet");
        let value = (1 << 62) + 1;
        let mut live = record(&[value, value], &[value, value]);
        // The live projection saturates a net it cannot represent.
        live.net_amount = i64::MAX;
        let tx = conn.transaction().unwrap();

        core_state::apply(
            &tx,
            &WALLET_ID,
            &CoreChangeSet {
                records: vec![live.clone()],
                ..Default::default()
            },
        )
        .expect("a peer-supplied mempool amount must not fail the round");

        let stored: Vec<u8> = tx
            .query_row(
                "SELECT record_blob FROM core_transactions WHERE wallet_id = ?1 AND txid = ?2",
                params![&WALLET_ID[..], live.txid.as_byte_array().as_slice()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(stored, blob::encode(&live).unwrap());
    }

    #[test]
    fn should_report_a_confirmed_net_amount_that_does_not_fit_i64() {
        let mut conn = wallet_db("testnet");
        let mut stored = record(&[u64::MAX, u64::MAX], &[u64::MAX, u64::MAX]);
        stored.context =
            TransactionContext::InBlock(BlockInfo::new(101, dashcore::BlockHash::all_zeros(), 7));
        store(&conn, &stored);
        conn.execute("UPDATE core_transactions SET height = 101", [])
            .unwrap();
        let tx = conn.transaction().unwrap();

        let err =
            repair_record(&tx, &WALLET_ID, &stored.txid, dashcore::Network::Testnet).unwrap_err();

        assert!(
            matches!(
                err,
                WalletStorageError::NetAmountOverflow { wallet_id, txid, value }
                    if wallet_id == WALLET_ID
                        && txid == stored.txid
                        && value == 2 * i128::from(u64::MAX)
            ),
            "got {err:?}"
        );
    }

    /// The direction case table; pins the rule repair takes from
    /// `platform_wallet`, which Swift's history reconciliation
    /// (dashpay/platform#5417) consumes.
    #[test]
    fn should_classify_repaired_direction_like_the_swift_sdk() {
        use TransactionDirection::{CoinJoin, Incoming, Internal, Outgoing};
        use TransactionType::{AssetLock, Standard};
        // (type, spends ours, has owned output, has external output,
        //  owns every credit, expected)
        let cases = [
            (Standard, true, true, false, false, Internal),
            (Standard, true, true, true, false, Outgoing),
            (Standard, true, false, false, false, Outgoing),
            (AssetLock, true, false, false, true, Internal),
            (AssetLock, true, true, false, true, Internal),
            (AssetLock, true, false, true, true, Outgoing),
            (AssetLock, true, false, false, false, Outgoing),
            (AssetLock, true, true, false, false, Outgoing),
            (Standard, false, true, false, false, Incoming),
            (
                TransactionType::CoinJoin,
                true,
                true,
                false,
                false,
                CoinJoin,
            ),
        ];
        for (kind, spends_ours, has_ours, has_external, owns_credits, expected) in cases {
            assert_eq!(
                wallet_direction(kind, spends_ours, has_ours, has_external, owns_credits),
                expected,
                "{kind:?} spends_ours={spends_ours} has_ours={has_ours} \
                 has_external={has_external} owns_credits={owns_credits}"
            );
        }
    }

    const FUNDING: u64 = 100_000_000;
    const LOCK_CREDIT: u64 = 60_000_000;
    const LOCK_FEE: u64 = 1_000;

    fn bip44() -> AccountType {
        AccountType::Standard {
            index: ChildIndex::ZERO,
            standard_account_type: StandardAccountType::BIP44Account,
        }
    }

    /// The funding account's record upstream emits for a spend of one
    /// wallet coin worth [`FUNDING`], classified the way upstream
    /// `record_transaction` does. `outputs` are `(script, value, role)`.
    fn funding_slice(
        kind: TransactionType,
        outputs: &[(ScriptBuf, u64, OutputRole)],
    ) -> TransactionRecord {
        let outputs_of = outputs.iter().map(|(script, value, _)| TxOut {
            value: *value,
            script_pubkey: script.clone(),
        });
        let mut body = spend_of(&[outside(0x11)], outputs_of.collect());
        body.version = 3;
        let details: Vec<OutputDetail> = outputs
            .iter()
            .enumerate()
            .map(|(index, (script, value, role))| OutputDetail {
                index: index as u32,
                role: *role,
                address: Address::from_script(script, dashcore::Network::Testnet).ok(),
                value: *value,
            })
            .collect();
        let owned: u64 = details
            .iter()
            .filter(|d| is_owned(d.role))
            .map(|d| d.value)
            .sum();
        let has_sent = details.iter().any(|d| d.role == OutputRole::Sent);
        let direction = if !has_sent && owned > 0 {
            TransactionDirection::Internal
        } else {
            TransactionDirection::Outgoing
        };
        TransactionRecord::new(
            body,
            bip44(),
            TransactionContext::Mempool,
            kind,
            direction,
            vec![InputDetail {
                index: 0,
                value: FUNDING,
                address: address(1),
            }],
            details,
            owned as i64 - FUNDING as i64,
        )
    }

    /// The keys account's thin marker for an asset lock: `Internal`, no
    /// details, net `+credit` (the OP_RETURN output's value).
    fn keys_marker(funding: &TransactionRecord) -> TransactionRecord {
        let credit = funding.transaction.output[0].value;
        TransactionRecord::new(
            funding.transaction.clone(),
            AccountType::AssetLockAddressTopUp,
            TransactionContext::Mempool,
            TransactionType::AssetLock,
            TransactionDirection::Internal,
            Vec::new(),
            Vec::new(),
            credit as i64,
        )
    }

    /// `record` with an asset-lock payload whose credit outputs pay `credits`.
    fn with_credits(mut record: TransactionRecord, credits: &[Address]) -> TransactionRecord {
        let credit_outputs = credits
            .iter()
            .map(|credit| pay(LOCK_CREDIT / credits.len() as u64, credit))
            .collect();
        record.transaction.special_transaction_payload = Some(
            TransactionPayload::AssetLockPayloadType(AssetLockPayload::new(credit_outputs)),
        );
        record.txid = record.transaction.txid();
        record
    }

    /// A persisted address-pool row holding `script` for `account_type`.
    fn pool_row(conn: &Connection, account_type: &AccountType, index: u32, script: &ScriptBuf) {
        conn.execute(
            "INSERT INTO core_address_pool \
             (wallet_id, account_type, account_index, pool_type, address_index, script) \
             VALUES (?1, ?2, 0, 2, ?3, ?4)",
            params![
                &WALLET_ID[..],
                account_type_db_label(account_type),
                index,
                script.as_bytes()
            ],
        )
        .unwrap();
    }

    /// The live projection and the SQLite repair must agree on a row's
    /// net and direction, or the row flips each time storage repairs
    /// what the live path just wrote. Covers the asset-lock shapes (no
    /// change, change, paying an external output), credits paying the
    /// wallet's own, a foreign, a mixed or a contact's key, and a plain
    /// cross-account transfer. Live credit ownership comes from the
    /// wallet's keys, repair's from the persisted pool rows of those keys.
    #[test]
    fn should_repair_live_folded_records_without_changing_their_accounting() {
        let burn = || ScriptBuf::new_op_return(&[]);
        let change = FUNDING - LOCK_CREDIT - LOCK_FEE;
        // With no change, everything but the fee is burned into credits.
        let lock_no_change = funding_slice(
            TransactionType::AssetLock,
            &[(burn(), FUNDING - LOCK_FEE, OutputRole::Unspendable)],
        );
        let lock_change = funding_slice(
            TransactionType::AssetLock,
            &[
                (burn(), LOCK_CREDIT, OutputRole::Unspendable),
                (address(2).script_pubkey(), change, OutputRole::Change),
            ],
        );
        let lock_external = funding_slice(
            TransactionType::AssetLock,
            &[
                (burn(), LOCK_CREDIT, OutputRole::Unspendable),
                (
                    address(2).script_pubkey(),
                    change - 5_000,
                    OutputRole::Change,
                ),
                (address(9).script_pubkey(), 5_000, OutputRole::Sent),
            ],
        );
        // Output 0 lands on a second account of the same wallet, which the
        // funding account's local view can only call `Sent`.
        let transfer = funding_slice(
            TransactionType::Standard,
            &[(
                address(3).script_pubkey(),
                FUNDING - LOCK_FEE,
                OutputRole::Sent,
            )],
        );
        let mut transfer_receiver = transfer.clone();
        transfer_receiver.account_type = AccountType::Standard {
            index: ChildIndex::new_const(1),
            standard_account_type: StandardAccountType::BIP44Account,
        };
        transfer_receiver.direction = TransactionDirection::Incoming;
        transfer_receiver.input_details.clear();
        transfer_receiver.output_details[0].role = OutputRole::Received;
        transfer_receiver.net_amount = (FUNDING - LOCK_FEE) as i64;

        let lock_net = -((LOCK_CREDIT + LOCK_FEE) as i64);
        let (own, foreign, contact, platform) = (address(5), address(6), address(8), address(10));
        let lock = |funding: &TransactionRecord, credits: &[Address]| {
            let funding = with_credits(funding.clone(), credits);
            let keys = keys_marker(&funding);
            vec![funding, keys]
        };
        use TransactionDirection::{Internal, Outgoing};
        let cases = [
            (
                "asset lock, no change",
                lock(&lock_no_change, std::slice::from_ref(&own)),
                Internal,
                -(FUNDING as i64),
            ),
            (
                "asset lock, change",
                lock(&lock_change, std::slice::from_ref(&own)),
                Internal,
                lock_net,
            ),
            (
                "asset lock, no change, funding slice alone",
                vec![with_credits(
                    lock_no_change.clone(),
                    std::slice::from_ref(&own),
                )],
                Internal,
                -(FUNDING as i64),
            ),
            (
                "asset lock paying an external output",
                lock(&lock_external, std::slice::from_ref(&own)),
                Outgoing,
                lock_net - 5_000,
            ),
            (
                "asset lock, foreign credit",
                lock(&lock_change, std::slice::from_ref(&foreign)),
                Outgoing,
                lock_net,
            ),
            (
                "asset lock, mixed credits",
                lock(&lock_change, &[own.clone(), foreign]),
                Outgoing,
                lock_net,
            ),
            (
                "asset lock, contact's credit",
                lock(&lock_change, std::slice::from_ref(&contact)),
                Outgoing,
                lock_net,
            ),
            (
                "asset lock, platform-payment credit",
                lock(&lock_change, std::slice::from_ref(&platform)),
                Outgoing,
                lock_net,
            ),
            (
                "asset lock, no payload",
                vec![lock_change.clone(), keys_marker(&lock_change)],
                Outgoing,
                lock_net,
            ),
            (
                "cross-account transfer",
                vec![transfer, transfer_receiver],
                Internal,
                -(LOCK_FEE as i64),
            ),
        ];
        let contact_account = AccountType::DashpayExternalAccount {
            index: ChildIndex::ZERO,
            user_identity_id: [1; 32],
            friend_identity_id: [2; 32],
        };
        for (name, mut records, direction, net) in cases {
            let owned_credits = BTreeSet::from([own.script_pubkey()]);
            fold_wallet_records(&mut records, &owned_credits);
            assert_eq!(records.len(), 1, "{name}");
            let live = &records[0];
            assert_eq!(live.direction, direction, "{name}: live direction");
            assert_eq!(live.net_amount, net, "{name}: live net");

            let mut conn = wallet_db("testnet");
            pool_row(
                &conn,
                &AccountType::IdentityRegistration,
                0,
                &own.script_pubkey(),
            );
            pool_row(&conn, &contact_account, 0, &contact.script_pubkey());
            let platform_account = AccountType::PlatformPayment {
                account: ChildIndex::ZERO,
                key_class: ChildIndex::ZERO,
            };
            pool_row(&conn, &platform_account, 0, &platform.script_pubkey());
            store(&conn, live);
            let tx = conn.transaction().unwrap();
            repair_record(&tx, &WALLET_ID, &live.txid, dashcore::Network::Testnet).unwrap();
            let repaired = prior_record(&tx, &WALLET_ID, &live.txid).unwrap().unwrap();

            assert_eq!(
                repaired.direction, live.direction,
                "{name}: repaired direction"
            );
            assert_eq!(repaired.net_amount, live.net_amount, "{name}: repaired net");
        }
    }
}
