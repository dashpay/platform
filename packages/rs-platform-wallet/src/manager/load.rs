//! Hydrate a [`PlatformWalletManager`] from its persister.

use std::cell::RefCell;
use std::collections::btree_map::Entry;
#[cfg(feature = "shielded")]
use std::collections::BTreeSet;
use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use dashcore::{OutPoint, Transaction};
use dpp::prelude::Identifier;
use key_wallet::account::derivation::AccountDerivation;
use key_wallet::account::AccountType;
use key_wallet::managed_account::address_pool::{AddressPool, AddressPoolType};
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::transaction_checking::transaction_context::TransactionContext;
use key_wallet::transaction_checking::wallet_checker::WalletTransactionChecker;
use key_wallet::wallet::managed_wallet_info::ManagedWalletInfo;
use key_wallet::wallet::Wallet;
use key_wallet_manager::WalletManager;
use tokio::sync::RwLock;

use crate::broadcaster::{BroadcastError, SpvBroadcaster, TransactionBroadcaster};
use crate::changeset::{
    persists_outbound_account_markers, AccountAddressPoolEntry, ClientStartState,
    ClientWalletStartState, PersistenceCapabilities, PlatformWalletPersistence,
};
use crate::error::PlatformWalletError;
use crate::wallet::address_pool_restore::{restore_address_rows, GapRows};
use crate::wallet::asset_lock::funding_account::funding_family;
use crate::wallet::asset_lock::sync::recovery::seed_observed_input_conflicts;
use crate::wallet::core::WalletGeneration;
use crate::wallet::identity::IdentityManager;
use crate::wallet::outpoint_locks::persist_outpoint_locks;
use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};
use crate::wallet::PlatformWallet;

use super::accessors::is_watch_only_contact;
use super::{run_blocking_load, PlatformWalletManager};

/// How long detached load-time re-dispatch waits for SPV transport readiness.
const RESEND_TRANSPORT_READY_WAIT: Duration = Duration::from_secs(90);

type PendingResendBatch = (
    WalletId,
    Arc<WalletGeneration>,
    Arc<SpvBroadcaster>,
    Vec<Transaction>,
);

struct HydratedWallet {
    wallet: Wallet,
    platform_info: PlatformWalletInfo,
    generation: Arc<WalletGeneration>,
    load_locks: Vec<OutPoint>,
    unconfirmed_outgoing_txs: Vec<Transaction>,
}

impl<P: PlatformWalletPersistence + 'static> PlatformWalletManager<P> {
    /// Load [`ClientStartState`] from the persister and transactionally
    /// rehydrate `wallet_manager` and `self.wallets`. Any error rolls back
    /// partial inserts made by this call and leaves the manager usable.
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

        let mut inserted_in_manager: Vec<WalletId> = Vec::new();
        let mut inserted_in_wallets: Vec<(WalletId, Arc<WalletGeneration>)> = Vec::new();
        let mut pending_resends: Vec<PendingResendBatch> = Vec::new();
        let mut load_locks_by_wallet: BTreeMap<WalletId, Vec<OutPoint>> = BTreeMap::new();
        let mut load_error: Option<PlatformWalletError> = None;

        // `(wallet_id, state, reread_under_durable_cursors_lock)`
        let mut pending: VecDeque<(WalletId, ClientWalletStartState, bool)> = wallets
            .into_iter()
            .map(|(wallet_id, state)| (wallet_id, state, false))
            .collect();
        let mut held = None;

        'load: while let Some((expected_wallet_id, wallet_state, reread)) = pending.pop_front() {
            let retained_unresolved_owners: Vec<Identifier> = retained_private_contact_scan_states
                .get(&expected_wallet_id)
                .into_iter()
                .flat_map(|records| records.iter())
                .filter(|(_, record)| record.private_payments_unresolved)
                .map(|(owner, _)| *owner)
                .collect();
            let HydratedWallet {
                wallet,
                mut platform_info,
                generation,
                load_locks,
                unconfirmed_outgoing_txs,
            } = match self
                .hydrate_wallet_info(expected_wallet_id, wallet_state, retained_unresolved_owners)
                .await
            {
                Ok(hydrated) => hydrated,
                Err(e) => {
                    load_error = Some(e);
                    break 'load;
                }
            };

            let loaded_cursor = platform_info.core_wallet.metadata.synced_height;

            // Lock order: `durable_cursors` then `wallet_manager`. Idempotent
            // skip if already registered; if a removed same-id predecessor left
            // a durable cursor entry, re-read under the lock without releasing.
            {
                let mut durable_cursors = match held.take() {
                    Some(guard) => guard,
                    None => self.durable_cursors.lock().await,
                };
                if self
                    .wallet_manager
                    .read()
                    .await
                    .get_wallet(&expected_wallet_id)
                    .is_some()
                {
                    continue 'load;
                }
                if !reread && durable_cursors.contains_key(&expected_wallet_id) {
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
                            "load: wallet no longer on host; skipping stale snapshot"
                        ),
                    }
                    continue 'load;
                }

                let backfill = std::mem::take(&mut platform_info.dashpay_backfill);
                if let Err(e) = self
                    .insert_wallet_with_backfill_and_cursor(
                        &mut durable_cursors,
                        expected_wallet_id,
                        wallet,
                        platform_info,
                        backfill,
                        loaded_cursor,
                        None,
                        |e| {
                            PlatformWalletError::WalletCreation(format!(
                                "Failed to register persisted wallet in WalletManager: {}",
                                e
                            ))
                        },
                    )
                    .await
                {
                    load_error = Some(e);
                    break 'load;
                }

                if !load_locks.is_empty() {
                    load_locks_by_wallet.insert(expected_wallet_id, load_locks);
                }
            }

            let broadcaster = Arc::new(SpvBroadcaster::new(Arc::clone(&self.spv_manager)));
            let platform_wallet = match self
                .build_and_init_platform_wallet(
                    expected_wallet_id,
                    Arc::clone(&generation),
                    Arc::clone(&broadcaster),
                    None,
                    platform_addresses.remove(&expected_wallet_id),
                )
                .await
            {
                Ok(wallet) => wallet,
                Err(e) => {
                    load_error = Some(e);
                    break 'load;
                }
            };
            inserted_in_manager.push(expected_wallet_id);

            if !unconfirmed_outgoing_txs.is_empty() {
                pending_resends.push((
                    expected_wallet_id,
                    Arc::clone(&generation),
                    broadcaster,
                    unconfirmed_outgoing_txs,
                ));
            }

            #[cfg(feature = "shielded")]
            if bound_shielded.contains(&expected_wallet_id)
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
            self.publish_wallet_and_seed_balance(expected_wallet_id, &platform_wallet)
                .await;
            inserted_in_wallets
                .push((expected_wallet_id, Arc::clone(platform_wallet.generation())));
        }
        drop(held);

        if let Some(err) = load_error {
            self.rollback_loaded_wallets(&inserted_in_wallets, &inserted_in_manager)
                .await;
            return Err(err);
        }

        persist_outpoint_locks(&*self.persister, load_locks_by_wallet);

        #[cfg(feature = "shielded")]
        if let Some(coordinator) = self.shielded_coordinator().await {
            self.restore_private_payments_without_waiting(&coordinator, true)
                .await;
        }

        self.spawn_pending_resends(pending_resends);
        Ok(())
    }

    async fn hydrate_wallet_info(
        &self,
        expected_wallet_id: WalletId,
        wallet_state: ClientWalletStartState,
        retained_unresolved_owners: Vec<Identifier>,
    ) -> Result<HydratedWallet, PlatformWalletError> {
        let ClientWalletStartState {
            mut wallet,
            mut wallet_info,
            mut identity_manager,
            unused_asset_locks,
            unconfirmed_outgoing_txs,
            dashpay_backfill,
            funding_issuance_floors,
        } = wallet_state;

        let wallet_id = wallet.compute_wallet_id();
        if wallet_id != expected_wallet_id {
            return Err(PlatformWalletError::WalletCreation(format!(
                "Persisted wallet id {} does not match recomputed id {}",
                hex::encode(expected_wallet_id),
                hex::encode(wallet_id)
            )));
        }

        let mut load_locks = Vec::new();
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
                load_locks.extend(result.locked_outpoints);
                replayed += usize::from(result.is_relevant);
            }
            tracing::info!(
                wallet_id = %hex::encode(expected_wallet_id),
                offered = unconfirmed_outgoing_txs.len(),
                replayed,
                "load: replayed unconfirmed outgoing sends"
            );
        }

        let tracked_asset_locks = unused_asset_locks
            .into_values()
            .flat_map(BTreeMap::into_iter)
            .collect();

        let generation = Arc::new(WalletGeneration::with_fences(
            self.in_broadcast_fences_for(&wallet_id),
        ));
        let b = &wallet_info.balance;
        generation.set(b.confirmed(), b.unconfirmed(), b.immature(), b.locked());

        if !self
            .persister
            .persistence_capabilities()
            .contains(PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART)
        {
            identity_manager.forget_private_contact_scan_state();
        }
        let mut identity_manager = IdentityManager::from(identity_manager);
        identity_manager.retain_private_payment_markers(retained_unresolved_owners);

        let mut platform_info =
            PlatformWalletInfo::with_generation(wallet_info, Arc::clone(&generation));
        platform_info.identity_manager = identity_manager;
        platform_info.tracked_asset_locks = tracked_asset_locks;
        platform_info.dashpay_backfill = dashpay_backfill;
        platform_info.funding_issuance_floors = funding_issuance_floors;

        load_locks.extend(platform_info.lock_known_masternode_collaterals(
            &self.tracked_masternodes_service().known_collaterals(),
        ));

        if persists_outbound_account_markers(&*self.persister) {
            let distrusted =
                distrust_markers_of_foreign_external_pools(&wallet, &mut platform_info);
            if distrusted > 0 {
                tracing::warn!(
                    wallet_id = %hex::encode(expected_wallet_id),
                    contacts = distrusted,
                    "load: restored DashPay external pools hold foreign addresses; rebuilding"
                );
            }
        } else {
            let cleared = clear_restored_outbound_markers(&mut platform_info);
            if cleared > 0 {
                tracing::info!(
                    wallet_id = %hex::encode(expected_wallet_id),
                    contacts = cleared,
                    "load: backend lacks durable outbound-account markers; clearing restored markers"
                );
            }
        }

        seed_observed_input_conflicts(&platform_info);

        Ok(HydratedWallet {
            wallet,
            platform_info,
            generation,
            load_locks,
            unconfirmed_outgoing_txs,
        })
    }

    async fn rollback_loaded_wallets(
        &self,
        inserted_in_wallets: &[(WalletId, Arc<WalletGeneration>)],
        inserted_in_manager: &[WalletId],
    ) {
        let rolled_back = RefCell::new(Vec::<WalletId>::new());
        if !inserted_in_wallets.is_empty() {
            self.wallets.rcu(|wallets| {
                let ours = rollback_targets(inserted_in_wallets, wallets);
                let mut next = BTreeMap::clone(wallets);
                for id in &ours {
                    next.remove(id);
                }
                *rolled_back.borrow_mut() = ours;
                next
            });
        }
        let rolled_back = rolled_back.into_inner();
        let still_mapped = self.wallets.load();
        if inserted_in_manager.is_empty() {
            return;
        }
        let mut wm = self.wallet_manager.write().await;
        for id in inserted_in_manager {
            let published = inserted_in_wallets.iter().any(|(w, _)| w == id);
            if published && !rolled_back.contains(id) {
                tracing::warn!(
                    wallet_id = %hex::encode(id),
                    superseded = still_mapped.contains_key(id),
                    "rollback after load failure: skipping wallet no longer owned by this load"
                );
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

    fn spawn_pending_resends(&self, pending_resends: Vec<PendingResendBatch>) {
        for (wallet_id, generation, broadcaster, txs) in pending_resends {
            let wallet_manager = Arc::clone(&self.wallet_manager);
            tokio::spawn(async move {
                if !broadcaster
                    .wait_until_ready(RESEND_TRANSPORT_READY_WAIT)
                    .await
                {
                    tracing::warn!(
                        pending = txs.len(),
                        "load: broadcast transport not ready; deferring unconfirmed sends"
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
                                "load: transport refused send; deferring rest of batch"
                            );
                            return;
                        }
                    }
                }
            });
        }
    }
}

/// Outcome of a single load-time unconfirmed-send re-dispatch attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ResendOutcome {
    Dispatched,
    Abandoned,
    NotSent,
}

/// Re-dispatch one unconfirmed send under `generation.payment_guard()`.
/// Lock order: payment gate first, wallet-manager read lock second.
pub(super) async fn resend_one(
    wallet_id: &WalletId,
    generation: &Arc<WalletGeneration>,
    wallet_manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    broadcaster: &dyn TransactionBroadcaster,
    tx: &Transaction,
) -> ResendOutcome {
    let _payment = generation.payment_guard().await;
    let still_live = wallet_manager
        .read()
        .await
        .get_wallet_info(wallet_id)
        .is_some_and(|info| Arc::ptr_eq(&info.generation, generation));
    if !still_live {
        tracing::info!(
            wallet_id = %hex::encode(wallet_id),
            "load: wallet no longer registered; abandoning re-dispatch"
        );
        return ResendOutcome::Abandoned;
    }

    let txid = tx.txid();
    match broadcaster.broadcast(tx).await {
        Ok(_) => tracing::info!(%txid, "load: re-dispatched unconfirmed send, accepted"),
        Err(BroadcastError::MaybeSent { reason }) => tracing::info!(
            %txid,
            %reason,
            "load: re-dispatched unconfirmed send, handed to rebroadcast timer"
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

fn distrust_markers_of_foreign_external_pools(
    wallet: &Wallet,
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
        if info
            .identity_manager
            .managed_identity_mut(&Identifier::from(key.user_identity_id))
            .and_then(|m| m.established_contact_mut(&Identifier::from(key.friend_identity_id)))
            .and_then(|e| e.external_account_reference.take())
            .is_some()
        {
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
            if managed
                .established_contact_mut(&contact)
                .and_then(|e| e.external_account_reference.take())
                .is_some()
            {
                cleared += 1;
            }
        }
    }
    cleared
}

/// Outcome of [`restore_account_address_pools`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AddressPoolRestoreStats {
    pub routed: usize,
    pub dropped: usize,
    /// Per asset-lock funding account, the highest valid normal persisted index
    /// if its pool could not reach it.
    pub funding_issuance_floors: BTreeMap<AccountType, u32>,
}

/// Restore persisted address pools onto matching managed accounts of
/// `wallet_info` (funds-bearing, asset-lock funding, and provider key accounts),
/// coalescing entries per `(account_type, pool_type)` under one gap-fill budget.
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
        let mut accounts = wallet_info.accounts.all_accounts_mut();
        let Some(account) = accounts
            .iter_mut()
            .find(|a| a.managed_account_type().to_account_type() == entry.account_type)
        else {
            stats.dropped += 1;
            tracing::warn!(
                wallet_id = %hex::encode(wallet.wallet_id),
                account_type = ?entry.account_type,
                "load: skipping persisted address pool with no matching account"
            );
            continue;
        };
        let mut account_pools = account.managed_account_type_mut().address_pools_mut();
        let Some(pool) = account_pools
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
                "load: funding pool cannot reach highest persisted row; recording issuance floor"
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
mod tests {
    use std::collections::BTreeMap;
    #[cfg(feature = "shielded")]
    use std::path::Path;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use dash_async::WorkerStatus;
    use dashcore::{BlockHash, Network, OutPoint, ScriptBuf, Transaction, TxIn, TxOut};
    #[cfg(feature = "shielded")]
    use dpp::identity::v0::IdentityV0;
    #[cfg(feature = "shielded")]
    use dpp::identity::Identity;
    use key_wallet::account::account_collection::DashpayAccountKey;
    use key_wallet::account::StandardAccountType;
    use key_wallet::bip32::{ChildIndex, ExtendedPrivKey, ExtendedPubKey};
    use key_wallet::managed_account::address_pool::AddressState;
    use key_wallet::managed_account::ManagedCoreFundsAccount;
    use key_wallet::test_utils::TestWalletContext;
    use key_wallet::transaction_checking::BlockInfo;
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;
    use key_wallet::wallet::managed_wallet_info::transaction_building::AccountTypePreference;

    use super::*;
    #[cfg(feature = "shielded")]
    use crate::changeset::ShieldedSyncStartState;
    use crate::changeset::{
        IdentityManagerStartState, PersistenceError, PersistenceErrorKind, PlatformWalletChangeSet,
    };
    use crate::events::PlatformEventHandler;
    use crate::manager::WalletWorker;
    use crate::masternode::{RegistrationDetails, TrackedMasternode, TrackedMasternodeSnapshot};
    use crate::test_support::doubles::{mock_testnet_sdk, NoopEventHandler, ScriptedBroadcaster};
    use crate::test_support::persisters::RecordingPersister;
    use crate::test_support::MASTERNODE_COLLATERAL_DUFFS;
    use crate::wallet::address_pool_restore::{derive_through, MAX_RESTORE_GAP_FILL};
    #[cfg(feature = "shielded")]
    use crate::wallet::identity::ManagedIdentity;
    #[cfg(feature = "shielded")]
    use crate::wallet::shielded::store::{PendingRedrive, PrivatePaymentEntry};
    #[cfg(feature = "shielded")]
    use crate::wallet::shielded::{
        FileBackedShieldedStore, PrivateContactPayment, ShieldedStore, SubwalletId,
    };

    const MANAGER_PERSISTER_HOLDERS: usize = 3;
    const BIP44_0: AccountType = AccountType::Standard {
        index: ChildIndex::ZERO,
        standard_account_type: StandardAccountType::BIP44Account,
    };

    fn wallet_start_state(
        wallet: &Wallet,
        managed: &ManagedWalletInfo,
        pending: Vec<Transaction>,
    ) -> ClientWalletStartState {
        ClientWalletStartState {
            wallet: wallet.clone(),
            wallet_info: managed.clone(),
            identity_manager: IdentityManagerStartState::default(),
            unused_asset_locks: BTreeMap::new(),
            unconfirmed_outgoing_txs: pending,
            dashpay_backfill: Default::default(),
            funding_issuance_floors: Default::default(),
        }
    }

    fn single_wallet_persister(
        wallet: Wallet,
        managed: ManagedWalletInfo,
        pending: Vec<Transaction>,
    ) -> RecordingPersister {
        RecordingPersister::new().loading(move || {
            let wallets = BTreeMap::from([(
                wallet.compute_wallet_id(),
                wallet_start_state(&wallet, &managed, pending.clone()),
            )]);
            ClientStartState {
                wallets,
                ..Default::default()
            }
        })
    }

    fn make_manager<P: PlatformWalletPersistence + 'static>(
        persister: Arc<P>,
    ) -> Arc<PlatformWalletManager<P>> {
        Arc::new(PlatformWalletManager::new(
            Arc::new(mock_testnet_sdk()),
            persister,
            Arc::new(NoopEventHandler) as Arc<dyn PlatformEventHandler>,
        ))
    }

    fn spend_to(previous_output: OutPoint, value: u64) -> Transaction {
        Transaction {
            version: 2,
            lock_time: 0,
            input: vec![TxIn {
                previous_output,
                script_sig: ScriptBuf::new(),
                sequence: 0xffff_ffff,
                witness: Default::default(),
            }],
            output: vec![TxOut {
                value,
                script_pubkey: ScriptBuf::from_hex(
                    "76a914000000000000000000000000000000000000000088ac",
                )
                .expect("static p2pkh"),
            }],
            special_transaction_payload: None,
        }
    }

    fn wallet_and_info() -> (Wallet, ManagedWalletInfo) {
        let wallet = Wallet::from_seed_bytes(
            [5u8; 64],
            Network::Testnet,
            WalletAccountCreationOptions::Default,
        )
        .expect("wallet");
        let info = ManagedWalletInfo::from_wallet(&wallet, 0);
        (wallet, info)
    }

    fn external_pool(info: &mut ManagedWalletInfo) -> &mut AddressPool {
        info.accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .expect("BIP44 0")
            .managed_account_type_mut()
            .address_pools_mut()
            .into_iter()
            .find(|pool| pool.pool_type() == AddressPoolType::External)
            .expect("external pool")
    }

    fn invitation_pool_clone(info: &mut ManagedWalletInfo) -> AddressPool {
        info.accounts
            .identity_invitation
            .as_mut()
            .expect("invitation account")
            .managed_account_type_mut()
            .address_pools_mut()
            .remove(0)
            .clone()
    }

    fn next_invitation_address(info: &mut ManagedWalletInfo) -> dashcore::Address {
        info.accounts
            .identity_invitation
            .as_mut()
            .expect("invitation account")
            .next_address(None)
            .expect("next funding address")
    }

    fn entry(
        account_type: AccountType,
        pool_type: AddressPoolType,
        addresses: Vec<key_wallet::AddressInfo>,
    ) -> AccountAddressPoolEntry {
        AccountAddressPoolEntry {
            account_type,
            pool_type,
            addresses,
        }
    }

    fn rows_skipping(
        pool: &AddressPool,
        last: u32,
        highest_used: u32,
        lost: u32,
    ) -> Vec<key_wallet::AddressInfo> {
        (0..=last)
            .filter(|i| *i != lost)
            .map(|i| {
                let mut row = pool.addresses()[&i].clone();
                if i <= highest_used {
                    row.state = AddressState::Used;
                }
                row
            })
            .collect()
    }

    #[tokio::test]
    async fn resend_dispatches_refuses_and_abandons_as_expected() {
        let ctx = TestWalletContext::new_random();
        let wallet_id = ctx.wallet.compute_wallet_id();
        let manager = make_manager(Arc::new(single_wallet_persister(
            ctx.wallet,
            ctx.managed_wallet,
            Vec::new(),
        )));
        manager.load_from_persistor().await.expect("load");
        let generation = Arc::clone(manager.get_wallet(&wallet_id).await.unwrap().generation());

        let tx = |seed: u8| {
            spend_to(
                OutPoint::new(dashcore::Txid::from_byte_array([seed; 32]), 0),
                10_000,
            )
        };

        let tx1 = tx(1);
        let maybe_sent = ScriptedBroadcaster::maybe_sent("no acceptance");
        assert_eq!(
            resend_one(
                &wallet_id,
                &generation,
                &manager.wallet_manager,
                &maybe_sent,
                &tx1
            )
            .await,
            ResendOutcome::Dispatched
        );
        assert_eq!(maybe_sent.txids(), vec![tx1.txid()]);

        let rejecting = ScriptedBroadcaster::rejecting("no connected peers");
        assert_eq!(
            resend_one(
                &wallet_id,
                &generation,
                &manager.wallet_manager,
                &rejecting,
                &tx(3)
            )
            .await,
            ResendOutcome::NotSent
        );

        manager
            .wallet_manager
            .write()
            .await
            .remove_wallet(&wallet_id)
            .expect("remove");
        let after_remove = ScriptedBroadcaster::maybe_sent("no acceptance");
        assert_eq!(
            resend_one(
                &wallet_id,
                &generation,
                &manager.wallet_manager,
                &after_remove,
                &tx(2)
            )
            .await,
            ResendOutcome::Abandoned
        );
        assert!(after_remove.txids().is_empty());
    }

    #[tokio::test]
    async fn load_replays_an_unconfirmed_outgoing_send() {
        let (ctx, funding) = TestWalletContext::new_random()
            .with_mempool_funding(100_000)
            .await;
        let wallet_id = ctx.wallet.compute_wallet_id();
        let spend = spend_to(OutPoint::new(funding.txid(), 0), 74_000);
        let manager = make_manager(Arc::new(single_wallet_persister(
            ctx.wallet,
            ctx.managed_wallet,
            vec![spend],
        )));
        manager.load_from_persistor().await.expect("load");
        let wallet = manager.get_wallet(&wallet_id).await.unwrap();
        let balance = wallet.balance();
        assert_eq!(balance.confirmed() + balance.unconfirmed(), 0);
    }

    #[tokio::test]
    async fn repeated_load_is_idempotent_and_rollback_matches_generation() {
        let ctx = TestWalletContext::new_random();
        let expected_id = ctx.wallet.compute_wallet_id();
        let manager = make_manager(Arc::new(single_wallet_persister(
            ctx.wallet,
            ctx.managed_wallet,
            Vec::new(),
        )));

        for _ in 0..3 {
            manager.load_from_persistor().await.expect("load");
            assert_eq!(manager.wallet_ids().await, vec![expected_id]);
        }

        let published = manager.wallets.load();
        let ours = Arc::clone(published.get(&expected_id).unwrap().generation());
        assert_eq!(
            rollback_targets(&[(expected_id, Arc::clone(&ours))], &published),
            vec![expected_id]
        );
        let superseding = Arc::new(WalletGeneration::new());
        assert!(!Arc::ptr_eq(&ours, &superseding));
        assert!(rollback_targets(&[(expected_id, superseding)], &published).is_empty());
    }

    #[tokio::test]
    async fn a_failed_load_rolls_back_the_wallet_it_had_already_published() {
        let ctx = TestWalletContext::new_random();
        let expected_id = ctx.wallet.compute_wallet_id();
        let (wallet, managed) = (ctx.wallet, ctx.managed_wallet);
        let persister = Arc::new(RecordingPersister::new().loading(move || {
            let wallets = BTreeMap::from([
                (
                    wallet.compute_wallet_id(),
                    wallet_start_state(&wallet, &managed, Vec::new()),
                ),
                (
                    [0xFF; 32],
                    wallet_start_state(&wallet, &managed, Vec::new()),
                ),
            ]);
            ClientStartState {
                wallets,
                ..Default::default()
            }
        }));
        let manager = make_manager(persister);

        assert!(manager.load_from_persistor().await.is_err());
        assert!(manager.get_wallet(&expected_id).await.is_none());
        assert!(manager
            .wallet_manager
            .read()
            .await
            .get_wallet(&expected_id)
            .is_none());
    }

    #[tokio::test]
    async fn transient_load_failure_during_startup_rehydration_surfaces_immediately() {
        let success_loads = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&success_loads);
        let persister = Arc::new(RecordingPersister::new().loading(move || {
            counter.fetch_add(1, Ordering::SeqCst);
            ClientStartState::default()
        }));
        persister.fail_next_load(PersistenceErrorKind::Transient);
        let manager = make_manager(persister);

        match manager.load_from_persistor().await.expect_err("must fail") {
            PlatformWalletError::PersisterLoad(source) => assert!(source.is_transient()),
            other => panic!("expected transient PersisterLoad, got {other:?}"),
        }
        assert_eq!(success_loads.load(Ordering::SeqCst), 0);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn persister_refcount_and_usability_across_failed_load_and_drop() {
        let persister = Arc::new(RecordingPersister::new());
        persister.fail_next_load(PersistenceErrorKind::Fatal);
        let probe = Arc::clone(&persister);
        let manager = make_manager(persister);
        assert_eq!(Arc::strong_count(&probe), MANAGER_PERSISTER_HOLDERS + 1);

        assert!(matches!(
            manager.load_from_persistor().await,
            Err(PlatformWalletError::PersisterLoad(_))
        ));
        assert_eq!(Arc::strong_count(&probe), MANAGER_PERSISTER_HOLDERS + 1);

        manager.load_from_persistor().await.expect("retry succeeds");
        assert!(!manager.identity_sync_manager.sync_admission_closed());
        let report = manager.shutdown().await;
        assert_eq!(
            report.per_worker.get(&WalletWorker::EventAdapter),
            Some(&WorkerStatus::Ok)
        );
        drop(manager);
        assert_eq!(Arc::strong_count(&probe), 1);

        // Dirty drop releases synchronously without shutdown.
        let p2 = Arc::new(RecordingPersister::new());
        let probe2 = Arc::clone(&p2);
        let m2 = make_manager(p2);
        assert_eq!(Arc::strong_count(&probe2), MANAGER_PERSISTER_HOLDERS + 1);
        drop(m2);
        assert_eq!(Arc::strong_count(&probe2), 1);
    }

    #[test]
    fn restored_address_validation_catches_a_row_another_xpub_derived() {
        let account = |seed: u8| key_wallet::Account {
            parent_wallet_id: None,
            account_type: AccountType::DashpayExternalAccount {
                index: ChildIndex::ZERO,
                user_identity_id: [0xAA; 32],
                friend_identity_id: [0x01; 32],
            },
            network: Network::Testnet,
            account_xpub: ExtendedPubKey::from_priv(
                &ExtendedPrivKey::new_master(Network::Testnet, &[seed; 32]).expect("master"),
            ),
            is_watch_only: true,
        };
        let (current, previous) = (account(1), account(2));
        let managed = ManagedCoreFundsAccount::from_account(&current).expect("managed");
        let pool = managed.managed_account_type().address_pools()[0].clone();
        assert_eq!(pool.pool_type(), AddressPoolType::Absent);
        assert!(pool_derives_from(&pool, &current));

        let last = pool.highest_generated().expect("window");
        let with_last_row_from = |from: &key_wallet::Account| {
            let mut pool = pool.clone();
            let mut info = pool.addresses()[&last].clone();
            info.address = from
                .derive_address_at(AddressPoolType::Absent, last, None)
                .expect("derive");
            pool.insert(info).expect("replace");
            pool
        };

        assert!(pool_derives_from(&with_last_row_from(&current), &current));
        assert!(!pool_derives_from(&with_last_row_from(&previous), &current));
    }

    #[test]
    fn should_restore_gap_rows_share_budget_and_drop_unmatched_pools() {
        let (wallet, mut info) = wallet_and_info();
        let mut probe = external_pool(&mut info).clone();
        let index = probe.highest_generated().map_or(0, |h| h + 1) + 5;
        derive_through(&mut probe, &wallet.key_source_for_account(BIP44_0), index).expect("derive");
        let mut row = probe.addresses()[&index].clone();
        row.state = AddressState::Used;

        let stats = |routed, dropped| AddressPoolRestoreStats {
            routed,
            dropped,
            ..Default::default()
        };
        assert_eq!(
            restore_account_address_pools(
                &wallet,
                &mut info,
                vec![entry(BIP44_0, AddressPoolType::External, vec![row])],
            ),
            stats(1, 0)
        );
        let pool = external_pool(&mut info);
        assert!((0..index).all(|i| pool.addresses().contains_key(&i)));
        assert!(pool.addresses()[&(index - 1)].is_available());
        assert_eq!(pool.highest_used(), Some(index));

        // Shared gap-fill budget across two entries for the same pool.
        let (wallet, mut info) = wallet_and_info();
        let mut probe = external_pool(&mut info).clone();
        let first = probe.highest_generated().map_or(0, |h| h + 1) + MAX_RESTORE_GAP_FILL / 2;
        let second = first + 1 + MAX_RESTORE_GAP_FILL / 2 + 1;
        derive_through(&mut probe, &wallet.key_source_for_account(BIP44_0), second)
            .expect("derive");
        assert_eq!(
            restore_account_address_pools(
                &wallet,
                &mut info,
                vec![
                    entry(
                        BIP44_0,
                        AddressPoolType::External,
                        vec![probe.addresses()[&first].clone()]
                    ),
                    entry(
                        BIP44_0,
                        AddressPoolType::External,
                        vec![probe.addresses()[&second].clone()]
                    ),
                ],
            ),
            stats(1, 1)
        );

        // Missing account or missing pool type drops once.
        let (wallet, mut info) = wallet_and_info();
        let row = external_pool(&mut info).addresses()[&0].clone();
        assert_eq!(
            restore_account_address_pools(
                &wallet,
                &mut info,
                vec![entry(
                    AccountType::CoinJoin {
                        index: ChildIndex::new_const(9)
                    },
                    AddressPoolType::External,
                    vec![row.clone()],
                )],
            ),
            stats(0, 1)
        );
        assert_eq!(
            restore_account_address_pools(
                &wallet,
                &mut info,
                vec![entry(BIP44_0, AddressPoolType::AbsentHardened, vec![row])],
            ),
            stats(0, 1)
        );
    }

    #[test]
    fn should_not_reissue_lost_or_corrupt_invitation_rows_after_restart() {
        // Lost row past initial pre-derived window.
        let (wallet, mut info) = wallet_and_info();
        let ks = wallet.key_source_for_account(AccountType::IdentityInvitation);
        let mut probe = invitation_pool_clone(&mut info);
        let lost = probe.highest_generated().map_or(0, |h| h + 1);
        let last = lost + 1 + probe.gap_limit();
        derive_through(&mut probe, &ks, last).expect("derive");
        let rows = rows_skipping(&probe, last, lost + 1, lost);
        restore_account_address_pools(
            &wallet,
            &mut info,
            vec![entry(
                AccountType::IdentityInvitation,
                probe.pool_type(),
                rows,
            )],
        );
        assert_eq!(
            next_invitation_address(&mut info),
            probe.addresses()[&(lost + 2)].address
        );

        // Lost row inside pre-derived window (2) and in gap-fill (5).
        let highest_used = 6;
        for lost in [2, 5] {
            let (wallet, mut info) = wallet_and_info();
            let ks = wallet.key_source_for_account(AccountType::IdentityInvitation);
            let mut pool = invitation_pool_clone(&mut info);
            let last = highest_used + pool.gap_limit();
            derive_through(&mut pool, &ks, last).expect("derive");
            let rows = rows_skipping(&pool, last, highest_used, lost);
            restore_account_address_pools(
                &wallet,
                &mut info,
                vec![entry(
                    AccountType::IdentityInvitation,
                    pool.pool_type(),
                    rows,
                )],
            );
            let next = next_invitation_address(&mut info);
            assert_ne!(next, pool.addresses()[&lost].address);
            assert_eq!(next, pool.addresses()[&(highest_used + 1)].address);
        }

        // Corrupt u32::MAX index dropped without blocking next valid key.
        let (wallet, mut info) = wallet_and_info();
        let pool = invitation_pool_clone(&mut info);
        let mut used = pool.addresses()[&0].clone();
        used.state = AddressState::Used;
        let expected = pool.addresses()[&1].address.clone();
        let mut corrupt = pool.addresses()[&2].clone();
        corrupt.index = u32::MAX;
        let stats = restore_account_address_pools(
            &wallet,
            &mut info,
            vec![entry(
                AccountType::IdentityInvitation,
                pool.pool_type(),
                vec![used, corrupt],
            )],
        );
        assert_eq!(stats.routed, 1);
        assert_eq!(stats.dropped, 1);
        assert!(stats.funding_issuance_floors.is_empty());
        assert_eq!(next_invitation_address(&mut info), expected);
    }

    #[test]
    fn should_not_reissue_a_lost_dashpay_payment_address_after_restart() {
        let (mut wallet, mut info) = wallet_and_info();
        let key = DashpayAccountKey {
            index: ChildIndex::ZERO,
            user_identity_id: [0xAA; 32],
            friend_identity_id: [0x01; 32],
        };
        let account_type = AccountType::DashpayExternalAccount {
            index: key.index,
            user_identity_id: key.user_identity_id,
            friend_identity_id: key.friend_identity_id,
        };
        let contact_xpub = ExtendedPubKey::from_priv(
            &ExtendedPrivKey::new_master(Network::Testnet, &[1; 32]).expect("master"),
        );
        wallet
            .add_account(account_type, Some(contact_xpub))
            .expect("add contact account");
        let managed = ManagedCoreFundsAccount::from_account(
            wallet
                .accounts
                .account_of_type(account_type)
                .expect("contact account"),
        )
        .expect("managed");
        info.accounts
            .insert_funds_bearing_account(managed)
            .expect("register");
        let ks = wallet.key_source_for_account(account_type);
        let mut probe = info.accounts.dashpay_external_accounts[&key]
            .managed_account_type()
            .address_pools()[0]
            .clone();
        let lost = probe.highest_generated().map_or(0, |h| h + 1);
        let last = lost + 1 + probe.gap_limit();
        derive_through(&mut probe, &ks, last).expect("derive");
        let rows = rows_skipping(&probe, last, lost + 1, lost);

        restore_account_address_pools(
            &wallet,
            &mut info,
            vec![entry(account_type, probe.pool_type(), rows)],
        );
        let next = info
            .accounts
            .dashpay_external_accounts
            .get_mut(&key)
            .expect("contact account")
            .next_address(Some(&contact_xpub))
            .expect("next address");
        assert_eq!(next, probe.addresses()[&(lost + 2)].address);
    }

    struct TrackedCollateralPersister {
        inner: RecordingPersister,
        tracked: TrackedMasternode,
    }

    impl PlatformWalletPersistence for TrackedCollateralPersister {
        fn store(
            &self,
            wallet_id: WalletId,
            changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            self.inner.store(wallet_id, changeset)
        }

        fn flush(&self, wallet_id: WalletId) -> Result<(), PersistenceError> {
            self.inner.flush(wallet_id)
        }

        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            self.inner.load()
        }

        fn load_tracked_masternodes(
            &self,
            _network: Network,
        ) -> Result<Vec<TrackedMasternode>, PersistenceError> {
            Ok(vec![self.tracked.clone()])
        }
    }

    #[tokio::test]
    async fn should_lock_a_tracked_masternodes_collateral_on_load() {
        const SPARE: u64 = 500_000_000;
        let mut ctx = TestWalletContext::new_random();
        let funding = Transaction::dummy(
            &ctx.receive_address,
            0..1,
            &[MASTERNODE_COLLATERAL_DUFFS, SPARE],
        );
        ctx.check_transaction(
            &funding,
            TransactionContext::InChainLockedBlock(BlockInfo::new(
                1,
                BlockHash::all_zeros(),
                1_700_000_000,
            )),
        )
        .await;
        let collateral = OutPoint::new(funding.txid(), 0);
        let wallet_id = ctx.wallet.compute_wallet_id();
        let tracked = TrackedMasternode {
            pro_tx_hash: [0x42; 32],
            label: None,
            added_at: 0,
            snapshot: TrackedMasternodeSnapshot {
                registration: Some(RegistrationDetails {
                    height: 2,
                    collateral: (collateral.txid.to_byte_array(), collateral.vout),
                    owner_key_hash: [0x01; 20],
                    voting_key_hash: [0x02; 20],
                    operator_public_key: [0x03; 48],
                    payout_script: Vec::new(),
                    service_address: None,
                    is_evonode: false,
                    platform_node_id: None,
                    platform_http_port: None,
                }),
                ..Default::default()
            },
        };

        let inner = single_wallet_persister(ctx.wallet, ctx.managed_wallet, Vec::new());
        let persister = Arc::new(TrackedCollateralPersister { inner, tracked });
        let manager = make_manager(Arc::clone(&persister));
        manager.load_from_persistor().await.expect("load");

        let wallet = manager.get_wallet(&wallet_id).await.expect("registered");
        assert_eq!(wallet.locked_outpoints().await.unwrap(), vec![collateral]);
        assert_eq!(wallet.balance().locked(), MASTERNODE_COLLATERAL_DUFFS);
        assert_eq!(
            wallet
                .core()
                .pooled_spendable_balance(&[AccountTypePreference::BIP44][..], 0)
                .await
                .unwrap(),
            SPARE
        );
        let stored_locks: Vec<_> = persister
            .inner
            .stored()
            .into_iter()
            .filter_map(|(wid, cs)| {
                let locks = cs.core?.outpoint_locks;
                (!locks.is_empty()).then_some((wid, locks))
            })
            .collect();
        assert_eq!(
            stored_locks,
            vec![(wallet_id, BTreeMap::from([(collateral, true)]))]
        );
    }
    #[cfg(feature = "shielded")]
    #[tokio::test]
    async fn should_hold_restore_and_enforce_single_owner_on_shielded_store() {
        const SENDER: [u8; 32] = [0xB1; 32];
        const RECIPIENT: [u8; 32] = [0xA1; 32];

        let build = || {
            let (bound, unbound) = (
                TestWalletContext::new_random(),
                TestWalletContext::new_random(),
            );
            let (bound_id, unbound_id) = (
                bound.wallet.compute_wallet_id(),
                unbound.wallet.compute_wallet_id(),
            );
            let src = [
                (bound.wallet, bound.managed_wallet),
                (unbound.wallet, unbound.managed_wallet),
            ];
            let persister = Arc::new(RecordingPersister::new().loading(move || {
                let wallets = src
                    .iter()
                    .map(|(w, m)| {
                        let wid = w.compute_wallet_id();
                        let mut st = wallet_start_state(w, m, Vec::new());
                        if wid == bound_id {
                            let sender = ManagedIdentity::new(
                                Identity::V0(IdentityV0 {
                                    id: Identifier::from(SENDER),
                                    public_keys: BTreeMap::new(),
                                    balance: 0,
                                    revision: 1,
                                }),
                                0,
                            );
                            st.identity_manager
                                .wallet_identities
                                .insert(wid, BTreeMap::from([(0, sender)]));
                        }
                        (wid, st)
                    })
                    .collect();
                let mut shielded = ShieldedSyncStartState::default();
                shielded
                    .viewing_keys
                    .insert(SubwalletId::new(bound_id, 0), vec![0; 96]);
                ClientStartState {
                    wallets,
                    shielded,
                    ..Default::default()
                }
            }));
            (make_manager(persister), bound_id, unbound_id)
        };
        let save_payment = |path: &Path, bound: WalletId| {
            let mut store = FileBackedShieldedStore::open_path(path, 100).expect("store");
            store
                .arm_private_contact_payment(
                    SubwalletId::new(bound, 0),
                    PendingRedrive {
                        activity_id: [0x21; 32],
                        anchor: [0x22; 32],
                        nullifiers: vec![[0x23; 32]],
                        st_bytes: vec![0xAB; 96],
                        attempts: 0,
                        identity_nonce_finalized: false,
                        identity_user_abandoned: false,
                        spend_context: None,
                        anchor_height: None,
                    },
                    PrivateContactPayment {
                        sender: SENDER,
                        recipient: RECIPIENT,
                        account_reference: 0,
                    },
                    &[PrivatePaymentEntry::for_commitment([0xC1; 32])],
                    0,
                    None,
                )
                .expect("saved");
        };
        async fn held(m: &PlatformWalletManager<RecordingPersister>, wid: WalletId) -> bool {
            m.get_wallet(&wid)
                .await
                .expect("loaded")
                .persister()
                .private_payments_unrestored()
        }
        async fn pair_held(m: &PlatformWalletManager<RecordingPersister>, wid: WalletId) -> bool {
            m.get_wallet(&wid)
                .await
                .expect("loaded")
                .wallet_manager()
                .read()
                .await
                .get_wallet_info(&wid)
                .and_then(|i| {
                    i.identity_manager
                        .managed_identity(&Identifier::from(SENDER))
                })
                .is_some_and(|s| {
                    s.dashpay()
                        .private_reply_pending(&Identifier::from(RECIPIENT))
                })
        }

        // Hold before configure, restore on configure; unbound wallet never held.
        let (mgr, bound, unbound) = build();
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("tree.sqlite");
        save_payment(&path, bound);
        mgr.load_from_persistor().await.expect("loaded");
        assert!(
            held(&mgr, bound).await && !pair_held(&mgr, bound).await && !held(&mgr, unbound).await
        );
        mgr.configure_shielded(&path).await.expect("configured");
        assert!(!held(&mgr, bound).await && pair_held(&mgr, bound).await);

        // Second manager configuring the same live store is refused.
        let (second, _, _) = build();
        match second.configure_shielded(&path).await {
            Err(PlatformWalletError::ShieldedStoreError(message)) => assert!(
                message.contains("already open") && message.contains(&path.display().to_string()),
                "{message}"
            ),
            other => panic!("expected refusal: {other:?}"),
        }
        assert!(
            second.shielded_coordinator().await.is_none()
                && mgr.shielded_coordinator().await.is_some()
        );
        drop(mgr);

        // Configure before load restores during load itself.
        let (mgr2, bound2, _) = build();
        let dir2 = tempfile::tempdir().expect("dir2");
        let path2 = dir2.path().join("tree.sqlite");
        save_payment(&path2, bound2);
        mgr2.configure_shielded(&path2).await.expect("configured");
        mgr2.load_from_persistor().await.expect("loaded");
        assert!(!held(&mgr2, bound2).await && pair_held(&mgr2, bound2).await);
    }
}
