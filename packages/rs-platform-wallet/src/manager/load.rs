//! Hydrate a [`PlatformWalletManager`] from its persister.

use std::collections::btree_map::Entry;
#[cfg(feature = "shielded")]
use std::collections::BTreeSet;
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use crate::changeset::{
    funding_txids, history_accounting, AccountAddressPoolEntry, ClientStartState,
    ClientWalletStartState, PersistenceCapabilities, PlatformWalletPersistence, UnaccountedHistory,
};
use crate::error::PlatformWalletError;
use crate::wallet::address_pool_restore::{
    credit_output_scripts, extend_funding_pools_past_paid, restore_address_rows, GapRows,
};
use crate::wallet::asset_lock::catch_up::interrupted_locks;
use crate::wallet::asset_lock::funding_account::funding_family;
use crate::wallet::asset_lock::tracked::TrackedAssetLock;
use crate::wallet::asset_lock::unsent_locks::{keep_coins_of, small_unsent_locks, UnsentLocks};
use crate::wallet::asset_lock::unsettled_spends::replay_unsettled_lock_spends;
use crate::wallet::core::{send, WalletGeneration, WatchedSend};
use crate::wallet::identity::network::{
    drop_replaced_accounts_of_broken_channels, widen_receive_window, DashPayView,
};
use crate::wallet::identity::IdentityManager;
use crate::wallet::ledger::WalletLedger;
use crate::wallet::outpoint_locks::persist_outpoint_locks;
use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};
use crate::wallet::PlatformWallet;

use std::time::Duration;

use crate::broadcaster::{BroadcastError, SpvBroadcaster, TransactionBroadcaster};
use dashcore::{OutPoint, ScriptBuf};
use dpp::prelude::Identifier;
use key_wallet::account::account_collection::DashpayAccountKey;
use key_wallet::account::derivation::AccountDerivation;
use key_wallet::account::{AccountType, StandardAccountType};
use key_wallet::managed_account::address_pool::{AddressPool, AddressPoolType};
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::transaction_checking::transaction_context::TransactionContext;
use key_wallet::transaction_checking::wallet_checker::WalletTransactionChecker;
use key_wallet::wallet::managed_wallet_info::ManagedWalletInfo;
use key_wallet::wallet::Wallet;

use super::accessors::is_watch_only_contact;
use super::{run_blocking_load, PlatformWalletManager};

const RESEND_TRANSPORT_READY_WAIT: Duration = Duration::from_secs(90);

/// The sends of one loaded wallet that go to the network again.
struct PendingResends {
    ledger: Arc<WalletLedger>,
    broadcaster: Arc<SpvBroadcaster>,
    sends: Vec<(dashcore::Transaction, WatchedSend)>,
}

impl<P: PlatformWalletPersistence + 'static> PlatformWalletManager<P> {
    /// Load the full [`ClientStartState`] from the configured persister
    /// and rehydrate the manager's `wallet_manager` and `wallets` maps.
    ///
    /// For each persisted wallet this builds a `PlatformWalletInfo` from the snapshot (core wallet
    /// info, identity manager, tracked asset locks) and inserts the `(Wallet, PlatformWalletInfo)`
    /// pair into the inner [`WalletManager`]. A matching [`PlatformWallet`] handle is then
    /// constructed and registered in `self.wallets`.
    ///
    /// If the snapshot includes platform-address provider state, each per-wallet slice is handed to
    /// [`PlatformAddressWallet::initialize_from_persisted`](crate::wallet::platform_addresses::PlatformAddressWallet::initialize_from_persisted);
    /// wallets missing from that slice get a fresh
    /// [`PlatformAddressWallet::initialize`](crate::wallet::platform_addresses::PlatformAddressWallet::initialize).
    ///
    /// A load that succeeds starts the manager's own work on what an earlier process left: it
    /// looks for the outcome of pending operations, and finishes asset locks that have no proof.
    /// That work needs a multi-thread Tokio runtime. On any other runtime the load succeeds and
    /// none of it runs: such a lock then waits for
    /// [`resume_asset_lock`](crate::wallet::asset_lock::manager::AssetLockManager::resume_asset_lock).
    ///
    /// # Errors
    ///
    /// Returns [`PersisterLoad`](PlatformWalletError::PersisterLoad) when the persister cannot
    /// produce the snapshot, or, as a transient failure, when it has yet to follow a chain fork of a
    /// wallet removed since: the snapshot would hold the replaced blocks. Returns
    /// [`PersisterRestore`](PlatformWalletError::PersisterRestore) when a
    /// wallet in the snapshot cannot have its platform-address state rebuilt. A persisted wallet
    /// whose id disagrees with its own key material, or one the inner [`WalletManager`] refuses, is
    /// neither a read nor a restore failure and stays
    /// [`WalletCreation`](PlatformWalletError::WalletCreation).
    ///
    /// Persister errors surface after one attempt so the caller controls retry
    /// policy. The synchronous read runs on the blocking pool.
    ///
    /// Any `Err` rolls back partial inserts and leaves the manager usable: fix the store and call
    /// again, or reconstruct. Reconstructing over the same path needs every strong persister
    /// reference released first. Dropping the manager releases its own references; wallet handles,
    /// workers and in-flight operations can retain others. [`shutdown`](Self::shutdown) takes
    /// `&self`, so it cannot release the manager's own `Arc<P>`.
    ///
    /// [`WalletManager`]: key_wallet_manager::WalletManager
    pub async fn load_from_persistor(&self) -> Result<(), PlatformWalletError> {
        let persister = Arc::clone(&self.persister);
        let start_state = match run_blocking_load(move || persister.load()).await {
            Ok(state) => state,
            Err(e) => {
                tracing::debug!(error = ?e, "persister load failed during rehydration");
                return Err(PlatformWalletError::from_load_failure(e));
            }
        };
        let ClientStartState {
            mut platform_addresses,
            wallets,
            #[cfg(feature = "shielded")]
            shielded,
            retained_private_contact_scan_states,
        } = start_state;
        #[cfg(feature = "shielded")]
        let bound_shielded: BTreeSet<WalletId> = shielded
            .viewing_keys
            .keys()
            .map(|id| id.wallet_id)
            .collect();

        self.load_tracked_masternodes_from_persistence().await;

        // Track every wallet successfully inserted into
        // `wallet_manager` and `self.wallets` during this call so the
        // batch is transactional: if any later iteration fails (id
        // mismatch, `initialize_from_persisted` error), we walk back
        // every prior insert before bailing. Without this, a clean
        // retry would collide on `WalletManager::insert_wallet`
        // returning `WalletAlreadyExists` for every previously-loaded
        // wallet — half-poisoning the manager until the process
        // restarts. The orphan state is observable across the FFI
        // boundary with no Swift-side reset path, so transactional
        // semantics matter for this hydration API.
        let mut inserted_in_manager: Vec<WalletId> = Vec::new();
        let mut pending_resends: Vec<PendingResends> = Vec::new();
        let mut inserted_in_wallets: Vec<(WalletId, Arc<crate::wallet::core::WalletGeneration>)> =
            Vec::new();
        let mut interrupted_by_wallet = Vec::new();
        let mut load_error: Option<PlatformWalletError> = None;
        let mut load_locks_by_wallet: BTreeMap<WalletId, Vec<OutPoint>> = BTreeMap::new();
        // Wallets this load found already registered and skipped. Their
        // accounting backfill still runs below: one that did not complete at
        // an earlier load is retried by this one.
        let mut already_registered: Vec<WalletId> = Vec::new();

        let mut pending: std::collections::VecDeque<(WalletId, ClientWalletStartState, bool)> =
            wallets
                .into_iter()
                .map(|(wallet_id, state)| (wallet_id, state, false))
                .collect();
        let mut held = None;

        'load: while let Some((expected_wallet_id, wallet_state, reread)) = pending.pop_front() {
            let ClientWalletStartState {
                mut wallet,
                mut wallet_info,
                mut identity_manager,
                unused_asset_locks,
                unconfirmed_outgoing_txs,
                dashpay_backfill,
                funding_issuance_floors,
            } = wallet_state;

            widen_contact_receive_windows(&wallet, &mut wallet_info);

            let mut replay_locks = Vec::new();
            if !unconfirmed_outgoing_txs.is_empty() {
                let mut replayed = 0usize;
                for tx in &unconfirmed_outgoing_txs {
                    let result = wallet_info
                        .check_core_transaction(
                            tx,
                            TransactionContext::Mempool,
                            &mut wallet,
                            true,
                            true,
                        )
                        .await;
                    replay_locks.extend(result.locked_outpoints);
                    if result.is_relevant {
                        replayed += 1;
                    }
                }
                tracing::info!(
                    wallet_id = %hex::encode(expected_wallet_id),
                    offered = unconfirmed_outgoing_txs.len(),
                    replayed,
                    "load: replayed unconfirmed outgoing sends"
                );
            }

            let mut tracked_asset_locks = BTreeMap::new();
            for (_account_index, account_locks) in unused_asset_locks {
                tracked_asset_locks.extend(account_locks);
            }

            // After the sends, so a payment that took a lock's input first keeps it. The locks are
            // not added to `pending_resends`: the catch-up loop sends them.
            let mut replayed_lock_spends = BTreeMap::new();
            let mut unsent_locks = UnsentLocks::new();
            if !tracked_asset_locks.is_empty() {
                let small = small_unsent_locks(&wallet_info, &tracked_asset_locks);
                let (may_stay_unsent, others): (Vec<_>, Vec<_>) = tracked_asset_locks
                    .values()
                    .partition(|lock| small.contains(&lock.out_point));
                let replay =
                    replay_unsettled_lock_spends(&mut wallet, &mut wallet_info, others).await;
                unsent_locks = keep_coins_of(&mut wallet_info, may_stay_unsent);
                tracing::info!(
                    wallet_id = %hex::encode(expected_wallet_id),
                    replayed = replay.replayed.len(),
                    settled = replay.settled,
                    inputs_gone = replay.inputs_gone,
                    contested = replay.contested,
                    may_stay_unsent = unsent_locks.len(),
                    "load: replayed unsettled asset lock spends"
                );
                replayed_lock_spends = replay.replayed;
            }

            let wallet_id = wallet.compute_wallet_id();
            let interrupted = interrupted_locks(&tracked_asset_locks);

            for pool in extend_funding_pools_past_paid(
                &wallet,
                &mut wallet_info,
                &credit_scripts_on_chain(tracked_asset_locks.values()),
            ) {
                tracing::warn!(
                    wallet_id = %hex::encode(expected_wallet_id),
                    account_type = ?pool.account_type,
                    pool_type = ?pool.pool_type,
                    error = %pool.error,
                    "load: a funding pool could not be extended past the locks it paid for"
                );
            }

            let generation = Arc::new(WalletGeneration::with_fences(
                self.in_broadcast_fences_for(&wallet_id),
            ));
            // The replay above recorded them, and SPV sweeps as soon as the wallet is in the
            // manager, long before the resend.
            let resends: Vec<_> = unconfirmed_outgoing_txs
                .into_iter()
                .map(|tx| {
                    let watched = generation.sends_in_flight().watch(&tx);
                    (tx, watched)
                })
                .collect();
            // Mirror the inner `ManagedWalletInfo.balance` (already
            // recomputed from the freshly-loaded UTXO set on the FFI
            // side via `update_balance`) into the lock-free `Arc` the
            // UI reads. Without this, `wallet.balance()` reports zero
            // for restored wallets even though the per-account totals
            // and the inner `core_wallet.balance` are correct.
            // `WalletBalance::set` is `pub(crate)`, which is why this
            // step has to live inside `platform_wallet` rather than
            // the FFI loader.
            let core_balance = &wallet_info.balance;
            generation.set(
                core_balance.confirmed(),
                core_balance.unconfirmed(),
                core_balance.immature(),
                core_balance.locked(),
            );
            let mut platform_info = PlatformWalletInfo {
                identity_manager: {
                    if !self
                        .persister
                        .persistence_capabilities()
                        .contains(PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART)
                    {
                        identity_manager.forget_private_contact_scan_state();
                    }
                    let mut identity_manager = IdentityManager::from(identity_manager);
                    identity_manager.retain_private_payment_markers(
                        retained_private_contact_scan_states
                            .get(&expected_wallet_id)
                            .into_iter()
                            .flat_map(|records| records.iter())
                            .filter(|(_, record)| record.private_payments_unresolved)
                            .map(|(owner, _)| *owner),
                    );
                    identity_manager
                },
                tracked_asset_locks,
                dashpay_backfill,
                funding_issuance_floors,
                replayed_lock_spends,
                unsent_locks,
                ..PlatformWalletInfo::from_core(wallet_info, Arc::clone(&generation))
            };
            // A marker suppresses the startup rebuild. Discard it if any pooled address is not
            // derived from the current xpub: rotation can leave a stale pool. Backends without
            // durable marker support always rebuild; skip their pool validation
            // (dashpay/platform#4302).
            if crate::changeset::persists_outbound_account_markers(&*self.persister) {
                let distrusted =
                    distrust_markers_of_foreign_external_pools(&wallet, &mut platform_info);
                if distrusted > 0 {
                    tracing::warn!(
                        wallet_id = %hex::encode(expected_wallet_id),
                        contacts = distrusted,
                        "load: restored DashPay external pools hold addresses their current \
                         xpub does not derive; their accounts will be rebuilt"
                    );
                }
            } else {
                let cleared = clear_restored_outbound_markers(&mut platform_info);
                if cleared > 0 {
                    tracing::info!(
                        wallet_id = %hex::encode(expected_wallet_id),
                        contacts = cleared,
                        "load: this backend does not keep outbound-account markers durably; \
                         restored markers are not trusted"
                    );
                }
            }
            crate::wallet::asset_lock::sync::recovery::seed_observed_input_conflicts(
                &platform_info,
            );

            let loaded_cursor = platform_info.core_wallet.metadata.synced_height;

            if wallet_id != expected_wallet_id {
                load_error = Some(PlatformWalletError::WalletCreation(format!(
                    "Persisted wallet id {} does not match recomputed id {}",
                    hex::encode(expected_wallet_id),
                    hex::encode(wallet_id)
                )));
                break 'load;
            }

            // Lock cursors before the manager, skip existing registrations and roll back only
            // this load's inserts. Seed the cursor before publication so a new SPV commit cannot
            // be overwritten. A predecessor's durable cursor wins; a lower loaded height must be
            // stored as a reset in its epoch alongside the backfill record.
            //
            // A previous registration may have rotated an xpub without moving the cursor.
            // Re-read under the cursor lock and keep it through publication: otherwise the same
            // account key can vouch for scripts this snapshot never scanned
            // (dashpay/platform#4302).
            let commits;
            {
                let mut durable_cursors = match held.take() {
                    Some(guard) => guard,
                    None => self.durable_cursors.lock().await,
                };
                if self
                    .wallet_manager
                    .read()
                    .await
                    .get_wallet(&wallet_id)
                    .is_some()
                {
                    already_registered.push(wallet_id);
                    continue 'load;
                }
                if let Err(e) = self.refuse_a_store_behind_a_fork(&wallet_id) {
                    load_error = Some(e);
                    break 'load;
                }
                if !reread && durable_cursors.contains_key(&wallet_id) {
                    let persister = Arc::clone(&self.persister);
                    let current = match run_blocking_load(move || persister.load()).await {
                        Ok(mut state) => state.wallets.remove(&expected_wallet_id),
                        Err(e) => {
                            load_error = Some(PlatformWalletError::from_load_failure(e));
                            break 'load;
                        }
                    };
                    match current {
                        Some(state) => {
                            pending.push_front((expected_wallet_id, state, true));
                            held = Some(durable_cursors);
                        }
                        None => tracing::warn!(
                            wallet_id = %hex::encode(expected_wallet_id),
                            "load: the wallet is no longer on the host; not publishing its \
                             stale snapshot"
                        ),
                    }
                    continue 'load;
                }
                // Coverage for a receival account this wallet did not restore
                // vouches for scripts nothing will watch; it is dropped here,
                // and from the host before the wallet is published, exactly
                // as registration does (dashpay/platform#4302 review).
                let dropped = super::retain_coverage_for_held_accounts(
                    &mut platform_info.dashpay_backfill,
                    &platform_info.core_wallet,
                );
                match self.settle_published_backfill(
                    &mut durable_cursors,
                    wallet_id,
                    std::mem::take(&mut platform_info.dashpay_backfill),
                    dropped,
                    loaded_cursor,
                    loaded_cursor,
                ) {
                    Ok(record) => platform_info.dashpay_backfill = record,
                    Err(e) => {
                        load_error = Some(e);
                        break 'load;
                    }
                }
                let dropped_accounts =
                    drop_replaced_accounts_of_broken_channels(&mut wallet, &mut platform_info);
                if dropped_accounts > 0 {
                    tracing::info!(
                        wallet_id = %hex::encode(expected_wallet_id),
                        dropped_accounts,
                        "load: dropped payment accounts of requests the contacts replaced"
                    );
                }
                let queued = DashPayView::<SpvBroadcaster>::queue_missing_contact_accounts(
                    &mut platform_info,
                );
                if queued > 0 {
                    tracing::info!(
                        wallet_id = %hex::encode(expected_wallet_id),
                        queued,
                        "load: queued the DashPay accounts missing for restored contacts"
                    );
                }
                let mut wm = self.wallet_manager.write().await;
                let mut load_locks = replay_locks;
                load_locks.extend(platform_info.lock_known_masternode_collaterals(
                    &self.tracked_masternodes_service().known_collaterals(),
                ));
                if let Err(e) = wm.insert_wallet(wallet, platform_info) {
                    load_error = Some(PlatformWalletError::WalletCreation(format!(
                        "Failed to register persisted wallet in WalletManager: {}",
                        e
                    )));
                    break 'load;
                }
                commits = self.commits.register(wallet_id);
                if !load_locks.is_empty() {
                    load_locks_by_wallet.insert(wallet_id, load_locks);
                }
                let host_cursor = durable_cursors
                    .get(&wallet_id)
                    .map_or(loaded_cursor, |entry| entry.height);
                durable_cursors
                    .entry(wallet_id)
                    .or_insert(crate::changeset::DurableCursor::at(loaded_cursor));
                self.inherit_rewind_barrier(&mut wm, &wallet_id);
                if loaded_cursor < host_cursor {
                    if let Some(info) = wm.get_wallet_info_mut(&wallet_id) {
                        let epoch = info.rewind_barrier.epoch();
                        info.dashpay_backfill.owe_cursor(loaded_cursor, epoch);
                    }
                }
            }
            inserted_in_manager.push(wallet_id);

            let platform_wallet = self.wallet_session(wallet_id, Arc::clone(&generation), commits);

            // Replay accounting before returning sends to SPV's rebroadcast timer, or another
            // transaction could spend the same inputs. Registration is idempotent per txid. Do
            // not block loading on network acceptance.
            if !resends.is_empty() {
                pending_resends.push(PendingResends {
                    ledger: Arc::clone(platform_wallet.core().ledger()),
                    broadcaster: Arc::clone(&platform_wallet.core().broadcaster),
                    sends: resends,
                });
            }

            if let Some(persisted) = platform_addresses.remove(&wallet_id) {
                if let Err(e) = platform_wallet
                    .platform()
                    .initialize_from_persisted(persisted)
                    .await
                {
                    load_error = Some(PlatformWalletError::from_restore_failure(e));
                    break 'load;
                }
            } else {
                platform_wallet.platform().initialize().await;
            }

            #[cfg(feature = "shielded")]
            if bound_shielded.contains(&wallet_id)
                || platform_wallet
                    .persister()
                    .persists_private_contact_scan_state()
            {
                platform_wallet
                    .persister()
                    .hold_until_private_payments_restored()
                    .await;
            }

            let platform_wallet = Arc::new(platform_wallet);
            self.wallets.rcu(|wallets| {
                let mut wallets = std::collections::BTreeMap::clone(wallets);
                wallets.insert(wallet_id, Arc::clone(&platform_wallet));
                wallets
            });
            inserted_in_wallets.push((wallet_id, Arc::clone(platform_wallet.generation())));
            if !interrupted.is_empty() {
                interrupted_by_wallet.push((Arc::clone(&platform_wallet), interrupted));
            }

            // Seed the atomic balance again after publication. SPV can change the balance
            // between the inner insert and publication, while the event handler cannot yet find
            // this wallet.
            {
                let wm = self.wallet_manager.read().await;
                if let Some(info) = wm.get_wallet_info(&wallet_id) {
                    let b = &info.core_wallet.balance;
                    platform_wallet.balance().set(
                        b.confirmed(),
                        b.unconfirmed(),
                        b.immature(),
                        b.locked(),
                    );
                }
            }
        }
        // A `break` between a re-read and its publication leaves the lock
        // held; the rollback must not run under it.
        drop(held);

        if let Some(err) = load_error {
            let rolled_back = std::cell::RefCell::new(Vec::<WalletId>::new());
            if !inserted_in_wallets.is_empty() {
                self.wallets.rcu(|wallets| {
                    let ours = rollback_targets(&inserted_in_wallets, wallets);
                    let mut next = std::collections::BTreeMap::clone(wallets);
                    for id in &ours {
                        next.remove(id);
                    }
                    *rolled_back.borrow_mut() = ours;
                    next
                });
            }
            let rolled_back = rolled_back.into_inner();
            let still_mapped = self.wallets.load();
            if !inserted_in_manager.is_empty() {
                let mut wm = self.wallet_manager.write().await;
                for id in &inserted_in_manager {
                    let published = inserted_in_wallets.iter().any(|(w, _)| w == id);
                    if published && !rolled_back.contains(id) {
                        if still_mapped.contains_key(id) {
                            tracing::warn!(
                                wallet_id = %hex::encode(id),
                                "rollback after load failure: a new generation was registered \
                                 under this id, leaving the new registration in place"
                            );
                        } else {
                            tracing::warn!(
                                wallet_id = %hex::encode(id),
                                "rollback after load failure: this id was already removed by \
                                 something else; nothing left to roll back"
                            );
                        }
                        continue;
                    }
                    self.forget_txo_reconcile(id);
                    if let Err(e) = self.remove_from_wallet_manager(&mut wm, id) {
                        tracing::warn!(
                            wallet_id = %hex::encode(id),
                            error = %e,
                            "rollback after load failure: remove_wallet failed"
                        );
                    }
                }
            }
            return Err(err);
        }

        persist_outpoint_locks(
            &self.commits,
            &*self.wallet_manager.read().await,
            load_locks_by_wallet,
        );

        // The wallets are published. An SPV client started before this load checked the saved
        // scan heights of the wallets it found then, not of these.
        self.spv_manager.check_saved_scan_heights().await;

        // The wallets are published: look for the outcome of the operations an earlier process
        // sent and did not see the result of.
        self.resume_pending_operations();
        self.catch_up_asset_locks(interrupted_by_wallet);

        #[cfg(feature = "shielded")]
        if let Some(coordinator) = self.shielded_coordinator().await {
            self.restore_private_payments_without_waiting(&coordinator, true)
                .await;
        }

        // Past the rollback point. Accounting is display-only, so a failure
        // here is logged and never fails the load. Every wallet this load saw
        // is offered the backfill, so an unfinished one is retried at the
        // next load; a finished one costs the host one marker read.
        let seen: std::collections::BTreeSet<WalletId> = inserted_in_wallets
            .iter()
            .map(|(wallet_id, _)| *wallet_id)
            .chain(already_registered)
            .collect();
        for wallet_id in seen {
            self.backfill_history_accounting(wallet_id).await;
        }

        for resends in pending_resends {
            let PendingResends {
                ledger,
                broadcaster,
                sends,
            } = resends;
            tokio::spawn(async move {
                if !broadcaster
                    .wait_until_ready(RESEND_TRANSPORT_READY_WAIT)
                    .await
                {
                    tracing::warn!(
                        pending = sends.len(),
                        "load: broadcast transport not ready; leaving unconfirmed \
                         sends for the next launch"
                    );
                    return;
                }
                let total = sends.len();
                for (position, (tx, _watched)) in sends.into_iter().enumerate() {
                    let mut outcome = resend_one(&ledger, broadcaster.as_ref(), &tx).await;

                    if outcome == ResendOutcome::NotSent
                        && broadcaster
                            .wait_until_ready(RESEND_TRANSPORT_READY_WAIT)
                            .await
                    {
                        outcome = resend_one(&ledger, broadcaster.as_ref(), &tx).await;
                    }

                    match outcome {
                        ResendOutcome::Dispatched | ResendOutcome::Superseded => {}
                        ResendOutcome::Abandoned => return,
                        ResendOutcome::NotSent => {
                            tracing::warn!(
                                wallet_id = %hex::encode(ledger.wallet_id()),
                                deferred = total - position,
                                "load: transport refused the send; leaving the rest of the \
                                 batch for the next launch"
                            );
                            return;
                        }
                    }
                }
            });
        }

        Ok(())
    }

    /// Backfill per-wallet accounting for the stored transactions the
    /// persister holds without one (see
    /// [`PlatformWalletPersistence::load_core_history_for_accounting`]).
    /// Nothing is written unless every step succeeds, so a failed backfill
    /// simply runs again at the next load. A transaction whose wallet-signed
    /// input cannot be resolved yet, or whose stored body does not decode,
    /// gets no row and keeps the backfill open (no completion marker), so
    /// the next load retries it.
    async fn backfill_history_accounting(&self, wallet_id: WalletId) {
        let persister = Arc::clone(&self.persister);
        let (unaccounted, undecodable) =
            match run_blocking_load(move || persister.load_core_history_for_accounting(wallet_id))
                .await
            {
                Ok(Some(UnaccountedHistory {
                    transactions,
                    undecodable,
                })) => (transactions, undecodable),
                Ok(None) => return,
                Err(e) => {
                    tracing::warn!(
                        wallet_id = %hex::encode(wallet_id),
                        error = ?e,
                        "load: reading stored history for the accounting backfill failed"
                    );
                    return;
                }
            };
        let needed = {
            let wm = self.wallet_manager.read().await;
            let Some(info) = wm.get_wallet_info(&wallet_id) else {
                return;
            };
            funding_txids(&info.core_wallet, &unaccounted)
        };
        // Fetched without the manager lock held: each lookup calls the host.
        // A stored funding transaction the host cannot hand over fails the
        // round: read as missing, a wallet input could pass for a foreign one.
        let persister = Arc::clone(&self.persister);
        let funding = match run_blocking_load(move || {
            let mut funding = Vec::new();
            for txid in &needed {
                if let Some(transaction) = persister.get_core_transaction(wallet_id, txid)? {
                    funding.push(transaction);
                }
            }
            Ok(funding)
        })
        .await
        {
            Ok(funding) => funding,
            Err(e) => {
                tracing::warn!(
                    wallet_id = %hex::encode(wallet_id),
                    error = ?e,
                    "load: reading funding transactions for the accounting backfill failed"
                );
                return;
            }
        };
        let accounted = {
            let wm = self.wallet_manager.read().await;
            let Some(info) = wm.get_wallet_info(&wallet_id) else {
                return;
            };
            history_accounting(&info.core_wallet, &unaccounted, &funding)
        };
        if !accounted.is_complete() {
            tracing::info!(
                wallet_id = %hex::encode(wallet_id),
                unresolved = accounted.unresolved.len(),
                "load: some stored transactions spend wallet coins whose funding \
                 transaction is unavailable; leaving them unaccounted for the next load"
            );
        }
        if undecodable > 0 {
            tracing::info!(
                wallet_id = %hex::encode(wallet_id),
                undecodable,
                "load: some stored transactions have no readable body yet; \
                 leaving them unaccounted for the next load"
            );
        }
        let complete = accounted.is_complete() && undecodable == 0;
        let rows = accounted.rows;
        let persister = Arc::clone(&self.persister);
        let count = rows.len();
        if let Err(e) = run_blocking_load(move || {
            persister.store_history_accounting(wallet_id, &rows, complete)
        })
        .await
        {
            tracing::warn!(
                wallet_id = %hex::encode(wallet_id),
                rows = count,
                error = ?e,
                "load: persisting backfilled transaction accounting failed"
            );
        }
    }
}

/// What one re-dispatch attempt did, so a caller — and a test — can tell the
/// two apart without reading logs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ResendOutcome {
    /// The transaction was handed to the broadcaster. Whether the network
    /// accepted it is deliberately not part of this answer: an unconfirmed
    /// send with no acceptance signal is the case this path exists for.
    Dispatched,
    /// The wallet this transaction belongs to is no longer the live
    /// registration, so nothing was sent and the rest of the batch is moot.
    Abandoned,
    /// The broadcaster proved no bytes reached the network — peers went away between the readiness
    /// gate and the send. Nothing is tracking this transaction, so the rest of the batch must not
    /// proceed: anything spending its change would be built on an output the network has never
    /// seen.
    NotSent,
    /// Another transaction won an input of this one, which stays in the wallet until the sweep
    /// removes it. The rest of the batch goes on.
    Superseded,
}

pub(super) async fn resend_one(
    ledger: &WalletLedger,
    broadcaster: &dyn TransactionBroadcaster,
    tx: &dashcore::Transaction,
) -> ResendOutcome {
    let _payment = match ledger.registration() {
        Some(generation) => Some(generation.payment_guard().await),
        None => None,
    };
    if !ledger.is_current().await {
        tracing::info!(
            wallet_id = %hex::encode(ledger.wallet_id()),
            "load: wallet no longer registered; abandoning the re-dispatch"
        );
        return ResendOutcome::Abandoned;
    }

    let txid = tx.txid();
    match send(ledger, broadcaster, tx).await {
        Ok(_) => tracing::info!(%txid, "load: re-dispatched unconfirmed send, accepted"),
        Err(BroadcastError::MaybeSent { reason }) => tracing::info!(
            %txid,
            %reason,
            "load: re-dispatched unconfirmed send, no acceptance signal yet — \
             handed to the rebroadcast timer"
        ),
        Err(e @ BroadcastError::Rejected { .. }) => {
            tracing::warn!(%txid, error = ?e, "load: re-dispatch was not sent");
            return ResendOutcome::NotSent;
        }
        Err(BroadcastError::Superseded { by, .. }) => {
            tracing::warn!(%txid, %by, "load: an unconfirmed send lost an input to another transaction");
            return ResendOutcome::Superseded;
        }
    }
    ResendOutcome::Dispatched
}

fn rollback_targets(
    published: &[(WalletId, Arc<WalletGeneration>)],
    current: &BTreeMap<WalletId, Arc<PlatformWallet>>,
) -> Vec<WalletId> {
    published
        .iter()
        .filter(|(id, generation)| {
            current
                .get(id)
                .is_some_and(|wallet| Arc::ptr_eq(wallet.generation(), generation))
        })
        .map(|(id, _)| *id)
        .collect()
}

#[cfg(test)]
mod idempotent_load_tests;

/// Give the restored accounts that receive contacts' payments the window a new one gets. The
/// addresses this adds are not stored: they are derived again at every load, and one that is paid
/// is stored then.
fn widen_contact_receive_windows(wallet: &Wallet, wallet_info: &mut ManagedWalletInfo) {
    for (key, managed) in &mut wallet_info.accounts.dashpay_receival_accounts {
        let Some(account) = wallet.accounts.dashpay_receival_accounts.get(key) else {
            continue;
        };
        if let Err(e) = widen_receive_window(managed, account.account_xpub) {
            tracing::warn!(
                wallet_id = %hex::encode(wallet.wallet_id),
                owner = %Identifier::from(key.user_identity_id),
                contact = %Identifier::from(key.friend_identity_id),
                error = %e,
                "load: could not derive every address a contact may pay; watching fewer"
            );
        }
    }
}

fn distrust_markers_of_foreign_external_pools(
    wallet: &key_wallet::Wallet,
    info: &mut PlatformWalletInfo,
) -> usize {
    let foreign: Vec<_> = info
        .core_wallet
        .accounts
        .dashpay_external_accounts
        .iter()
        .filter(|(key, _)| {
            info.identity_manager
                .managed_identity(&Identifier::from(key.user_identity_id))
                .and_then(|managed| {
                    managed
                        .dashpay()
                        .established_contacts()
                        .get(&Identifier::from(key.friend_identity_id))
                })
                .is_some_and(|established| established.external_account_reference.is_some())
        })
        .filter(|(key, managed)| {
            wallet
                .accounts
                .dashpay_external_accounts
                .get(key)
                .is_some_and(|account| {
                    managed
                        .managed_account_type()
                        .address_pools()
                        .into_iter()
                        .any(|pool| !pool_derives_from(pool, account))
                })
        })
        .map(|(key, _)| *key)
        .collect();
    let mut cleared = 0;
    for key in foreign {
        let owner = Identifier::from(key.user_identity_id);
        let contact = Identifier::from(key.friend_identity_id);
        let marker = info
            .identity_manager
            .managed_identity_mut(&owner)
            .and_then(|managed| managed.established_contact_mut(&contact))
            .and_then(|established| established.external_account_reference.take());
        if marker.is_some() {
            cleared += 1;
        }
    }
    cleared
}

#[cfg(test)]
thread_local! {
    static POOL_VALIDATIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn pool_validations_on_this_thread() -> usize {
    POOL_VALIDATIONS.with(std::cell::Cell::get)
}

fn clear_restored_outbound_markers(info: &mut PlatformWalletInfo) -> usize {
    let mut cleared = 0;
    for owner in info.identity_manager.identity_ids() {
        let Some(managed) = info.identity_manager.managed_identity_mut(&owner) else {
            continue;
        };
        let contacts: Vec<Identifier> = managed
            .dashpay()
            .established_contacts()
            .keys()
            .copied()
            .collect();
        for contact in contacts {
            if let Some(established) = managed.established_contact_mut(&contact) {
                if established.external_account_reference.take().is_some() {
                    cleared += 1;
                }
            }
        }
    }
    cleared
}

/// The credit-output scripts of the `locks` whose status shows they reached the network.
fn credit_scripts_on_chain<'a>(
    locks: impl Iterator<Item = &'a TrackedAssetLock>,
) -> HashSet<ScriptBuf> {
    locks
        .filter(|lock| lock.status.is_accepted_by_core())
        .flat_map(|lock| credit_output_scripts(&lock.transaction))
        .collect()
}

/// Outcome of [`restore_account_address_pools`]: persisted address rows
/// restored into a managed pool, and rows or whole pools dropped.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AddressPoolRestoreStats {
    pub routed: usize,
    pub dropped: usize,
    /// Per asset-lock funding account, the highest valid normal persisted index
    /// if its pool could not reach it.
    pub funding_issuance_floors: BTreeMap<AccountType, u32>,
}

/// Restore persisted address pools onto the matching managed accounts of `wallet_info`, the
/// skeleton `ManagedWalletInfo::from_wallet(wallet, ..)` built: every used flag, and every address
/// past the window it pre-derived, comes from these rows.
pub fn restore_account_address_pools(
    wallet: &Wallet,
    wallet_info: &mut ManagedWalletInfo,
    entries: Vec<AccountAddressPoolEntry>,
) -> AddressPoolRestoreStats {
    let mut pools: BTreeMap<_, AccountAddressPoolEntry> = BTreeMap::new();
    for entry in entries {
        match pools.entry((entry.account_type, entry.pool_type)) {
            Entry::Occupied(mut pool) => pool.get_mut().addresses.extend(entry.addresses),
            Entry::Vacant(slot) => {
                slot.insert(entry);
            }
        }
    }
    let mut stats = AddressPoolRestoreStats::default();
    for entry in pools.into_values() {
        let managed_type = match entry.account_type {
            AccountType::Standard {
                index,
                standard_account_type: StandardAccountType::BIP44Account,
            } => wallet_info
                .accounts
                .standard_bip44_accounts
                .get_mut(&index)
                .map(|a| a.managed_account_type_mut()),
            AccountType::Standard {
                index,
                standard_account_type: StandardAccountType::BIP32Account,
            } => wallet_info
                .accounts
                .standard_bip32_accounts
                .get_mut(&index)
                .map(|a| a.managed_account_type_mut()),
            AccountType::CoinJoin { index } => wallet_info
                .accounts
                .coinjoin_accounts
                .get_mut(&index)
                .map(|a| a.managed_account_type_mut()),
            AccountType::DashpayReceivingFunds {
                index,
                user_identity_id,
                friend_identity_id,
            } => wallet_info
                .accounts
                .dashpay_receival_accounts
                .get_mut(&DashpayAccountKey {
                    index,
                    user_identity_id,
                    friend_identity_id,
                })
                .map(|a| a.managed_account_type_mut()),
            AccountType::DashpayExternalAccount {
                index,
                user_identity_id,
                friend_identity_id,
            } => wallet_info
                .accounts
                .dashpay_external_accounts
                .get_mut(&DashpayAccountKey {
                    index,
                    user_identity_id,
                    friend_identity_id,
                })
                .map(|a| a.managed_account_type_mut()),
            AccountType::IdentityRegistration => wallet_info
                .accounts
                .identity_registration
                .as_mut()
                .map(|a| a.managed_account_type_mut()),
            AccountType::IdentityTopUp { registration_index } => wallet_info
                .accounts
                .identity_topup
                .get_mut(&registration_index)
                .map(|a| a.managed_account_type_mut()),
            AccountType::IdentityTopUpNotBoundToIdentity => wallet_info
                .accounts
                .identity_topup_not_bound
                .as_mut()
                .map(|a| a.managed_account_type_mut()),
            AccountType::IdentityInvitation => wallet_info
                .accounts
                .identity_invitation
                .as_mut()
                .map(|a| a.managed_account_type_mut()),
            AccountType::AssetLockAddressTopUp => wallet_info
                .accounts
                .asset_lock_address_topup
                .as_mut()
                .map(|a| a.managed_account_type_mut()),
            AccountType::AssetLockShieldedAddressTopUp => wallet_info
                .accounts
                .asset_lock_shielded_address_topup
                .as_mut()
                .map(|a| a.managed_account_type_mut()),
            AccountType::ProviderOwnerKeys => wallet_info
                .accounts
                .provider_owner_keys
                .as_mut()
                .map(|a| a.managed_account_type_mut()),
            AccountType::ProviderVotingKeys => wallet_info
                .accounts
                .provider_voting_keys
                .as_mut()
                .map(|a| a.managed_account_type_mut()),
            AccountType::ProviderOperatorKeys => wallet_info
                .accounts
                .provider_operator_keys
                .as_mut()
                .map(|a| a.managed_account_type_mut()),
            AccountType::ProviderPlatformKeys => wallet_info
                .accounts
                .provider_platform_keys
                .as_mut()
                .map(|a| a.managed_account_type_mut()),
            _ => None,
        };
        let Some(managed_type) = managed_type else {
            stats.dropped += 1;
            tracing::warn!(
                wallet_id = %hex::encode(wallet.wallet_id),
                account_type = ?entry.account_type,
                "load: skipping persisted address pool with no matching funds, \
                 asset-lock funding, or provider account"
            );
            continue;
        };
        let mut pools = managed_type.address_pools_mut();
        let Some(pool) = pools
            .iter_mut()
            .find(|pool| pool.pool_type() == entry.pool_type)
        else {
            stats.dropped += 1;
            tracing::warn!(
                wallet_id = %hex::encode(wallet.wallet_id),
                pool_type = ?entry.pool_type,
                "load: persisted address pool has no matching managed pool"
            );
            continue;
        };
        let key_source = wallet.key_source_for_account(entry.account_type);
        let funding = funding_family(&entry.account_type).is_some();
        let gap_rows = if funding || is_watch_only_contact(&entry.account_type) {
            GapRows::Used
        } else {
            GapRows::Available
        };
        let outcome = restore_address_rows(pool, &key_source, entry.addresses, gap_rows);
        stats.routed += outcome.restored;
        stats.dropped += outcome.refused;
        if let Some(highest_row) = outcome.highest_valid_index.filter(|row| {
            funding
                && pool
                    .highest_generated()
                    .is_none_or(|derived| derived < *row)
        }) {
            tracing::warn!(
                wallet_id = %hex::encode(wallet.wallet_id),
                account_type = ?entry.account_type,
                funding_issuance_floor = highest_row,
                "load: funding pool cannot reach its highest persisted address row, so the \
                 address store is damaged; asset locks funded from this account are refused \
                 rather than risk reusing a key already handed out"
            );
            stats
                .funding_issuance_floors
                .insert(entry.account_type, highest_row);
        }
    }
    stats
}

fn pool_derives_from(pool: &AddressPool, account: &key_wallet::Account) -> bool {
    #[cfg(test)]
    POOL_VALIDATIONS.with(|count| count.set(count.get() + 1));
    if pool.pool_type() == AddressPoolType::AbsentHardened {
        return pool.addresses().is_empty();
    }
    pool.addresses().iter().all(|(index, info)| {
        account
            .derive_address_at(pool.pool_type(), *index, None)
            .is_ok_and(|address| address.script_pubkey() == info.address.script_pubkey())
    })
}

#[cfg(test)]
mod tests;

#[cfg(all(test, feature = "shielded"))]
mod private_payment_hold_tests;

#[cfg(test)]
mod address_pool_restore_tests;

#[cfg(test)]
mod contact_account_load_tests;

#[cfg(test)]
mod funding_pool_load_tests;

#[cfg(test)]
mod asset_lock_input_load_tests;

#[cfg(test)]
mod masternode_collateral_load_tests;
