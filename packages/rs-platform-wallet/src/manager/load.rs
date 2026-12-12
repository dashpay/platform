//! Hydrate a [`PlatformWalletManager`] from its persister.

use std::collections::btree_map::Entry;
use std::collections::BTreeMap;
#[cfg(feature = "shielded")]
use std::collections::BTreeSet;
use std::sync::Arc;

use crate::changeset::{
    AccountAddressPoolEntry, ClientStartState, ClientWalletStartState, PersistenceCapabilities,
    PlatformWalletPersistence,
};
use crate::error::PlatformWalletError;
use crate::wallet::address_pool_restore::{restore_address_rows, GapRows};
use crate::wallet::asset_lock::funding_account::funding_family;
use crate::wallet::core::WalletGeneration;
use crate::wallet::identity::IdentityManager;
use crate::wallet::outpoint_locks::persist_outpoint_locks;
use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};
use crate::wallet::PlatformWallet;

use std::time::Duration;

use crate::broadcaster::{BroadcastError, TransactionBroadcaster};
use dashcore::OutPoint;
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

impl<P: PlatformWalletPersistence + 'static> PlatformWalletManager<P> {
    /// Load the full [`ClientStartState`] from the configured persister
    /// and rehydrate the manager's `wallet_manager` and `wallets` maps.
    ///
    /// For each persisted wallet this builds a `PlatformWalletInfo` from
    /// the snapshot (core wallet info, identity manager, tracked asset
    /// locks) and inserts the `(Wallet, PlatformWalletInfo)` pair into
    /// the inner [`WalletManager`]. A matching [`PlatformWallet`] handle
    /// is then constructed and registered in `self.wallets`.
    ///
    /// If the snapshot includes platform-address provider state, each
    /// per-wallet slice is handed to
    /// [`PlatformAddressWallet::initialize_from_persisted`](crate::wallet::platform_addresses::PlatformAddressWallet::initialize_from_persisted);
    /// wallets missing from that slice get a fresh
    /// [`PlatformAddressWallet::initialize`](crate::wallet::platform_addresses::PlatformAddressWallet::initialize).
    ///
    /// # Errors
    ///
    /// Returns [`PersisterLoad`](PlatformWalletError::PersisterLoad) when the
    /// persister cannot produce the snapshot, and
    /// [`PersisterRestore`](PlatformWalletError::PersisterRestore) when a
    /// wallet in the snapshot cannot have its platform-address state rebuilt.
    /// A persisted wallet whose id disagrees with its own key material, or one
    /// the inner [`WalletManager`] refuses, is neither a read nor a restore
    /// failure and stays
    /// [`WalletCreation`](PlatformWalletError::WalletCreation).
    ///
    /// Persister errors surface after one attempt so the caller controls retry
    /// policy. The synchronous read runs on the blocking pool.
    ///
    /// Any `Err` rolls back partial inserts and leaves the manager usable: fix
    /// the store and call again, or reconstruct. Reconstructing over the same
    /// path needs every strong persister reference released first. Dropping
    /// the manager releases its own references; wallet handles, workers and
    /// in-flight operations can retain others. [`shutdown`](Self::shutdown)
    /// takes `&self`, so it cannot release the manager's own `Arc<P>`.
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

        self.load_tracked_masternodes_from_persistence();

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
        #[allow(clippy::type_complexity)]
        let mut pending_resends: Vec<(
            WalletId,
            Arc<WalletGeneration>,
            Arc<crate::broadcaster::SpvBroadcaster>,
            Vec<dashcore::Transaction>,
        )> = Vec::new();
        let mut inserted_in_wallets: Vec<(WalletId, Arc<crate::wallet::core::WalletGeneration>)> =
            Vec::new();
        let mut load_error: Option<PlatformWalletError> = None;
        let mut load_locks_by_wallet: BTreeMap<WalletId, Vec<OutPoint>> = BTreeMap::new();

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

            let wallet_id = wallet.compute_wallet_id();

            let generation = Arc::new(WalletGeneration::with_fences(
                self.in_broadcast_fences_for(&wallet_id),
            ));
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
                ..PlatformWalletInfo::from_core(wallet_info, Arc::clone(&generation))
            };
            let mut load_locks = replay_locks;
            load_locks.extend(platform_info.lock_known_masternode_collaterals(
                &self.tracked_masternodes_service().known_collaterals(),
            ));
            // A restored outbound-account marker says the contact's external
            // account was built from its current xpub, which suppresses the
            // startup rebuild. It must not vouch for a pool the host kept
            // across a rotation: the host replaces the account's xpub but may
            // keep the old pool's addresses, and `send_payment` hands out a
            // pooled address before deriving a new one. So any external pool
            // holding an address its current xpub does not derive loses its
            // contact's marker, and the first contact sweep rebuilds it from
            // the current xpub, as every cold start did before the marker
            // was persisted (dashpay/platform#4302 review).
            //
            // A backend that cannot keep markers durably never had one written
            // by this process, and one it hands back may name an account it
            // did not keep: none is trusted, so the sweep rebuilds each
            // outbound account once, as before the marker was persisted. Its
            // pools are then not validated at all: no result could keep a
            // marker that is cleared regardless.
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

            // Insert into `wallet_manager` first so we have a wallet handle
            // to build the `PlatformWallet` against. Track success in
            // `inserted_in_manager` so the batch-rollback at the bottom can
            // unwind on any later-iteration failure.
            //
            // Idempotent: a client re-activates its per-network manager on
            // every SDK emission (network switch, devnet reconfigure, or a
            // plain StateFlow re-emission), which re-runs this loader against
            // a manager that already holds the wallet. Re-inserting would
            // surface `WalletExists`, and with no manager-reset path across
            // the FFI boundary that error crashes the app on the main thread.
            // A wallet already present was fully hydrated (manager +
            // `self.wallets`) by the earlier call, so skip it. Deliberately
            // do NOT record it in `inserted_in_manager`, so this call's
            // rollback only unwinds inserts this call actually made.
            //
            // The existence check and the insert share one write-lock scope
            // so a concurrent loader can't slip between them (TOCTOU).
            //
            // The durable cursor is seeded in that same scope, under the
            // cursor lock taken first (its order: cursor lock, then manager).
            // The insert makes the wallet visible to the scanner and the
            // event adapter; seeding after it would let an adapter commit or
            // a reconcile record a newer durable height first, and the seed
            // would then overwrite it with the stale loaded one. An entry a
            // removed same-id predecessor left behind is what the host holds
            // now — a commit of its may have been accepted after the start
            // state was read — so it wins over the loaded cursor, and a
            // loaded cursor below it is owed to the host like any in-memory
            // reset, in this wallet's inherited epoch, so no coverage is
            // recorded beside the host's higher cursor without a reset
            // (dashpay/platform#4302 review).
            //
            // The same predecessor can also have changed the host's DashPay
            // backfill record after the start state was read: stored coverage
            // for a receival account this snapshot does not hold, or
            // invalidated coverage this snapshot still carries. So when an
            // entry shows a same-id wallet was published in this process, the
            // record this wallet carries replaces the host's before the wallet
            // is published, paired with the loaded cursor when that is below
            // the host's (`settle_published_backfill`). The existence check
            // comes first, so a wallet still registered under this id is never
            // overwritten, and every publisher holds the cursor lock, so none
            // appears before the insert.
            //
            // A record is not all such a predecessor can have changed. It can
            // also have replaced a receival account's xpub under the same
            // `(owner, contact, index)` key and stored coverage scanned with
            // the new one. Publishing this snapshot would restore the old
            // xpub beside that key, and the scan it then runs would vouch for
            // scripts the host's account does not derive. Coverage carries no
            // xpub to check against, so the snapshot itself is replaced: under
            // the lock, where no publisher or adapter commit can move the
            // host, the start state is read again, and this wallet is
            // processed from that read and published WITHOUT releasing the
            // lock in between. A same-id wallet can only appear by being
            // published, which takes this lock, so nothing can register,
            // rotate an account and be removed between the read and the
            // publication. No token stands in for that guarantee: a cursor
            // entry does not move on account writes or same-id lifecycle
            // changes, so it cannot prove a read is still current
            // (dashpay/platform#4302 review).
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
                    continue 'load;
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
                let mut wm = self.wallet_manager.write().await;
                if let Err(e) = wm.insert_wallet(wallet, platform_info) {
                    load_error = Some(PlatformWalletError::WalletCreation(format!(
                        "Failed to register persisted wallet in WalletManager: {}",
                        e
                    )));
                    break 'load;
                }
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

            let platform_wallet = self.wallet_session(wallet_id, Arc::clone(&generation));

            // Give the replayed sends an owner again on the network side.
            //
            // dash-spv's rebroadcast timer is the only thing that retries a
            // transaction whose broadcast saw no acceptance signal, and its
            // `broadcasts` map is process-local: it is filled at the
            // broadcast call and never seeded from persisted rows. So a send
            // that did not reach the network before the app was closed had
            // nobody left to resend it — measured, it never went out again.
            // Re-dispatching here hands it back to that timer.
            //
            // Deliberately fire-and-forget on a detached task: this must not
            // hold up the load, and the verdict is only logged. The platform
            // broadcaster has one entry point and it waits for acceptance
            // (`TransactionBroadcaster::broadcast` → `broadcast_and_wait`),
            // which is harmless here — nothing is blocked on this task, and
            // dash-spv has already taken ownership by the time the wait ends.
            // The app registers no listener for that event, so a late
            // `Uncertain` cannot surface a stray dialog.
            //
            // For the case this exists for — a send that never reached the
            // network — `MaybeSent` is the EXPECTED answer, not a failure:
            // the transaction goes out, no peer echoes it back inside the
            // acceptance window, and the rebroadcast timer takes it from
            // there. Logging that at warn would make the healthy path look
            // broken.
            //
            // Safe against double-spending: this re-sends the SAME signed
            // bytes, which is idempotent for the network, and `start_broadcast`
            // is idempotent per txid. The real hazard would be re-dispatching
            // without the accounting replay above — the input would be
            // selectable again and this wallet could sign a conflicting
            // transaction. That is why the two halves ship together.
            if !unconfirmed_outgoing_txs.is_empty() {
                pending_resends.push((
                    wallet_id,
                    generation,
                    Arc::clone(&platform_wallet.core().broadcaster),
                    unconfirmed_outgoing_txs,
                ));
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

            // Re-seed the balance atomic now that the wallet is published.
            //
            // The seed above ran before `insert_wallet`, and the wallet
            // becomes SPV-visible the moment that insert lands — several
            // `.await`s before the `rcu` above. Any `BlockProcessed` for it
            // in that window finds the wallet absent from the map and its
            // snapshot is dropped, leaving the atomic at the persisted total
            // while the inner `ManagedWalletInfo` balance has moved on.
            // `register_wallet` closes the same window this way; without it
            // here, a restored wallet whose catch-up completes inside the
            // window keeps a stale total on screen with no later event
            // guaranteed to correct it.
            //
            // Last writer wins between this seed and the handler: if SPV
            // processes another block between the read below and the `set`,
            // the atomic briefly goes back to the older totals. The next
            // balance-bearing event corrects it, and during catch-up those
            // arrive continuously — which is why the seed is worth more than
            // the window it can briefly re-open.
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

        persist_outpoint_locks(&*self.persister, load_locks_by_wallet);

        #[cfg(feature = "shielded")]
        if let Some(coordinator) = self.shielded_coordinator().await {
            self.restore_private_payments_without_waiting(&coordinator, true)
                .await;
        }

        for (wallet_id, generation, broadcaster, txs) in pending_resends {
            let wallet_manager = Arc::clone(&self.wallet_manager);
            tokio::spawn(async move {
                if !broadcaster
                    .wait_until_ready(RESEND_TRANSPORT_READY_WAIT)
                    .await
                {
                    tracing::warn!(
                        pending = txs.len(),
                        "load: broadcast transport not ready; leaving unconfirmed \
                         sends for the next launch"
                    );
                    return;
                }
                let total = txs.len();
                for (position, tx) in txs.into_iter().enumerate() {
                    let mut outcome = resend_one(
                        &wallet_id,
                        &generation,
                        &wallet_manager,
                        broadcaster.as_ref(),
                        &tx,
                    )
                    .await;

                    if outcome == ResendOutcome::NotSent
                        && broadcaster
                            .wait_until_ready(RESEND_TRANSPORT_READY_WAIT)
                            .await
                    {
                        outcome = resend_one(
                            &wallet_id,
                            &generation,
                            &wallet_manager,
                            broadcaster.as_ref(),
                            &tx,
                        )
                        .await;
                    }

                    match outcome {
                        ResendOutcome::Dispatched => {}
                        ResendOutcome::Abandoned => return,
                        ResendOutcome::NotSent => {
                            tracing::warn!(
                                wallet_id = %hex::encode(wallet_id),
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
    /// The broadcaster proved no bytes reached the network — peers went away
    /// between the readiness gate and the send. Nothing is tracking this
    /// transaction, so the rest of the batch must not proceed: anything
    /// spending its change would be built on an output the network has never
    /// seen.
    NotSent,
}

pub(super) async fn resend_one(
    wallet_id: &WalletId,
    generation: &Arc<WalletGeneration>,
    wallet_manager: &Arc<
        tokio::sync::RwLock<key_wallet_manager::WalletManager<PlatformWalletInfo>>,
    >,
    broadcaster: &dyn TransactionBroadcaster,
    tx: &dashcore::Transaction,
) -> ResendOutcome {
    let _payment = generation.payment_guard().await;
    let still_live = {
        let wm = wallet_manager.read().await;
        wm.get_wallet_info(wallet_id)
            .is_some_and(|info| Arc::ptr_eq(&info.generation, generation))
    };
    if !still_live {
        tracing::info!(
            wallet_id = %hex::encode(wallet_id),
            "load: wallet no longer registered; abandoning the re-dispatch"
        );
        return ResendOutcome::Abandoned;
    }

    let txid = tx.txid();
    match broadcaster.broadcast(tx).await {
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

/// Restore persisted address pools onto the matching managed accounts of
/// `wallet_info`, the skeleton `ManagedWalletInfo::from_wallet(wallet, ..)`
/// built: every used flag, and every address past the window it pre-derived,
/// comes from these rows.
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
mod masternode_collateral_load_tests;
