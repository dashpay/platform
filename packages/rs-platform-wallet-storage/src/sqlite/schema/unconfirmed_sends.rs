//! The unconfirmed sends of a wallet, for the load to apply and broadcast again.
//!
//! This store has the inputs of a send as spent from the moment it hears of the send, and a wallet
//! takes a transaction for its own send only while it holds a coin that the transaction spends. So
//! the inputs come back here, in the loaded state only, and the load spends them again. Nothing is
//! written.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::time::{SystemTime, UNIX_EPOCH};

use dashcore::{OutPoint, Transaction, Txid};
use key_wallet::managed_account::transaction_record::TransactionRecord;
use key_wallet::transaction_checking::TransactionContext;
use platform_wallet::changeset::{
    order_unconfirmed_outgoing, ClientWalletStartState, CoreChangeSet,
};
use platform_wallet::wallet::core::stored_coin::StoredParentState;
use platform_wallet::wallet::core::stored_send::{
    leave_out_transactions_that_cannot_confirm, StoredInputCoin,
};
use platform_wallet::wallet::platform_wallet::WalletId;
use rusqlite::{params, Connection};

use crate::sqlite::error::WalletStorageError;
use crate::sqlite::schema::asset_locks::AssetLocksByAccount;
use crate::sqlite::schema::core_pool::OwningAccount;
use crate::sqlite::schema::{blob, core_state};
use crate::sqlite::util::safe_cast::i64_to_u64;

/// What the store knows of a wallet's unconfirmed transactions.
#[derive(Default)]
pub(crate) struct UnconfirmedSends {
    /// The sends to apply and broadcast again, oldest first.
    sends: Vec<Transaction>,
    /// The other unconfirmed transactions: incoming ones, and those that fund an asset lock, which
    /// the load applies from the lock's row.
    related: Vec<Transaction>,
    /// When the store first had each send.
    first_seen: BTreeMap<Txid, u64>,
    /// Every stored spender of a coin that one of these transactions spends.
    coins: Vec<StoredInputCoin>,
}

impl UnconfirmedSends {
    /// Find them in `state` and `asset_locks`, and give `state` the coins back that the sends and the
    /// unsettled locks spend.
    ///
    /// A coin comes back only if the load applies every stored spender of it again. It stays spent
    /// if one of them is in a block, funds an asset lock that the network accepted, or is a send
    /// from before the store kept times, and also while a sweep holds it.
    ///
    /// Nothing that a transaction in a block or such an old send builds on is applied again: the
    /// load would credit its change, and the wallet does not know of the transaction that spent it.
    ///
    /// The coins of a lock come back too. A send whose change it spent would credit that change
    /// again otherwise, and the load applies no unsettled lock that misses an input.
    pub(crate) fn load(
        conn: &Connection,
        wallet_id: &WalletId,
        network: dashcore::Network,
        state: &mut CoreChangeSet,
        utxo_accounts: &mut HashMap<OutPoint, OwningAccount>,
        asset_locks: &AssetLocksByAccount,
    ) -> Result<Self, WalletStorageError> {
        let records: BTreeMap<Txid, &TransactionRecord> = state
            .records
            .iter()
            .map(|record| (record.txid, record))
            .collect();
        // Each lock transaction, and whether the network accepted it. The row says it: the store
        // can have the coins of a lock without a record of it.
        let mut locks: BTreeMap<Txid, (&Transaction, bool)> = BTreeMap::new();
        for lock in asset_locks.values().flat_map(BTreeMap::values) {
            let is_accepted = lock.status.is_accepted_by_core();
            let known = locks.entry(lock.out_point.txid);
            known.or_insert((&lock.transaction, false)).1 |= is_accepted;
        }

        let is_send = |record: &TransactionRecord| {
            !record.is_confirmed() && spends_own(record) && !locks.contains_key(&record.txid)
        };
        if locks.is_empty() && !records.values().any(|record| is_send(record)) {
            return Ok(Self::default());
        }
        // A send without a time was stored before V037, which only this store can have. The shared
        // rule takes a send without a time for a recent one, so handing these over would broadcast
        // every old lost send at the first start after the update. They keep their coins spent.
        let times = first_seen(conn, wallet_id)?;
        let has_time: HashSet<Txid> = times.iter().map(|(txid, _)| *txid).collect();
        let not_applied = records
            .values()
            .filter(|record| {
                record.is_confirmed() || (is_send(record) && !has_time.contains(&record.txid))
            })
            .map(|record| record.txid);
        let built_on = with_ancestors(not_applied, |txid| {
            let record = records.get(txid).map(|record| &record.transaction);
            record.or_else(|| locks.get(txid).map(|(transaction, _)| *transaction))
        });

        let mut found = Self::default();
        for (txid, first_seen) in times {
            let record = records.get(&txid).filter(|record| is_send(record));
            if let Some(record) = record.filter(|_| !built_on.contains(&txid)) {
                found.first_seen.insert(txid, first_seen);
                found.sends.push(record.transaction.clone());
            }
        }
        let mut applied_again: HashSet<Txid> = found.first_seen.keys().copied().collect();
        for (txid, (transaction, is_accepted)) in &locks {
            if !records.get(txid).is_some_and(|lock| lock.is_confirmed()) {
                found.related.push((*transaction).clone());
                if !is_accepted && !built_on.contains(txid) {
                    applied_again.insert(*txid);
                }
            }
        }
        let incoming = records.values().filter(|record| {
            !record.is_confirmed() && !spends_own(record) && !locks.contains_key(&record.txid)
        });
        found
            .related
            .extend(incoming.map(|record| record.transaction.clone()));

        let spent: HashSet<OutPoint> = found
            .sends
            .iter()
            .chain(&found.related)
            .flat_map(inputs)
            .collect();
        let recorded = records.values().map(|record| {
            let has_instant_lock = state
                .instant_locks_for_non_final_records
                .contains_key(&record.txid);
            let spender_state = spender_state(record, has_instant_lock);
            (record.txid, &record.transaction, spender_state)
        });
        let unrecorded = locks
            .iter()
            .filter(|(txid, _)| !records.contains_key(*txid))
            .map(|(txid, (transaction, _))| (*txid, *transaction, StoredParentState::Unconfirmed));
        let mut come_back: BTreeSet<OutPoint> = BTreeSet::new();
        let mut stay_spent: HashSet<OutPoint> = HashSet::new();
        for (spender, transaction, spender_state) in recorded.chain(unrecorded) {
            for outpoint in inputs(transaction).filter(|coin| spent.contains(coin)) {
                found.coins.push(StoredInputCoin {
                    outpoint,
                    spender,
                    spender_state,
                });
                if applied_again.contains(&spender) {
                    come_back.insert(outpoint);
                } else {
                    stay_spent.insert(outpoint);
                }
            }
        }

        for outpoint in come_back.into_iter().filter(|c| !stay_spent.contains(c)) {
            let funding = records.get(&outpoint.txid).copied();
            let Some((coin, owner)) = core_state::spent_coin(
                conn,
                wallet_id,
                network,
                &outpoint,
                funding,
                &state.outpoint_locks,
            )?
            else {
                continue;
            };
            state.new_utxos.push(coin);
            if let Some(owner) = owner {
                utxo_accounts.insert(outpoint, owner);
            }
        }
        Ok(found)
    }

    /// Put the sends into `state`, except those that are not to be applied again.
    pub(crate) fn hand_over(self, state: &mut ClientWalletStartState) {
        let offered = self.sends.len();
        state.unconfirmed_outgoing_txs = order_unconfirmed_outgoing(self.sends);
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |time| time.as_secs());
        let left_out = leave_out_transactions_that_cannot_confirm(
            state,
            &self.related,
            &self.coins,
            &self.first_seen,
            now,
        );
        if offered == 0 && left_out.cannot_confirm.is_empty() {
            return;
        }
        tracing::info!(
            wallet_id = %hex::encode(state.wallet_info.wallet_id),
            offered,
            left_off_cannot_confirm = left_out.sends,
            left_off_too_old = left_out.too_old,
            cannot_confirm = left_out.cannot_confirm.len(),
            coins_left_out = left_out.coins,
            "load: unconfirmed sends"
        );
        tracing::debug!(?left_out, "load: what can never confirm, and why");
    }
}

/// When the store first had each transaction, oldest first. A row from before V037 has no time and is
/// not among them. Whether a transaction is in a block is for its record to say: the height column
/// can differ from it under Recovery.
fn first_seen(
    conn: &Connection,
    wallet_id: &WalletId,
) -> Result<Vec<(Txid, u64)>, WalletStorageError> {
    let mut stmt = conn.prepare_cached(
        "SELECT length(txid), txid, first_seen FROM core_transactions \
         WHERE wallet_id = ?1 AND first_seen IS NOT NULL \
         ORDER BY first_seen, rowid",
    )?;
    let mut rows = stmt.query(params![wallet_id.as_slice()])?;
    let mut times = Vec::new();
    while let Some(row) = rows.next()? {
        blob::check_fixed_width(row.get(0)?, 32, "core_transactions.txid")?;
        let txid = Txid::from_slice(&row.get::<_, Vec<u8>>(1)?)?;
        times.push((
            txid,
            i64_to_u64("core_transactions.first_seen", row.get(2)?)?,
        ));
    }
    Ok(times)
}

/// `txids` and every transaction they build on, as far as `transaction_of` knows them.
fn with_ancestors<'a>(
    txids: impl Iterator<Item = Txid>,
    transaction_of: impl Fn(&Txid) -> Option<&'a Transaction>,
) -> HashSet<Txid> {
    let mut found = HashSet::new();
    let mut next: Vec<Txid> = txids.collect();
    while let Some(txid) = next.pop() {
        if let Some(transaction) = transaction_of(&txid) {
            if found.insert(txid) {
                next.extend(inputs(transaction).map(|coin| coin.txid));
            }
        }
    }
    found
}

fn inputs(transaction: &Transaction) -> impl Iterator<Item = OutPoint> + '_ {
    transaction.input.iter().map(|input| input.previous_output)
}

fn spends_own(record: &TransactionRecord) -> bool {
    !record.input_details.is_empty()
}

fn spender_state(record: &TransactionRecord, has_instant_lock: bool) -> StoredParentState {
    match record.block_info() {
        Some(block) => StoredParentState::InBlock {
            height: block.height(),
        },
        None if has_instant_lock
            || matches!(record.context, TransactionContext::InstantSend(_)) =>
        {
            StoredParentState::InstantLocked
        }
        None => StoredParentState::Unconfirmed,
    }
}
