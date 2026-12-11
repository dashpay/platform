//! Hydrate a [`PlatformWalletManager`] from its persister.

use std::collections::btree_map::Entry;
use std::collections::BTreeMap;
#[cfg(feature = "shielded")]
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use crate::changeset::{
    funding_txids, history_accounting, AccountAddressPoolEntry, ClientStartState,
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

use std::time::Duration;

use crate::broadcaster::{BroadcastError, TransactionBroadcaster};
use dashcore::OutPoint;
use dpp::prelude::Identifier;
use key_wallet::account::account_collection::DashpayAccountKey;
use key_wallet::account::derivation::AccountDerivation;
use key_wallet::account::{AccountType, StandardAccountType};
use key_wallet::managed_account::address_pool::{AddressPool, AddressPoolType};
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::wallet::managed_wallet_info::ManagedWalletInfo;
use key_wallet::wallet::Wallet;

use super::accessors::is_watch_only_contact;
use super::history_replay::HistoryReplayError;
use super::{run_blocking_load, PlatformWalletManager};

/// How long the load-time re-dispatch waits for the SPV transport before
/// giving up for this launch. Readiness means the client started AND at
/// least one peer is connected; zero peers turns a send into a definitive
/// rejection rather than a retry, so waiting is the cheaper mistake.
///
/// Generous on purpose: a simulator reaches readiness in seconds, but a
/// cold device on a slow network can take far longer, and giving up early
/// silently defers the send to the next launch — the very delay this whole
/// path exists to remove. Nothing is blocked on the wait; it runs on a
/// detached task.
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
    /// Start SPV before loading history that requires InstantLock verification.
    /// Without a running SPV client, load fails without registering that history
    /// so the caller can start SPV and retry. When SPV is running and a stored
    /// lock fails verification, the lock is dropped with a warning and the
    /// transaction loads as an unconfirmed pending spend (like status-only legacy
    /// InstantSend rows without proof material, rewinding the filter cursor to
    /// wallet birth until rediscovered).
    ///
    /// Any `Err` rolls back partial inserts and leaves the manager usable: fix
    /// the store and call again, or reconstruct. Reconstructing over the same
    /// path needs every strong persister reference released first. Dropping
    /// the manager releases its own references; wallet handles, workers and
    /// in-flight operations can retain others. [`shutdown`](PlatformWalletManager::shutdown)
    /// takes `&self`, so it cannot release the manager's own `Arc<P>`.
    ///
    /// [`WalletManager`]: key_wallet_manager::WalletManager
    pub async fn load_from_persistor(&self) -> Result<(), PlatformWalletError> {
        let persister = Arc::clone(&self.persister);
        let candidates = run_blocking_load(move || persister.replay_lock_candidates())
            .await
            .map_err(PlatformWalletError::from_load_failure)?;
        let evidence = self.spv_manager.verify_history_locks(candidates).await;
        let persister = Arc::clone(&self.persister);
        let start_state = run_blocking_load(move || persister.load_read_snapshot())
            .await
            .map_err(PlatformWalletError::from_load_failure)?;
        let mut outcomes = BTreeMap::new();
        let ClientStartState {
            mut platform_addresses,
            wallets,
            #[cfg(feature = "shielded")]
            shielded,
            retained_private_contact_scan_states,
        } = start_state;
        // Shielded restore happens lazily on `bind_shielded`, not here: only
        // which wallets bound a shielded account is kept from the snapshot.
        // A bind persists the account's viewing key before anything is
        // installed, and refuses when it cannot, so a wallet with no persisted
        // viewing key never bound one, and its shielded store holds no private
        // contact request payment of its. A Clear deletes both together.
        #[cfg(feature = "shielded")]
        let bound_shielded: BTreeSet<WalletId> = shielded
            .viewing_keys
            .keys()
            .map(|id| id.wallet_id)
            .collect();

        // Without stored history the load replay has nothing to rebuild
        // confirmed-spend guards from; say so rather than degrade silently.
        if !wallets.is_empty()
            && !self
                .persister
                .persistence_capabilities()
                .contains(PersistenceCapabilities::CORE_HISTORY_RESTORE)
        {
            tracing::warn!(
                wallets = wallets.len(),
                "load: persister does not restore transaction history; confirmed-spend \
                 guards are not rebuilt until the spends are observed again"
            );
        }

        self.load_tracked_masternodes_from_persistence();

        let persister_dyn: Arc<dyn PlatformWalletPersistence> = Arc::clone(&self.persister) as _;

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
        // Re-dispatches owed by this load, held until the rollback point has
        // passed. See the push site for why they cannot be spawned inline.
        #[allow(clippy::type_complexity)]
        let mut pending_resends: Vec<(
            WalletId,
            Arc<WalletGeneration>,
            Arc<crate::broadcaster::SpvBroadcaster>,
            Vec<dashcore::Transaction>,
        )> = Vec::new();
        // The generation travels with the id: a rollback may only remove the
        // registration THIS call published (see the rollback block below).
        let mut inserted_in_wallets: Vec<(WalletId, Arc<crate::wallet::core::WalletGeneration>)> =
            Vec::new();
        let mut load_error: Option<PlatformWalletError> = None;
        // Wallets this load found already registered and skipped. Their
        // accounting backfill still runs below: one that did not complete at
        // an earlier load is retried by this one.
        let mut already_registered: Vec<WalletId> = Vec::new();
        // The outpoints this load locked in each wallet (the history replay,
        // and the collateral of the masternodes the wallet already knows),
        // stored once the load is past its rollback point.
        let mut load_locks_by_wallet: BTreeMap<WalletId, Vec<OutPoint>> = BTreeMap::new();

        // Each wallet's start state, and whether it was re-read under the
        // durable-cursor lock that `held` still holds (see the publication
        // step below).
        let mut pending: std::collections::VecDeque<(WalletId, ClientWalletStartState, bool)> =
            wallets
                .into_iter()
                .map(|(wallet_id, state)| (wallet_id, state, false))
                .collect();
        // The durable-cursor lock, kept from a re-read to the publication of
        // the wallet processed from it. Nothing between the two takes the
        // lock, and it is released before the rollback below.
        let mut held = None;

        'load: while let Some((expected_wallet_id, wallet_state, reread)) = pending.pop_front() {
            if !reread {
                let cursors = Arc::clone(&self.durable_cursors.cursors).lock_owned().await;
                if self
                    .wallet_manager
                    .read()
                    .await
                    .get_wallet(&expected_wallet_id)
                    .is_some()
                {
                    already_registered.push(expected_wallet_id);
                    continue 'load;
                }
                let persister = Arc::clone(&self.persister);
                let prefetched = evidence.clone();
                match run_blocking_load(move || {
                    let loaded =
                        persister.load_wallet_with_replay(expected_wallet_id, &prefetched)?;
                    // Keep the existing publication fence through an admitted backend transaction.
                    Ok((loaded, cursors))
                })
                .await
                {
                    Ok((mut loaded, cursors)) => {
                        outcomes.extend(loaded.outcomes);
                        platform_addresses.extend(loaded.state.platform_addresses);
                        if let Some(state) = loaded.state.wallets.remove(&expected_wallet_id) {
                            pending.push_front((expected_wallet_id, state, true));
                            held = Some(cursors);
                        }
                    }
                    Err(error) => {
                        load_error = Some(PlatformWalletError::from_load_failure(error));
                        break 'load;
                    }
                }
                continue 'load;
            }
            let mut wallet_state = wallet_state;
            let outcome = match outcomes.remove(&expected_wallet_id) {
                Some(outcome) => outcome,
                None => {
                    match super::history_replay::replay_wallet_history(&mut wallet_state, &evidence)
                        .await
                    {
                        Ok(outcome)
                            if outcome.sweeps.is_empty()
                                && outcome.defeated.is_empty()
                                && outcome.withheld_asset_lock_inputs.is_empty()
                                && outcome.authorization.rejected.is_empty() =>
                        {
                            outcome
                        }
                        Ok(_) => {
                            load_error = Some(PlatformWalletError::from_load_failure(
                                crate::changeset::PersistenceError::backend(
                                    HistoryReplayError::AtomicPersistenceRequired,
                                ),
                            ));
                            break 'load;
                        }
                        Err(error) => {
                            load_error = Some(PlatformWalletError::from_load_failure(
                                crate::changeset::PersistenceError::backend(error),
                            ));
                            break 'load;
                        }
                    }
                }
            };
            let ClientWalletStartState {
                wallet,
                wallet_info,
                mut identity_manager,
                unused_asset_locks,
                unconfirmed_outgoing_txs,
                dashpay_backfill,
                funding_issuance_floors,
                ..
            } = wallet_state;
            let unconfirmed_outgoing_txs = outcome.resendable(unconfirmed_outgoing_txs);
            let recorded_conflicts = outcome.recorded_conflicts;
            // A replayed ProRegTx locks its collateral, and no wallet event
            // carries that lock to the persister: it is stored with the
            // other locks this load makes.
            let replay_locks = outcome.locked_outpoints;
            let tracked_asset_locks = unused_asset_locks.into_values().flatten().collect();

            // Canonical id recomputed from the wallet's own key material.
            // Computed up front — before `insert_wallet` consumes `wallet` —
            // so we can both validate it against the persisted map key
            // (below) and key this generation's in-broadcast fence map by it.
            let wallet_id = wallet.compute_wallet_id();

            // The fence map is per WALLET, not per generation. On a first load
            // the registry is empty and this is a fresh map; a re-load — or a
            // load that follows a removal — inherits whatever pending spends the
            // previous generation under this id left standing, rather than
            // handing the restored UTXOs back unprotected.
            //
            // A fresh PROCESS still starts empty: this registry is not durable.
            // See `InBroadcastFences` for what closing that half requires.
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
                observed_input_conflicts: Mutex::new(recorded_conflicts),
                finalized_spends: Default::default(),
                core_wallet: wallet_info,
                generation: Arc::clone(&generation),
                identity_manager: {
                    // A backend that does not attest the private contact
                    // request scan state, with the atomic changesets it needs,
                    // keeps no current copy of it: the store is read from its
                    // start.
                    if !self
                        .persister
                        .persistence_capabilities()
                        .contains(PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART)
                    {
                        identity_manager.forget_private_contact_scan_state();
                    }
                    let mut identity_manager = IdentityManager::from(identity_manager);
                    // Records the host kept marked for this id after an
                    // earlier wallet under it was removed hold their
                    // identities, those loaded now and those added later, as
                    // a record of their own marked would.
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
                dpns_name_states: std::collections::BTreeMap::new(),
                dashpay_backfill,
                rewind_barrier: Default::default(),
                tracked_collaterals: Default::default(),
                funding_issuance_floors,
            };
            // Keep the collateral of every masternode the wallet already
            // knows out of coin selection before the wallet is published, so
            // nothing can spend it in between: registrations restored into
            // its history without a transaction check, and tracked
            // masternodes whose registration has been fetched. See
            // `wallet::outpoint_locks`.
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
            // Seed the double-spend screen's session memory from the
            // freshly restored state: it closes the race where SPV's
            // chainlock dispatcher promotion-evicts a restored spender
            // before the first catch-up resume ever reads it.
            seed_observed_input_conflicts(&platform_info);

            // The cursor the host just handed back is the durable one; it
            // seeds the shared record of it as the wallet is published below.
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
                    None => Arc::clone(&self.durable_cursors.cursors).lock_owned().await,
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
                // Only the locks of a snapshot that became the live wallet
                // are stored: one skipped for a wallet already registered, or
                // dropped for a fresh read, says nothing about the live one.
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

            let broadcaster = Arc::new(crate::broadcaster::SpvBroadcaster::new(Arc::clone(
                &self.spv_manager,
            )));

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
            // Safe against double-spending: this re-sends the SAME stored
            // bytes, which is idempotent for the network, and `start_broadcast`
            // is idempotent per txid. The real hazard would be re-dispatching
            // without the accounting replay above — the input would be
            // selectable again and this wallet could sign a conflicting
            // transaction. That is why the two halves ship together.
            //
            // An unproven restored pending spend (including one whose stored
            // InstantLock failed SPV verification) is re-broadcast at load on
            // the FFI path as well; rust-dashcore has no automatic expiry of
            // pending spends (rust-dashcore#1641).
            if !unconfirmed_outgoing_txs.is_empty() {
                // Queued, not spawned: a later iteration can still fail and
                // roll this registration back, and a task already waiting on
                // transport readiness would outlive it and rebroadcast for a
                // wallet that no longer exists. Spawned after the rollback
                // point instead, with the generation carried along so the
                // task can tell whether the registration it was created for
                // is still the live one.
                pending_resends.push((
                    wallet_id,
                    Arc::clone(&generation),
                    Arc::clone(&broadcaster),
                    unconfirmed_outgoing_txs,
                ));
            }

            let platform_wallet = Arc::new(PlatformWallet::new(
                Arc::clone(&self.sdk),
                wallet_id,
                Arc::clone(&self.wallet_manager),
                generation,
                Arc::clone(&self.lock_notify),
                Arc::clone(&persister_dyn),
                broadcaster,
                Arc::clone(&self.sync_fault),
                Arc::clone(&self.durable_cursors),
            ));

            // Initialize the platform-address provider. If the snapshot
            // carried a slice for this wallet, restore it directly;
            // otherwise do a fresh scan from the live wallet manager.
            // Failures break to the rollback path below.
            if let Some(persisted) = platform_addresses.remove(&wallet_id) {
                if let Err(e) = platform_wallet
                    .platform()
                    .initialize_from_persisted(persisted)
                    .await
                {
                    // Wrap the already-typed error rather than stringify it, so
                    // its concrete variant and source chain survive — the same
                    // shape `register_wallet` returns for this same failure.
                    load_error = Some(PlatformWalletError::from_restore_failure(e));
                    break 'load;
                }
            } else {
                platform_wallet.platform().initialize().await;
            }

            // Before the wallet is published: a public contact request it
            // sends or accepts waits until the reservations of its unconfirmed
            // private payments from an earlier process are restored from the
            // shielded store, which only a configured store can show.
            // So does one whose persister keeps the private scan state: only it
            // lets a private payment be paid, so only its wallet can have one
            // the journal keeps that no marker shows. Restored below once the
            // load is published when a store is configured, by
            // `configure_shielded` otherwise.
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
            // Walk back every wallet committed in this call so the
            // manager state matches what it was before. Order:
            // remove from `self.wallets` first (UI surface), then
            // from the inner `wallet_manager`.
            // Generation-checked, exactly like `remove_wallet`'s own removal:
            // a concurrent removal frees an id and a registration can publish
            // a DIFFERENT generation under it before this rollback runs.
            // Removing by id alone would delete that live wallet — one this
            // call never created and whose owner is still using it.
            let rolled_back = std::cell::RefCell::new(Vec::<WalletId>::new());
            if !inserted_in_wallets.is_empty() {
                self.wallets.rcu(|wallets| {
                    // `rcu` may retry, so this is rebuilt per attempt rather
                    // than accumulated across them.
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
            // Wait-free, purely for the diagnostics below: an id still in the
            // map after the rollback is one a same-id re-registration owns.
            let still_mapped = self.wallets.load();
            if !inserted_in_manager.is_empty() {
                let mut wm = self.wallet_manager.write().await;
                for id in &inserted_in_manager {
                    // A published id whose generation is no longer ours belongs
                    // to a newer registration; taking it out of the inner
                    // manager would strip a live wallet of its backing. An id
                    // that never reached `self.wallets` (this call failed
                    // between the two inserts) has no such owner and is unwound
                    // as before.
                    let published = inserted_in_wallets.iter().any(|(w, _)| w == id);
                    if published && !rolled_back.contains(id) {
                        // Two distinct states reach here, and saying the wrong
                        // one sends whoever reads this after a
                        // wallet-disappeared report chasing the wrong
                        // generation: either something else already removed
                        // the entry (a completed concurrent `remove_wallet`),
                        // or a same-id re-registration published a generation
                        // that is not ours. Only the second leaves anything in
                        // place.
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
                    // As `remove_wallet` does, while this load's wallet
                    // still holds the id.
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

        // The locks this load made are stored here, since no wallet event
        // carries them. See `wallet::outpoint_locks`.
        persist_outpoint_locks(&*self.persister, load_locks_by_wallet);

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

        // A store configured before this load
        // restores the held wallets' private payments now, with no keys and
        // without waiting on the store, which a scan may hold; otherwise
        // `configure_shielded` does.
        #[cfg(feature = "shielded")]
        if let Some(coordinator) = self.shielded_coordinator().await {
            self.restore_private_payments_without_waiting(&coordinator, true)
                .await;
        }

        // Every registration here is one this load
        // actually committed, so the transactions now have a wallet to belong
        // to for as long as it stays registered.
        //
        // Detached on purpose — nothing may block the load on transport
        // readiness — which is why each task re-checks that its wallet is
        // still the live registration before putting anything on the wire. A
        // wallet removed while the task waits leaves the generation pointer
        // pointing at nothing the map holds any more, and the re-dispatch is
        // abandoned rather than broadcasting on behalf of a wallet that is
        // gone.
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

                    // Peers can go away between the readiness gate and the
                    // send. Nothing owns a transaction that never left, so
                    // wait for the transport once more and try again rather
                    // than deferring it to the next launch.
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
                        // Stop the batch. A later transaction may spend this
                        // one's change, and dispatching it against an output
                        // the network has never seen would put a transaction
                        // on the wire that cannot be accepted. The remainder
                        // is offered again at the next launch.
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

    /// Backfill per-wallet accounting for the stored transactions the
    /// persister holds without one (see
    /// [`PlatformWalletPersistence::load_core_history_for_accounting`]).
    /// Nothing is written unless every step succeeds, so a failed backfill
    /// simply runs again at the next load. A transaction whose wallet-signed
    /// input cannot be resolved yet gets no row and keeps the backfill open
    /// (no completion marker), so the next load retries it.
    async fn backfill_history_accounting(&self, wallet_id: WalletId) {
        let persister = Arc::clone(&self.persister);
        let unaccounted =
            match run_blocking_load(move || persister.load_core_history_for_accounting(wallet_id))
                .await
            {
                Ok(Some(unaccounted)) => unaccounted,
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
        let complete = accounted.is_complete();
        if !complete {
            tracing::info!(
                wallet_id = %hex::encode(wallet_id),
                unresolved = accounted.unresolved.len(),
                "load: some stored transactions spend wallet coins whose funding \
                 transaction is unavailable; leaving them unaccounted for the next load"
            );
        }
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
    /// The broadcaster proved no bytes reached the network — peers went away
    /// between the readiness gate and the send. Nothing is tracking this
    /// transaction, so the rest of the batch must not proceed: anything
    /// spending its change would be built on an output the network has never
    /// seen.
    NotSent,
}

/// Re-dispatch one unconfirmed send, under the wallet's lifecycle gate.
///
/// Split out of the spawn loop so the part that has to be right can be tested
/// directly: the gate is held across BOTH the liveness check and the network
/// step, which is the whole contract of
/// [`WalletGeneration::payment_guard`](crate::wallet::core::WalletGeneration::payment_guard).
/// A bare `Arc::ptr_eq` is a point-in-time observation, and teardown can take
/// the exclusive side between it and the broadcast, so a removed wallet's
/// transaction would still go out.
///
/// Taken per transaction rather than once around a batch: each broadcast waits
/// for an acceptance signal, and holding the gate across a whole batch would
/// stall a removal for as long as the batch takes.
///
/// Lock order is the one the gate documents — gate first, wallet-manager read
/// lock second, never the reverse.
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
        // Expected for the orphaned case: sent, no acceptance signal, now
        // owned by the rebroadcast timer.
        Err(BroadcastError::MaybeSent { reason }) => tracing::info!(
            %txid,
            %reason,
            "load: re-dispatched unconfirmed send, no acceptance signal yet — \
             handed to the rebroadcast timer"
        ),
        // Provably never sent, so the timer never took ownership. Matched by
        // name rather than as a catch-all: a variant added later should make
        // this a compile error, not silently inherit "nothing was sent".
        Err(e @ BroadcastError::Rejected { .. }) => {
            tracing::warn!(%txid, error = ?e, "load: re-dispatch was not sent");
            return ResendOutcome::NotSent;
        }
    }
    ResendOutcome::Dispatched
}

/// Of the registrations this load published, the ones a rollback may still
/// take back: those whose map entry is *still the same generation* this call
/// inserted.
///
/// A concurrent `remove_wallet` frees an id, and a registration can publish a
/// different generation under it before a later iteration's failure reaches
/// the rollback. Removing by id alone would delete that live wallet — one this
/// call never created and whose owner is still using it. Same rule
/// `remove_wallet` applies to its own removal.
///
/// Pure so the invariant is unit-testable without racing a real load against a
/// real re-registration.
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
mod idempotent_load_tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use super::rollback_targets;
    use crate::wallet::core::WalletGeneration;

    use key_wallet::test_utils::TestWalletContext;
    use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
    use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
    use key_wallet::wallet::ManagedWalletInfo;
    use key_wallet::Wallet;

    use std::sync::Mutex;

    use dashcore::{Network, OutPoint, Transaction, Txid};
    use key_wallet::account::{AccountType, ManagedAccountTrait, StandardAccountType};
    use key_wallet::bip32::ChildIndex;
    use key_wallet::managed_account::transaction_record::{
        TransactionDirection, TransactionRecord,
    };
    use key_wallet::transaction_checking::{TransactionContext, TransactionType};

    use crate::changeset::{
        ClientStartState, ClientWalletStartState, IdentityManagerStartState, PersistenceError,
        PlatformWalletChangeSet, PlatformWalletPersistence, RecordedHistory, StoredTransaction,
        WalletAccounting,
    };
    use crate::events::PlatformEventHandler;
    use crate::test_support::NoopTestEventHandler;
    use crate::wallet::asset_lock::tracked::{AssetLockStatus, TrackedAssetLock};
    use crate::wallet::platform_wallet::{ObservedInputConflict, WalletId};
    use crate::PlatformWalletManager;

    /// Persister that hands back one wallet plus the outgoing sends the
    /// host still holds as unconfirmed — the shape `loadWalletList`
    /// produces for a send whose broadcast got no acceptance signal.
    struct PendingSendPersister {
        wallet: Wallet,
        managed: ManagedWalletInfo,
        pending: Vec<dashcore::Transaction>,
    }

    impl PlatformWalletPersistence for PendingSendPersister {
        fn store(
            &self,
            _wallet_id: WalletId,
            _changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            Ok(())
        }

        fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
            Ok(())
        }

        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            let mut wallets = BTreeMap::new();
            wallets.insert(
                self.wallet.compute_wallet_id(),
                ClientWalletStartState {
                    wallet: self.wallet.clone(),
                    wallet_info: self.managed.clone(),
                    identity_manager: IdentityManagerStartState::default(),
                    unused_asset_locks: BTreeMap::new(),
                    unconfirmed_outgoing_txs: self.pending.clone(),
                    recorded_history: Default::default(),
                    dashpay_backfill: Default::default(),
                    funding_issuance_floors: Default::default(),
                },
            );
            Ok(ClientStartState {
                wallets,
                ..Default::default()
            })
        }
    }

    /// A transaction spending `previous_output` to somewhere that is not
    /// this wallet — enough for the mempool check to see the input leave.
    fn spend_to(previous_output: dashcore::OutPoint, value: u64) -> dashcore::Transaction {
        dashcore::Transaction {
            version: 2,
            lock_time: 0,
            input: vec![dashcore::TxIn {
                previous_output,
                script_sig: dashcore::ScriptBuf::new(),
                sequence: 0xffff_ffff,
                witness: Default::default(),
            }],
            output: vec![dashcore::TxOut {
                value,
                script_pubkey: dashcore::ScriptBuf::from_hex(
                    "76a914000000000000000000000000000000000000000088ac",
                )
                .expect("static foreign p2pkh script"),
            }],
            special_transaction_payload: None,
        }
    }

    /// Persister whose `load()` returns a single-wallet snapshot rebuilt
    /// fresh on every call — `load_from_persistor` moves `wallets` out of
    /// the returned state, so each hydration needs its own copy. Mirrors a
    /// real device where the same persisted rows are handed back on every
    /// `loadFromPersistor` the app fires (once per SDK re-activation).
    struct SingleWalletPersister {
        wallet: Wallet,
        managed: ManagedWalletInfo,
    }

    impl PlatformWalletPersistence for SingleWalletPersister {
        fn store(
            &self,
            _wallet_id: WalletId,
            _changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            Ok(())
        }

        fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
            Ok(())
        }

        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            let wallet_id = self.wallet.compute_wallet_id();
            let mut wallets = BTreeMap::new();
            wallets.insert(
                wallet_id,
                ClientWalletStartState {
                    wallet: self.wallet.clone(),
                    wallet_info: self.managed.clone(),
                    identity_manager: IdentityManagerStartState::default(),
                    unused_asset_locks: BTreeMap::new(),
                    unconfirmed_outgoing_txs: Vec::new(),
                    recorded_history: Default::default(),
                    dashpay_backfill: Default::default(),
                    funding_issuance_floors: Default::default(),
                },
            );
            Ok(ClientStartState {
                wallets,
                ..Default::default()
            })
        }
    }

    /// Two entries: the real wallet under its true id, and the same wallet
    /// under a key that cannot be the id it recomputes to. The second entry
    /// sorts last, so the loader publishes the first and then fails the
    /// id-match check — the only way to drive the rollback without racing a
    /// real failure.
    struct MismatchedSecondWalletPersister {
        wallet: Wallet,
        managed: ManagedWalletInfo,
    }

    impl PlatformWalletPersistence for MismatchedSecondWalletPersister {
        fn store(
            &self,
            _wallet_id: WalletId,
            _changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            Ok(())
        }

        fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
            Ok(())
        }

        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            let entry = || ClientWalletStartState {
                wallet: self.wallet.clone(),
                wallet_info: self.managed.clone(),
                identity_manager: IdentityManagerStartState::default(),
                unused_asset_locks: BTreeMap::new(),
                unconfirmed_outgoing_txs: Vec::new(),
                recorded_history: Default::default(),
                dashpay_backfill: Default::default(),
                funding_issuance_floors: Default::default(),
            };
            let mut wallets = BTreeMap::new();
            wallets.insert(self.wallet.compute_wallet_id(), entry());
            // Sorts after any real id, so it is processed second.
            wallets.insert([0xFF; 32], entry());
            Ok(ClientStartState {
                wallets,
                ..Default::default()
            })
        }
    }

    fn make_manager(
        persister: SingleWalletPersister,
    ) -> Arc<PlatformWalletManager<SingleWalletPersister>> {
        let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
        let event_handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopTestEventHandler);
        Arc::new(PlatformWalletManager::new(
            sdk,
            Arc::new(persister),
            event_handler,
        ))
    }

    use crate::broadcaster::BroadcastError;
    use std::time::Duration;

    /// Broadcaster that records what it was asked to send, so a test can
    /// assert on the absence of a broadcast rather than on log output.
    struct CountingBroadcaster {
        sent: Arc<std::sync::Mutex<Vec<dashcore::Txid>>>,
    }

    impl CountingBroadcaster {
        fn new() -> Self {
            Self {
                sent: Arc::new(std::sync::Mutex::new(Vec::new())),
            }
        }
    }

    #[async_trait::async_trait]
    impl crate::broadcaster::TransactionBroadcaster for CountingBroadcaster {
        async fn broadcast(
            &self,
            transaction: &dashcore::Transaction,
        ) -> Result<dashcore::Txid, BroadcastError> {
            let txid = transaction.txid();
            self.sent.lock().expect("sent mutex").push(txid);
            // The answer the orphaned case actually gets: the bytes went out
            // and nothing echoed them back. `resend_one` must treat this as a
            // dispatch, not a failure.
            Err(BroadcastError::MaybeSent {
                reason: "test: no acceptance signal".to_string(),
            })
        }

        async fn wait_until_ready(&self, _timeout: Duration) -> bool {
            true
        }
    }

    /// A wallet still registered under the generation the resend was created
    /// for gets its transaction put on the wire. `MaybeSent` is the expected
    /// answer here and still counts as dispatched — treating it as a failure
    /// is what made the healthy path look broken in the logs.
    #[tokio::test]
    async fn resend_dispatches_while_the_wallet_is_still_registered() {
        let ctx = TestWalletContext::new_random();
        let wallet_id = ctx.wallet.compute_wallet_id();
        let manager = make_manager(SingleWalletPersister {
            wallet: ctx.wallet,
            managed: ctx.managed_wallet,
        });
        manager
            .load_from_persistor()
            .await
            .expect("the wallet must load");
        let generation = Arc::clone(
            manager
                .get_wallet(&wallet_id)
                .await
                .expect("registered")
                .generation(),
        );

        let broadcaster = CountingBroadcaster::new();
        let sent = Arc::clone(&broadcaster.sent);
        let tx = spend_to(
            dashcore::OutPoint {
                txid: "0000000000000000000000000000000000000000000000000000000000000001"
                    .parse()
                    .expect("static txid"),
                vout: 0,
            },
            10_000,
        );

        let outcome = super::resend_one(
            &wallet_id,
            &generation,
            &manager.wallet_manager,
            &broadcaster,
            &tx,
        )
        .await;

        assert_eq!(outcome, super::ResendOutcome::Dispatched);
        assert_eq!(
            *sent.lock().expect("sent mutex"),
            vec![tx.txid()],
            "the transaction must reach the broadcaster"
        );
    }

    /// A broadcaster that proves nothing was sent must not be reported as a
    /// dispatch.
    ///
    /// `Rejected` means no bytes reached the network, so dash-spv never took
    /// the transaction into its rebroadcast set and nothing will retry it on
    /// its own. Reporting it as dispatched would also let the caller continue
    /// a dependent batch against an output the network has never seen.
    #[tokio::test]
    async fn resend_reports_not_sent_when_the_broadcaster_refuses() {
        let ctx = TestWalletContext::new_random();
        let wallet_id = ctx.wallet.compute_wallet_id();
        let manager = make_manager(SingleWalletPersister {
            wallet: ctx.wallet,
            managed: ctx.managed_wallet,
        });
        manager
            .load_from_persistor()
            .await
            .expect("the wallet must load");
        let generation = Arc::clone(
            manager
                .get_wallet(&wallet_id)
                .await
                .expect("registered")
                .generation(),
        );

        let broadcaster = RejectingBroadcaster;
        let tx = spend_to(
            dashcore::OutPoint {
                txid: "0000000000000000000000000000000000000000000000000000000000000003"
                    .parse()
                    .expect("static txid"),
                vout: 0,
            },
            10_000,
        );

        let outcome = super::resend_one(
            &wallet_id,
            &generation,
            &manager.wallet_manager,
            &broadcaster,
            &tx,
        )
        .await;

        assert_eq!(
            outcome,
            super::ResendOutcome::NotSent,
            "a provably unsent transaction has no owner and must say so"
        );
    }

    /// Broadcaster that refuses every send the way zero connected peers does.
    struct RejectingBroadcaster;

    #[async_trait::async_trait]
    impl crate::broadcaster::TransactionBroadcaster for RejectingBroadcaster {
        async fn broadcast(
            &self,
            _transaction: &dashcore::Transaction,
        ) -> Result<dashcore::Txid, BroadcastError> {
            Err(BroadcastError::Rejected {
                reason: "test: no connected peers".to_string(),
            })
        }

        async fn wait_until_ready(&self, _timeout: Duration) -> bool {
            true
        }
    }

    /// The guard this exists for: a wallet removed while the resend was
    /// waiting must not have its transaction broadcast.
    ///
    /// Without the liveness check — or with it taken outside the lifecycle
    /// gate, where teardown can slip past it — this sends on behalf of a
    /// wallet the manager no longer has. Asserting on the broadcaster rather
    /// than on a log line is the point: the check can be deleted and every
    /// other test here still passes.
    #[tokio::test]
    async fn resend_is_abandoned_once_the_wallet_is_gone() {
        let ctx = TestWalletContext::new_random();
        let wallet_id = ctx.wallet.compute_wallet_id();
        let manager = make_manager(SingleWalletPersister {
            wallet: ctx.wallet,
            managed: ctx.managed_wallet,
        });
        manager
            .load_from_persistor()
            .await
            .expect("the wallet must load");
        let generation = Arc::clone(
            manager
                .get_wallet(&wallet_id)
                .await
                .expect("registered")
                .generation(),
        );

        // The registration the resend was created for is gone.
        manager
            .wallet_manager
            .write()
            .await
            .remove_wallet(&wallet_id)
            .expect("the wallet this test just registered must be removable");

        let broadcaster = CountingBroadcaster::new();
        let sent = Arc::clone(&broadcaster.sent);
        let tx = spend_to(
            dashcore::OutPoint {
                txid: "0000000000000000000000000000000000000000000000000000000000000002"
                    .parse()
                    .expect("static txid"),
                vout: 0,
            },
            10_000,
        );

        let outcome = super::resend_one(
            &wallet_id,
            &generation,
            &manager.wallet_manager,
            &broadcaster,
            &tx,
        )
        .await;

        assert_eq!(outcome, super::ResendOutcome::Abandoned);
        assert!(
            sent.lock().expect("sent mutex").is_empty(),
            "nothing may be broadcast for a wallet that is no longer registered"
        );
    }

    /// A send the host still holds as unconfirmed has to be replayed at
    /// load, or the coin it spent comes back as spendable.
    ///
    /// The spend effect is never persisted — `isSpent` stays false on the
    /// input row until the spending transaction reaches a block, because a
    /// mempool-only sighting is reversible by eviction — so the restored
    /// UTXO set hands that input straight back. A running app is still
    /// correct, holding the effect in memory; across a restart it used to
    /// be recovered only by re-observing the transaction on the network,
    /// which never happens for a send that did not reach the network. The
    /// balance then re-counted the coin, permanently (support ticket
    /// 32189).
    ///
    /// Asserting on `balance()` rather than on the account internals is
    /// deliberate: that is the number the UI reads, and it is mirrored
    /// from the replayed state a few lines after the replay runs.
    #[tokio::test]
    async fn load_replays_an_unconfirmed_outgoing_send() {
        let (ctx, funding) = TestWalletContext::new_random()
            .with_mempool_funding(100_000)
            .await;
        let wallet_id = ctx.wallet.compute_wallet_id();
        let funded_outpoint = dashcore::OutPoint {
            txid: funding.txid(),
            vout: 0,
        };

        // Without a replay this is what the restore alone would leave
        // standing, so it is also the failure the assertion below catches.
        let address = dashcore::Address::from_script(
            &funding.output[0].script_pubkey,
            dashcore::Network::Testnet,
        )
        .unwrap();
        let spend = authorize(
            &ctx.wallet,
            &ctx.managed_wallet,
            &address,
            spend_to(funded_outpoint, 74_000),
        );
        let manager = make_pending_manager(PendingSendPersister {
            wallet: ctx.wallet,
            managed: ctx.managed_wallet,
            pending: vec![spend],
        });

        manager
            .load_from_persistor()
            .await
            .expect("the wallet must load");

        let wallet = manager
            .get_wallet(&wallet_id)
            .await
            .expect("the loaded wallet must be registered");
        let balance = wallet.balance();
        let total = balance.confirmed() + balance.unconfirmed();
        assert_eq!(
            total, 0,
            "the replayed send spends the only coin, so nothing may remain \
             spendable; {} duffs left means the input came back",
            total
        );
    }

    /// Persister that hands back a projection holding only the persisted
    /// UTXO set (no in-memory transactions) plus the stored history — the
    /// shape of a persister that leaves the replay to the shared load.
    struct RecordedHistoryPersister {
        wallet: Wallet,
        managed: ManagedWalletInfo,
        history: RecordedHistory,
        asset_locks: BTreeMap<dashcore::OutPoint, TrackedAssetLock>,
    }

    impl PlatformWalletPersistence for RecordedHistoryPersister {
        fn store(
            &self,
            _wallet_id: WalletId,
            _changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            Ok(())
        }

        fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
            Ok(())
        }

        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            let mut wallets = BTreeMap::new();
            wallets.insert(
                self.wallet.compute_wallet_id(),
                ClientWalletStartState {
                    wallet: self.wallet.clone(),
                    wallet_info: self.managed.clone(),
                    identity_manager: IdentityManagerStartState::default(),
                    unused_asset_locks: [(0, self.asset_locks.clone())].into_iter().collect(),
                    unconfirmed_outgoing_txs: Vec::new(),
                    recorded_history: self.history.clone(),
                    dashpay_backfill: Default::default(),
                    funding_issuance_floors: Default::default(),
                },
            );
            Ok(ClientStartState {
                wallets,
                ..Default::default()
            })
        }
    }

    #[tokio::test]
    async fn should_gate_nonterminal_tracked_only_instant_send_and_leave_consumed_archival() {
        use dpp::identity::state_transition::asset_lock_proof::instant::InstantAssetLockProof;
        use dpp::prelude::AssetLockProof;
        use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
        for (status, has_proof, needs_evidence) in [
            (AssetLockStatus::InstantSendLocked, false, false),
            (AssetLockStatus::Broadcast, true, true),
            (AssetLockStatus::Consumed, true, false),
        ] {
            let (ctx, funding) = TestWalletContext::new_random()
                .with_mempool_funding(100_000)
                .await;
            let spend = spend_to(OutPoint::new(funding.txid(), 0), 74_000);
            let (instant_lock, _) =
                crate::manager::history_replay::tests::checked_instant_lock(&spend).await;
            let lock = TrackedAssetLock {
                operation_id: None,
                shielded_recipient: None,
                out_point: OutPoint::new(spend.txid(), 0),
                transaction: spend.clone(),
                account_index: 0,
                funding_type: AssetLockFundingType::IdentityRegistration,
                identity_index: 0,
                amount: 74_000,
                status,
                proof: has_proof.then(|| {
                    AssetLockProof::Instant(InstantAssetLockProof::new(instant_lock, spend, 0))
                }),
            };
            let persister = RecordedHistoryPersister {
                wallet: ctx.wallet,
                managed: ctx.managed_wallet,
                history: Default::default(),
                asset_locks: [(lock.out_point, lock)].into(),
            };
            let mut loaded = persister.load().unwrap();
            let wallet = loaded.wallets.values_mut().next().unwrap();
            let result = super::super::history_replay::replay_wallet_history_blocking(
                wallet,
                &Default::default(),
            );
            if needs_evidence {
                assert!(matches!(
                    result,
                    Err(
                        super::super::history_replay::HistoryReplayError::MissingFinalityEvidence { .. }
                    )
                ));
            } else if !has_proof {
                result.unwrap();
                assert_eq!(
                    wallet.unused_asset_locks[&0]
                        .values()
                        .next()
                        .unwrap()
                        .status,
                    AssetLockStatus::Broadcast
                );
                assert!(wallet.wallet_info.instant_send_locks().is_empty());
            } else {
                let outcome = result.unwrap();
                assert!(!outcome.withheld_asset_lock_inputs.is_empty());
                assert!(
                    wallet.recorded_history.transactions.is_empty(),
                    "consumed history stays archival"
                );
                drop(loaded);
                let id = persister.wallet.compute_wallet_id();
                let manager = PlatformWalletManager::new(
                    Arc::new(dash_sdk::SdkBuilder::new_mock().build().unwrap()),
                    Arc::new(persister),
                    Arc::new(NoopTestEventHandler),
                );
                let error = manager.load_from_persistor().await.unwrap_err();
                assert!(format!("{error:?}").contains("AtomicPersistenceRequired"));
                assert!(manager.get_wallet(&id).await.is_none());
                assert!(manager.list_wallet_ids_blocking().is_empty());
            }
        }
    }

    #[tokio::test]
    async fn should_reject_legacy_load_when_history_requires_durable_repair() {
        let (ctx, funding) = TestWalletContext::new_random()
            .with_mempool_funding(100_000)
            .await;
        let id = ctx.wallet.compute_wallet_id();
        // An owned input naming an output the funding body lacks: no
        // transaction can carry that claim, so replay must remove it.
        let impossible = spend_to(OutPoint::new(funding.txid(), 7), 74_000);
        let owned = key_wallet::managed_account::transaction_record::InputDetail {
            index: 0,
            value: funding.output[0].value,
            address: dashcore::Address::from_script(
                &funding.output[0].script_pubkey,
                Network::Testnet,
            )
            .unwrap(),
        };
        let stored = |transaction: Transaction, owned_inputs| StoredTransaction {
            txid: transaction.txid(),
            transaction,
            context: TransactionContext::Mempool,
            stored_net_amount: None,
            stored_direction: None,
            owned_inputs,
        };
        let persister = RecordedHistoryPersister {
            wallet: ctx.wallet,
            managed: ctx.managed_wallet,
            history: RecordedHistory {
                transactions: vec![stored(funding, Vec::new()), stored(impossible, vec![owned])],
                ..Default::default()
            },
            asset_locks: BTreeMap::new(),
        };
        let manager = PlatformWalletManager::new(
            Arc::new(dash_sdk::SdkBuilder::new_mock().build().unwrap()),
            Arc::new(persister),
            Arc::new(NoopTestEventHandler),
        );
        let error = manager
            .load_from_persistor()
            .await
            .expect_err("a legacy backend cannot commit replay repair");
        assert!(
            format!("{error:?}").contains("AtomicPersistenceRequired"),
            "{error:?}"
        );
        assert!(manager.get_wallet(&id).await.is_none());
        assert!(manager.list_wallet_ids_blocking().is_empty());
    }

    #[tokio::test]
    async fn should_keep_additional_unproven_outgoing_history_pending_for_resend() {
        let (ctx, funding) = TestWalletContext::new_random()
            .with_mempool_funding(100_000)
            .await;
        // Unsigned and without finality evidence: replay cannot prove it,
        // so it restores as a pending spend rather than being dropped.
        let unproven = spend_to(OutPoint::new(funding.txid(), 0), 74_000);
        let persister = PendingSendPersister {
            wallet: ctx.wallet,
            managed: ctx.managed_wallet,
            pending: vec![unproven.clone()],
        };
        let mut loaded = persister.load().unwrap();
        let wallet = loaded.wallets.values_mut().next().unwrap();
        let outcome =
            super::super::history_replay::replay_wallet_history(wallet, &Default::default())
                .await
                .unwrap();
        assert!(outcome.authorization.rejected.is_empty());
        assert_eq!(wallet.unconfirmed_outgoing_txs, vec![unproven.clone()]);
        let effects = outcome
            .storage_effects(&wallet.recorded_history.transactions, &[])
            .unwrap();
        assert!(!effects.removed_records.contains(&unproven.txid()));
    }

    #[tokio::test]
    async fn should_require_matching_evidence_for_additional_outgoing_instant_lock() {
        let (ctx, funding) = TestWalletContext::new_random()
            .with_mempool_funding(100_000)
            .await;
        let spend = spend_to(OutPoint::new(funding.txid(), 0), 74_000);
        let (instant_lock, _) =
            crate::manager::history_replay::tests::checked_instant_lock(&spend).await;
        let persister = PendingSendPersister {
            wallet: ctx.wallet,
            managed: ctx.managed_wallet,
            pending: vec![spend.clone()],
        };
        let mut loaded = persister.load().unwrap();
        let wallet = loaded.wallets.values_mut().next().unwrap();
        wallet
            .recorded_history
            .instant_locks
            .insert(spend.txid(), instant_lock);
        let error = super::super::history_replay::replay_wallet_history_blocking(
            wallet,
            &Default::default(),
        )
        .unwrap_err();
        assert!(matches!(
            error,
            super::super::history_replay::HistoryReplayError::MissingFinalityEvidence { .. }
        ));
        assert_eq!(wallet.unconfirmed_outgoing_txs, vec![spend]);
    }

    /// The running SPV client verifies stored locks; one no held quorum
    /// signed is dropped with a warning and the transaction loads as pending.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn should_restore_as_pending_when_the_running_spv_client_cannot_verify_a_stored_lock() {
        let (ctx, funding) = TestWalletContext::new_random()
            .with_mempool_funding(100_000)
            .await;
        let wallet_id = ctx.wallet.compute_wallet_id();
        let (instant_lock, _) =
            crate::manager::history_replay::tests::checked_instant_lock(&funding).await;
        let history = RecordedHistory {
            transactions: vec![StoredTransaction {
                txid: funding.txid(),
                transaction: funding.clone(),
                context: TransactionContext::Mempool,
                stored_net_amount: None,
                stored_direction: None,
                owned_inputs: Vec::new(),
            }],
            instant_locks: BTreeMap::from([(funding.txid(), instant_lock)]),
            ..Default::default()
        };
        let manager = PlatformWalletManager::new(
            Arc::new(
                dash_sdk::SdkBuilder::new_mock()
                    .with_network(Network::Testnet)
                    .build()
                    .unwrap(),
            ),
            Arc::new(RecordedHistoryPersister {
                wallet: ctx.wallet,
                managed: ctx.managed_wallet,
                history,
                asset_locks: BTreeMap::new(),
            }),
            Arc::new(NoopTestEventHandler),
        );
        let storage = tempfile::TempDir::new().unwrap();
        manager
            .spv_manager
            .start(
                dash_spv::ClientConfig::testnet()
                    .with_storage_path(storage.path())
                    .with_restrict_to_configured_peers(true),
            )
            .await
            .unwrap();

        manager
            .load_from_persistor()
            .await
            .expect("an unverifiable stored lock with a running SPV client must load as pending");

        assert_eq!(manager.list_wallet_ids_blocking(), vec![wallet_id]);
        let wallet = manager.get_wallet(&wallet_id).await.unwrap();
        assert_eq!(wallet.balance().total(), 100_000);
        assert_eq!(wallet.balance().unconfirmed(), 100_000);
        assert_eq!(wallet.balance().confirmed(), 0);
        let wm = manager.wallet_manager.read().await;
        let core = &wm.get_wallet_info(&wallet_id).unwrap().core_wallet;
        assert!(core.instant_send_locks().is_empty());
        assert!(matches!(
            core.accounts.standard_bip44_accounts[&ChildIndex::ZERO].transactions()
                [&funding.txid()]
                .context,
            TransactionContext::Mempool
        ));
        assert!(core
            .utxos()
            .iter()
            .all(|coin| !coin.is_instantlocked && !coin.is_confirmed));
        drop(wm);
        manager.spv_manager.stop().await.unwrap();
    }

    /// Without a running SPV client, finality evidence cannot be computed at all,
    /// so load still fails with MissingFinalityEvidence and registers nothing.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn should_fail_load_with_missing_finality_evidence_without_a_started_spv_client() {
        let (ctx, funding) = TestWalletContext::new_random()
            .with_mempool_funding(100_000)
            .await;
        let wallet_id = ctx.wallet.compute_wallet_id();
        let (instant_lock, _) =
            crate::manager::history_replay::tests::checked_instant_lock(&funding).await;
        let history = RecordedHistory {
            transactions: vec![StoredTransaction {
                txid: funding.txid(),
                transaction: funding.clone(),
                context: TransactionContext::Mempool,
                stored_net_amount: None,
                stored_direction: None,
                owned_inputs: Vec::new(),
            }],
            instant_locks: BTreeMap::from([(funding.txid(), instant_lock)]),
            ..Default::default()
        };
        let manager = PlatformWalletManager::new(
            Arc::new(
                dash_sdk::SdkBuilder::new_mock()
                    .with_network(Network::Testnet)
                    .build()
                    .unwrap(),
            ),
            Arc::new(RecordedHistoryPersister {
                wallet: ctx.wallet,
                managed: ctx.managed_wallet,
                history,
                asset_locks: BTreeMap::new(),
            }),
            Arc::new(NoopTestEventHandler),
        );

        let error = manager
            .load_from_persistor()
            .await
            .expect_err("without a started SPV client, stored locks must fail the load");

        assert!(
            format!("{error:?}").contains("MissingFinalityEvidence"),
            "{error:?}"
        );
        assert!(manager.list_wallet_ids_blocking().is_empty());
        assert!(manager.get_wallet(&wallet_id).await.is_none());
    }

    // TODO(rust-dashcore#1640): re-enable with dash_spv::test_utils::masternode_list_engine(&client)?.write().await.install_test_instant_lock_cycle(cyclehash, quorums); enable dash-spv/test-utils only under [dev-dependencies]
    // The fixture's cyclehash must be a header-chain block at a DKG cycle start (genesis works).
    #[cfg(any())] // needs a quorum-signed InstantLock the SPV runtime verifies
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn should_fail_load_without_proof_then_allow_an_explicit_verified_retry() {
        use dash_spv::test_utils::InstantLockFixture;

        let (ctx, funding) = TestWalletContext::new_random()
            .with_mempool_funding(100_000)
            .await;
        let wallet_id = ctx.wallet.compute_wallet_id();
        let fixture = InstantLockFixture::new(Network::Testnet, &funding).unwrap();
        let history = RecordedHistory {
            required_instant_locks: Default::default(),
            owned_prevouts: Default::default(),
            transactions: vec![StoredTransaction {
                txid: funding.txid(),
                transaction: funding.clone(),
                context: TransactionContext::Mempool,
                stored_net_amount: None,
                stored_direction: None,
                owned_inputs: Vec::new(),
            }],
            instant_locks: BTreeMap::from([(funding.txid(), fixture.instant_lock().clone())]),
        };
        let manager = PlatformWalletManager::new(
            Arc::new(
                dash_sdk::SdkBuilder::new_mock()
                    .with_network(Network::Testnet)
                    .build()
                    .unwrap(),
            ),
            Arc::new(RecordedHistoryPersister {
                wallet: ctx.wallet,
                managed: ctx.managed_wallet,
                history,
                asset_locks: BTreeMap::new(),
            }),
            Arc::new(NoopTestEventHandler),
        );
        assert!(
            manager.load_from_persistor().await.is_err(),
            "missing proof must fail the load"
        );
        assert!(manager.list_wallet_ids_blocking().is_empty());
        assert!(manager.get_wallet(&wallet_id).await.is_none());
        assert!(manager
            .wallet_manager
            .read()
            .await
            .get_wallet(&wallet_id)
            .is_none());
        let storage = tempfile::TempDir::new().unwrap();
        let offline = dash_spv::ClientConfig::testnet()
            .with_storage_path(storage.path())
            .with_restrict_to_configured_peers(true);
        assert!(offline.peers.is_empty() && offline.restrict_to_configured_peers);
        assert!(manager
            .spv_manager
            .start_and_spawn(offline, || true)
            .await
            .unwrap());
        assert!(manager.spv_manager.is_started());
        let watched_before = manager
            .wallet_manager
            .read()
            .await
            .monitored_addresses()
            .len();
        manager.spv_manager.install_history_fixture(&fixture).await;
        manager.load_from_persistor().await.unwrap();
        let visible = manager.get_wallet(&wallet_id).await.unwrap();
        assert_eq!(visible.balance().total(), 100_000);
        assert!(visible.core().is_current_generation().await);
        assert!(
            manager
                .wallet_manager
                .read()
                .await
                .monitored_addresses()
                .len()
                > watched_before,
            "successful explicit retry must register scripts with the running SPV client"
        );
        assert_eq!(manager.list_wallet_ids_blocking(), vec![wallet_id]);
        assert!(Arc::ptr_eq(
            &visible,
            &manager.get_wallet(&wallet_id).await.unwrap()
        ));
        assert!(manager
            .wallet_manager
            .read()
            .await
            .get_wallet(&wallet_id)
            .is_some());
        assert!(manager.shutdown().await.all_clean());
    }

    fn authorize(
        wallet: &key_wallet::Wallet,
        info: &key_wallet::wallet::ManagedWalletInfo,
        address: &dashcore::Address,
        mut tx: dashcore::Transaction,
    ) -> dashcore::Transaction {
        use dashcore::script::{Builder, PushBytesBuf};
        use dashcore::sighash::SighashCache;
        use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
        let path = info
            .accounts
            .all_funding_accounts()
            .into_iter()
            .find_map(|account| account.address_derivation_path(address))
            .unwrap();
        let key = wallet.derive_private_key(&path).unwrap();
        for index in 0..tx.input.len() {
            let hash = SighashCache::new(&tx)
                .legacy_signature_hash(index, &address.script_pubkey(), 1)
                .unwrap();
            let mut sig = key.sign(&hash.to_byte_array()).with_der(|der| der.to_vec());
            sig.push(1);
            tx.input[index].script_sig = Builder::new()
                .push_slice(PushBytesBuf::try_from(sig).unwrap())
                .push_slice(key.public_key().to_compressed())
                .into_script();
        }
        tx
    }

    /// `load_from_persistor` replays the stored history the persister hands
    /// back, whatever the persister: a stored spend of the only coin must
    /// leave nothing spendable even though the persisted UTXO set still
    /// lists that coin (an unconfirmed spend never flips `isSpent`).
    #[tokio::test]
    async fn load_replays_the_recorded_history_of_any_persister() {
        let (ctx, funding) = TestWalletContext::new_random()
            .with_mempool_funding(100_000)
            .await;
        let wallet_id = ctx.wallet.compute_wallet_id();
        let funded_outpoint = dashcore::OutPoint {
            txid: funding.txid(),
            vout: 0,
        };
        let address = &ctx.managed_wallet.accounts.standard_bip44_accounts[&ChildIndex::ZERO].utxos
            [&funded_outpoint]
            .address;
        let spend = authorize(
            &ctx.wallet,
            &ctx.managed_wallet,
            address,
            spend_to(funded_outpoint, 74_000),
        );

        // The persisted projection: the coin as an unspent row, no history.
        let mut projection = ManagedWalletInfo::from_wallet(&ctx.wallet, 0);
        let coin = ctx.managed_wallet.accounts.standard_bip44_accounts[&ChildIndex::ZERO].utxos
            [&funded_outpoint]
            .clone();
        projection
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .expect("bip44 account")
            .utxos
            .insert(funded_outpoint, coin);
        projection.update_balance();
        assert_eq!(projection.balance.total(), 100_000);

        let stored = |transaction: dashcore::Transaction| StoredTransaction {
            txid: transaction.txid(),
            transaction,
            context: TransactionContext::Mempool,
            stored_net_amount: None,
            stored_direction: None,
            owned_inputs: Vec::new(),
        };
        let manager = make_history_manager(RecordedHistoryPersister {
            wallet: ctx.wallet,
            managed: projection,
            history: RecordedHistory {
                required_instant_locks: Default::default(),
                owned_prevouts: Default::default(),
                transactions: vec![stored(spend), stored(funding)],
                instant_locks: BTreeMap::new(),
            },
            asset_locks: BTreeMap::new(),
        });

        manager
            .load_from_persistor()
            .await
            .expect("the wallet must load");

        let wallet = manager
            .get_wallet(&wallet_id)
            .await
            .expect("the loaded wallet must be registered");
        let balance = wallet.balance();
        let total = balance.confirmed() + balance.unconfirmed();
        assert_eq!(
            total, 0,
            "the replayed stored spend consumes the only coin; {} duffs left \
             means the history was not replayed",
            total
        );
    }

    /// A stored confirmed spend of a pending asset lock's input must reach
    /// the double-spend screen's memory although the replayed wallet history
    /// no longer shows it. With the funding recorded, the restored chain lock
    /// buries the spender and finalization evicts its record (unless
    /// `keep-finalized-transactions` is on); without it, the spender is not
    /// attributable and never gets a record at all.
    #[tokio::test]
    async fn should_remember_stored_spender_of_pending_asset_lock_input_on_load() {
        use key_wallet::transaction_checking::BlockInfo;

        for funding_recorded in [true, false] {
            let (ctx, funding) = TestWalletContext::new_random()
                .with_mempool_funding(100_000)
                .await;
            let wallet_id = ctx.wallet.compute_wallet_id();
            let contested = dashcore::OutPoint {
                txid: funding.txid(),
                vout: 0,
            };
            let asset_lock = spend_to(contested, 74_000);
            let spender = spend_to(contested, 73_000);
            let out_point = dashcore::OutPoint {
                txid: asset_lock.txid(),
                vout: 0,
            };

            let in_block = |height| {
                TransactionContext::InBlock(BlockInfo::new(
                    height,
                    dashcore::BlockHash::from_byte_array([height as u8; 32]),
                    height,
                ))
            };
            let stored = |transaction: dashcore::Transaction, context| StoredTransaction {
                txid: transaction.txid(),
                transaction,
                context,
                stored_net_amount: None,
                stored_direction: None,
                owned_inputs: Vec::new(),
            };
            let mut transactions = vec![stored(spender.clone(), in_block(100))];
            if funding_recorded {
                transactions.push(stored(funding, in_block(90)));
            }
            // The persisted projection: the coin is spent, the chain lock is
            // past the spender's block.
            let mut projection = ManagedWalletInfo::from_wallet(&ctx.wallet, 0);
            projection.metadata.last_applied_chain_lock =
                Some(dashcore::ephemerealdata::chain_lock::ChainLock {
                    block_height: 150,
                    block_hash: dashcore::BlockHash::from_byte_array([150; 32]),
                    signature: [0; 96].into(),
                });
            let manager = make_history_manager(RecordedHistoryPersister {
                wallet: ctx.wallet,
                managed: projection,
                history: RecordedHistory {
                    required_instant_locks: Default::default(),
                    owned_prevouts: Default::default(),
                    transactions,
                    instant_locks: BTreeMap::new(),
                },
                asset_locks: [(
                    out_point,
                    TrackedAssetLock {
                        operation_id: None,
                        shielded_recipient: None,
                        out_point,
                        transaction: asset_lock,
                        account_index: 0,
                        funding_type: AssetLockFundingType::IdentityRegistration,
                        identity_index: 0,
                        amount: 74_000,
                        status: AssetLockStatus::Broadcast,
                        proof: None,
                    },
                )]
                .into_iter()
                .collect(),
            });

            manager
                .load_from_persistor()
                .await
                .expect("the wallet must load");

            let wm = manager.wallet_manager.read().await;
            let info = wm
                .get_wallet_info(&wallet_id)
                .expect("the loaded wallet must be registered");
            let remembered = info
                .observed_input_conflicts
                .lock()
                .expect("conflict memory")
                .get(&contested)
                .copied();
            assert_eq!(
                remembered,
                Some(ObservedInputConflict {
                    spender: spender.txid(),
                    height: 100,
                }),
                "funding_recorded={funding_recorded}: the stored confirmed spender must be \
                 remembered after the load replay"
            );
        }
    }

    /// A host drops the inputs of an asset lock from the projection once the
    /// lock is InstantSend-locked or beyond, while the funding's own record
    /// can still read as unconfirmed and, paying nothing to the wallet,
    /// guards nothing. Such an input is consumed for good and must not be
    /// credited when the transaction that created it is delivered again. A
    /// lock that is only built or broadcast claims nothing, and a funding
    /// with change keeps its change.
    // TODO(rust-dashcore#1640): re-enable with dash_spv::test_utils::masternode_list_engine(&client)?.write().await.install_test_instant_lock_cycle(cyclehash, quorums); enable dash-spv/test-utils only under [dev-dependencies]
    // The fixture's cyclehash must be a header-chain block at a DKG cycle start (genesis works).
    #[cfg(any())] // needs a quorum-signed InstantLock the SPV runtime verifies
    #[tokio::test]
    async fn should_not_credit_inputs_of_a_final_asset_lock_again() {
        use dashcore::blockdata::transaction::special_transaction::asset_lock::AssetLockPayload;
        use dashcore::blockdata::transaction::special_transaction::TransactionPayload;
        use key_wallet::transaction_checking::wallet_checker::WalletTransactionChecker;
        use key_wallet::transaction_checking::BlockInfo;
        use key_wallet::Utxo;

        let in_block = |height| {
            TransactionContext::InBlock(BlockInfo::new(
                height,
                dashcore::BlockHash::from_byte_array([height as u8; 32]),
                height,
            ))
        };
        for (status, with_change, consumed) in [
            (AssetLockStatus::Built, false, false),
            (AssetLockStatus::Broadcast, false, false),
            (AssetLockStatus::InstantSendLocked, false, true),
            (AssetLockStatus::ChainLocked, false, true),
            (AssetLockStatus::Consumed, false, true),
            (AssetLockStatus::RecoveredFromChain, false, true),
            (AssetLockStatus::InstantSendLocked, true, true),
        ] {
            let case = format!("{status:?}, change: {with_change}");
            let (ctx, funding) = TestWalletContext::new_random()
                .with_mempool_funding(100_000)
                .await;
            let wallet_id = ctx.wallet.compute_wallet_id();
            let coin = dashcore::OutPoint {
                txid: funding.txid(),
                vout: 0,
            };
            // An asset-lock funding: the value is burnt into the payload.
            let mut asset_lock = dashcore::Transaction {
                version: 3,
                special_transaction_payload: Some(TransactionPayload::AssetLockPayloadType(
                    AssetLockPayload {
                        version: 1,
                        credit_outputs: spend_to(coin, 74_000).output,
                    },
                )),
                ..spend_to(coin, 74_000)
            };
            asset_lock.output[0].script_pubkey = dashcore::ScriptBuf::new_op_return(&[]);
            if with_change {
                asset_lock.output.push(dashcore::TxOut {
                    value: 20_000,
                    script_pubkey: ctx.receive_address.script_pubkey(),
                });
            }
            let change = dashcore::OutPoint {
                txid: asset_lock.txid(),
                vout: 1,
            };
            let mut projection = ManagedWalletInfo::from_wallet(&ctx.wallet, 0);
            if with_change {
                projection
                    .first_bip44_managed_account_mut()
                    .expect("bip44 account")
                    .utxos
                    .insert(
                        change,
                        Utxo::new(
                            change,
                            asset_lock.output[1].clone(),
                            ctx.receive_address.clone(),
                            0,
                            false,
                        ),
                    );
            }
            let out_point = dashcore::OutPoint {
                txid: asset_lock.txid(),
                vout: 0,
            };
            let fixture =
                dash_spv::test_utils::InstantLockFixture::new(Network::Testnet, &asset_lock)
                    .unwrap();
            let proof = (status == AssetLockStatus::InstantSendLocked).then(|| {
                dpp::prelude::AssetLockProof::Instant(
                    dpp::identity::state_transition::asset_lock_proof::instant::InstantAssetLockProof::new(
                        fixture.instant_lock().clone(), asset_lock.clone(), 0,
                    ),
                )
            });
            let mut wallet = ctx.wallet.clone();
            let manager = make_history_manager(RecordedHistoryPersister {
                wallet: ctx.wallet,
                managed: projection,
                history: RecordedHistory {
                    required_instant_locks: Default::default(),
                    owned_prevouts: Default::default(),
                    // The funding's row never left the mempool context.
                    transactions: vec![StoredTransaction {
                        txid: asset_lock.txid(),
                        transaction: asset_lock.clone(),
                        context: TransactionContext::Mempool,
                        stored_net_amount: None,
                        stored_direction: None,
                        owned_inputs: Vec::new(),
                    }],
                    instant_locks: BTreeMap::new(),
                },
                asset_locks: [(
                    out_point,
                    TrackedAssetLock {
                        operation_id: None,
                        shielded_recipient: None,
                        out_point,
                        transaction: asset_lock.clone(),
                        account_index: 0,
                        funding_type: AssetLockFundingType::IdentityRegistration,
                        identity_index: 0,
                        amount: 74_000,
                        status,
                        proof,
                    },
                )]
                .into_iter()
                .collect(),
            });
            let spv_storage = tempfile::TempDir::new().unwrap();
            manager
                .spv_manager
                .start(
                    dash_spv::ClientConfig::testnet()
                        .with_storage_path(spv_storage.path())
                        .with_restrict_to_configured_peers(true),
                )
                .await
                .unwrap();
            manager.spv_manager.install_history_fixture(&fixture).await;
            manager
                .load_from_persistor()
                .await
                .expect("the wallet must load");
            let mut core = manager
                .wallet_manager
                .read()
                .await
                .get_wallet_info(&wallet_id)
                .expect("the loaded wallet must be registered")
                .core_wallet
                .clone();
            let holds = |core: &ManagedWalletInfo, outpoint: dashcore::OutPoint| {
                core.utxos().iter().any(|utxo| utxo.outpoint == outpoint)
            };
            assert_eq!(holds(&core, change), with_change, "{case}");

            core.check_core_transaction(&funding, in_block(90), &mut wallet, true, true)
                .await;
            assert_eq!(
                holds(&core, coin),
                !consumed,
                "{case}: only a final lock keeps its input from being credited"
            );

            // The funding's own confirmation changes neither.
            core.check_core_transaction(&asset_lock, in_block(95), &mut wallet, true, true)
                .await;
            assert!(!holds(&core, coin), "{case}: the lock spends its input");
            assert_eq!(holds(&core, change), with_change, "{case}");
        }
    }

    /// What a tracked asset lock proves about its funding outranks the
    /// funding's stored context, and the replay's verdict outranks the lock's
    /// status. Each row restores a funding stored as unconfirmed, with change,
    /// against one competitor for its contested input:
    ///
    /// - an Instant proof makes the funding replay as InstantSend-locked: it
    ///   sweeps an unconfirmed competitor, stands beside a plain block, and
    ///   falls only to a chain-locked spend, after which its other input is
    ///   free again;
    /// - a chain-final lock proves a height and no block, so the funding is
    ///   kept out of the replay: its coins stay as stored whatever the
    ///   competitor, and its inputs stay claimed;
    /// - a chain-final lock whose funding a lock in the history settles
    ///   replays like any locked funding, while a lock filed under the
    ///   funding that names another transaction settles nothing and leaves
    ///   it out of the replay;
    /// - a chain-final lock keeps its funding out of the replay in every
    ///   form: a sibling credit output still at `Broadcast` has the host
    ///   attach the funding's record to the wallet, and that record sits the
    ///   replay out too and is back afterwards;
    /// - a lock that names another transaction settles nothing, and the
    ///   record replays as stored.
    // TODO(rust-dashcore#1640): re-enable with dash_spv::test_utils::masternode_list_engine(&client)?.write().await.install_test_instant_lock_cycle(cyclehash, quorums); enable dash-spv/test-utils only under [dev-dependencies]
    // The fixture's cyclehash must be a header-chain block at a DKG cycle start (genesis works).
    #[cfg(any())] // needs a quorum-signed InstantLock the SPV runtime verifies
    #[tokio::test]
    async fn should_settle_stored_conflicts_by_what_a_tracked_lock_proves() {
        use dashcore::blockdata::transaction::special_transaction::asset_lock::AssetLockPayload;
        use dashcore::blockdata::transaction::special_transaction::TransactionPayload;
        use dashcore::ephemerealdata::instant_lock::InstantLock;
        use dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;
        use dpp::identity::state_transition::asset_lock_proof::InstantAssetLockProof;
        use dpp::prelude::AssetLockProof;
        use key_wallet::account::{AccountType, StandardAccountType};
        use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
        use key_wallet::managed_account::transaction_record::{
            TransactionDirection, TransactionRecord,
        };
        use key_wallet::transaction_checking::wallet_checker::WalletTransactionChecker;
        use key_wallet::transaction_checking::{BlockInfo, TransactionType};
        use key_wallet::Utxo;

        #[derive(Debug, Clone, Copy)]
        enum Evidence {
            Instant,
            ChainFinal,
            ConsumedWithArchivedInstant,
            ChainFinalWithForeignHistoryLock,
            ChainFinalWithPendingSibling,
            InstantOfAnotherTransaction,
        }
        #[derive(Debug, Clone, Copy)]
        enum Competitor {
            Unconfirmed,
            PlainBlock,
            ChainLocked,
        }
        let in_block = |height| {
            TransactionContext::InBlock(BlockInfo::new(
                height,
                dashcore::BlockHash::from_byte_array([height as u8; 32]),
                height,
            ))
        };
        let mut failures = Vec::new();
        // (the funding's change stands, the competitor's change stands, the
        // funding's other input stays guarded)
        for (evidence, competing, expected) in [
            (
                Evidence::Instant,
                Competitor::Unconfirmed,
                (true, false, true),
            ),
            (
                Evidence::Instant,
                Competitor::PlainBlock,
                (true, true, true),
            ),
            (
                Evidence::Instant,
                Competitor::ChainLocked,
                (false, true, false),
            ),
            (
                Evidence::ChainFinal,
                Competitor::Unconfirmed,
                (true, true, true),
            ),
            (
                Evidence::ChainFinal,
                Competitor::PlainBlock,
                (true, true, true),
            ),
            (
                Evidence::ChainFinal,
                Competitor::ChainLocked,
                (true, true, true),
            ),
            (
                // Archival proof preserves the consumed hold but cannot settle a rival.
                Evidence::ConsumedWithArchivedInstant,
                Competitor::Unconfirmed,
                (true, true, true),
            ),
            (
                Evidence::ChainFinalWithForeignHistoryLock,
                Competitor::PlainBlock,
                (true, true, true),
            ),
            (
                Evidence::ChainFinalWithPendingSibling,
                Competitor::PlainBlock,
                (true, true, true),
            ),
            (
                Evidence::InstantOfAnotherTransaction,
                Competitor::PlainBlock,
                (false, true, false),
            ),
        ] {
            let (ctx, funding) = TestWalletContext::new_random()
                .with_mempool_funding(100_000)
                .await;
            let wallet_id = ctx.wallet.compute_wallet_id();
            let contested = dashcore::OutPoint {
                txid: funding.txid(),
                vout: 0,
            };
            let to_wallet = |value| dashcore::TxOut {
                value,
                script_pubkey: ctx.receive_address.script_pubkey(),
            };
            let mut other_funding = spend_to(
                dashcore::OutPoint {
                    txid: dashcore::Txid::from_byte_array([7; 32]),
                    vout: 0,
                },
                50_000,
            );
            other_funding.output[0] = to_wallet(50_000);
            let other = dashcore::OutPoint {
                txid: other_funding.txid(),
                vout: 0,
            };
            let mut asset_lock = dashcore::Transaction {
                version: 3,
                special_transaction_payload: Some(TransactionPayload::AssetLockPayloadType(
                    AssetLockPayload {
                        version: 1,
                        credit_outputs: spend_to(contested, 120_000).output,
                    },
                )),
                ..spend_to(contested, 120_000)
            };
            asset_lock.input.push(dashcore::TxIn {
                previous_output: other,
                ..asset_lock.input[0].clone()
            });
            asset_lock.output[0].script_pubkey = dashcore::ScriptBuf::new_op_return(&[]);
            let pending_sibling = matches!(evidence, Evidence::ChainFinalWithPendingSibling);
            if pending_sibling {
                // One funding transaction, two credit outputs.
                if let Some(TransactionPayload::AssetLockPayloadType(payload)) =
                    &mut asset_lock.special_transaction_payload
                {
                    payload.credit_outputs[0].value = 60_000;
                    let second = payload.credit_outputs[0].clone();
                    payload.credit_outputs.push(second);
                }
            }
            asset_lock.output.push(to_wallet(20_000));
            let mut competitor = spend_to(contested, 60_000);
            competitor.output.push(to_wallet(30_000));
            let change_of = |transaction: &dashcore::Transaction| dashcore::OutPoint {
                txid: transaction.txid(),
                vout: 1,
            };

            // The persisted projection: both inputs of the lock are gone,
            // both change coins are on file, the chain lock stands at 110.
            let mut projection = ManagedWalletInfo::from_wallet(&ctx.wallet, 0);
            projection.metadata.last_applied_chain_lock =
                Some(dashcore::ephemerealdata::chain_lock::ChainLock {
                    block_height: 110,
                    block_hash: dashcore::BlockHash::from_byte_array([110; 32]),
                    signature: [0; 96].into(),
                });
            for transaction in [&asset_lock, &competitor] {
                projection
                    .first_bip44_managed_account_mut()
                    .expect("bip44 account")
                    .utxos
                    .insert(
                        change_of(transaction),
                        Utxo::new(
                            change_of(transaction),
                            transaction.output[1].clone(),
                            ctx.receive_address.clone(),
                            0,
                            false,
                        ),
                    );
            }
            if pending_sibling {
                // What the host attaches for a lock still at `Broadcast`:
                // the funding's record, raw, in its stored context.
                let record = TransactionRecord::new(
                    asset_lock.clone(),
                    AccountType::Standard {
                        index: 0,
                        standard_account_type: StandardAccountType::BIP44Account,
                    },
                    TransactionContext::Mempool,
                    TransactionType::Standard,
                    TransactionDirection::Outgoing,
                    Vec::new(),
                    Vec::new(),
                    0,
                );
                projection
                    .first_bip44_managed_account_mut()
                    .expect("bip44 account")
                    .transactions_mut()
                    .insert(asset_lock.txid(), record);
            }
            let stored = |transaction: &dashcore::Transaction, context| StoredTransaction {
                txid: transaction.txid(),
                transaction: transaction.clone(),
                context,
                stored_net_amount: None,
                stored_direction: None,
                owned_inputs: Vec::new(),
            };
            let out_point = dashcore::OutPoint {
                txid: asset_lock.txid(),
                vout: 0,
            };
            // A lock filed under the funding that names another transaction.
            let history_locks = match evidence {
                Evidence::ChainFinalWithForeignHistoryLock => BTreeMap::from([(
                    asset_lock.txid(),
                    InstantLock {
                        txid: competitor.txid(),
                        ..Default::default()
                    },
                )]),
                _ => BTreeMap::new(),
            };
            let fixture =
                dash_spv::test_utils::InstantLockFixture::new(Network::Testnet, &asset_lock)
                    .unwrap();
            let instant = |txid| {
                let mut lock = fixture.instant_lock().clone();
                lock.txid = txid;
                AssetLockProof::Instant(InstantAssetLockProof::new(lock, asset_lock.clone(), 0))
            };
            let (status, proof) = match evidence {
                Evidence::Instant => (
                    AssetLockStatus::InstantSendLocked,
                    instant(asset_lock.txid()),
                ),
                Evidence::ChainFinal
                | Evidence::ChainFinalWithForeignHistoryLock
                | Evidence::ChainFinalWithPendingSibling => (
                    AssetLockStatus::ChainLocked,
                    AssetLockProof::Chain(ChainAssetLockProof {
                        core_chain_locked_height: 105,
                        out_point,
                    }),
                ),
                Evidence::ConsumedWithArchivedInstant => {
                    (AssetLockStatus::Consumed, instant(asset_lock.txid()))
                }
                Evidence::InstantOfAnotherTransaction => (
                    AssetLockStatus::InstantSendLocked,
                    instant(competitor.txid()),
                ),
            };
            let competitor_context = match competing {
                Competitor::Unconfirmed => TransactionContext::Mempool,
                Competitor::PlainBlock => in_block(120),
                Competitor::ChainLocked => match in_block(100) {
                    TransactionContext::InBlock(block) => {
                        TransactionContext::InChainLockedBlock(block)
                    }
                    _ => unreachable!(),
                },
            };
            let mut wallet = ctx.wallet.clone();
            let manager = make_history_manager(RecordedHistoryPersister {
                wallet: ctx.wallet,
                managed: projection,
                history: RecordedHistory {
                    required_instant_locks: Default::default(),
                    owned_prevouts: Default::default(),
                    transactions: vec![
                        stored(&asset_lock, TransactionContext::Mempool),
                        stored(&competitor, competitor_context),
                    ],
                    instant_locks: history_locks,
                },
                asset_locks: {
                    let lock = TrackedAssetLock {
                        operation_id: None,
                        shielded_recipient: None,
                        out_point,
                        transaction: asset_lock.clone(),
                        account_index: 0,
                        funding_type: AssetLockFundingType::IdentityRegistration,
                        identity_index: 0,
                        amount: 120_000,
                        status,
                        proof: Some(proof),
                    };
                    // The sibling credit output, still waiting for its proof.
                    let sibling = TrackedAssetLock {
                        out_point: dashcore::OutPoint {
                            txid: out_point.txid,
                            vout: 1,
                        },
                        status: AssetLockStatus::Broadcast,
                        proof: None,
                        ..lock.clone()
                    };
                    [lock]
                        .into_iter()
                        .chain(pending_sibling.then_some(sibling))
                        .map(|lock| (lock.out_point, lock))
                        .collect()
                },
            });
            let spv_storage = tempfile::TempDir::new().unwrap();
            manager
                .spv_manager
                .start(
                    dash_spv::ClientConfig::testnet()
                        .with_storage_path(spv_storage.path())
                        .with_restrict_to_configured_peers(true),
                )
                .await
                .unwrap();
            manager.spv_manager.install_history_fixture(&fixture).await;
            let loaded = manager.load_from_persistor().await;
            if matches!(evidence, Evidence::InstantOfAnotherTransaction)
                && !matches!(competing, Competitor::ChainLocked)
            {
                assert!(
                    loaded.is_err(),
                    "mismatched required proof cannot authorize load"
                );
                assert!(manager.list_wallet_ids_blocking().is_empty());
                continue;
            }
            loaded.expect("the wallet must load");

            let mut core = manager
                .wallet_manager
                .read()
                .await
                .get_wallet_info(&wallet_id)
                .expect("the loaded wallet must be registered")
                .core_wallet
                .clone();
            let holds = |core: &ManagedWalletInfo, outpoint: dashcore::OutPoint| {
                core.utxos().iter().any(|utxo| utxo.outpoint == outpoint)
            };
            let changes = (
                holds(&core, change_of(&asset_lock)),
                holds(&core, change_of(&competitor)),
            );
            core.check_core_transaction(&other_funding, in_block(91), &mut wallet, true, true)
                .await;
            let outcome = (changes.0, changes.1, !holds(&core, other));
            let record_kept = core
                .first_bip44_managed_account()
                .expect("bip44 account")
                .transactions()
                .contains_key(&asset_lock.txid());
            if pending_sibling && !record_kept {
                failures.push(format!(
                    "{evidence:?} against {competing:?}: the funding's attached record is gone"
                ));
            }
            if outcome != expected {
                failures.push(format!(
                    "{evidence:?} against {competing:?}: {outcome:?}, expected {expected:?}"
                ));
            }
        }
        assert!(failures.is_empty(), "{failures:#?}");
    }

    /// Only a ChainLock overrules an InstantSend lock. When a stored
    /// chain-locked spend defeats a tracked lock's funding, the funding's
    /// other inputs are unspent again: the load must not claim them for a
    /// transaction that no longer stands.
    // TODO(rust-dashcore#1640): re-enable with dash_spv::test_utils::masternode_list_engine(&client)?.write().await.install_test_instant_lock_cycle(cyclehash, quorums); enable dash-spv/test-utils only under [dev-dependencies]
    // The fixture's cyclehash must be a header-chain block at a DKG cycle start (genesis works).
    #[cfg(any())] // needs a quorum-signed InstantLock the SPV runtime verifies
    #[tokio::test]
    async fn should_not_claim_inputs_of_a_tracked_funding_the_replay_defeated() {
        use dpp::identity::state_transition::asset_lock_proof::InstantAssetLockProof;
        use dpp::prelude::AssetLockProof;
        use key_wallet::transaction_checking::wallet_checker::WalletTransactionChecker;
        use key_wallet::transaction_checking::BlockInfo;

        let in_block = |height| {
            TransactionContext::InBlock(BlockInfo::new(
                height,
                dashcore::BlockHash::from_byte_array([height as u8; 32]),
                height,
            ))
        };
        let (ctx, funding) = TestWalletContext::new_random()
            .with_mempool_funding(100_000)
            .await;
        let wallet_id = ctx.wallet.compute_wallet_id();
        let contested = dashcore::OutPoint {
            txid: funding.txid(),
            vout: 0,
        };
        let mut other_funding = spend_to(
            dashcore::OutPoint {
                txid: dashcore::Txid::from_byte_array([7; 32]),
                vout: 0,
            },
            50_000,
        );
        other_funding.output[0].script_pubkey = ctx.receive_address.script_pubkey();
        let other = dashcore::OutPoint {
            txid: other_funding.txid(),
            vout: 0,
        };
        let mut asset_lock = spend_to(contested, 120_000);
        asset_lock.input.push(dashcore::TxIn {
            previous_output: other,
            ..asset_lock.input[0].clone()
        });
        let winner = spend_to(contested, 60_000);
        let stored = |transaction: &dashcore::Transaction, context| StoredTransaction {
            txid: transaction.txid(),
            transaction: transaction.clone(),
            context,
            stored_net_amount: None,
            stored_direction: None,
            owned_inputs: Vec::new(),
        };
        // The persisted projection: the winner's block is chain-locked, and
        // the host withholds both inputs of the lock.
        let mut projection = ManagedWalletInfo::from_wallet(&ctx.wallet, 0);
        projection.metadata.last_applied_chain_lock =
            Some(dashcore::ephemerealdata::chain_lock::ChainLock {
                block_height: 150,
                block_hash: dashcore::BlockHash::from_byte_array([150; 32]),
                signature: [0; 96].into(),
            });
        let out_point = dashcore::OutPoint {
            txid: asset_lock.txid(),
            vout: 0,
        };
        let fixture =
            dash_spv::test_utils::InstantLockFixture::new(Network::Testnet, &asset_lock).unwrap();
        let instant_lock = fixture.instant_lock().clone();
        let mut wallet = ctx.wallet.clone();
        let manager = make_history_manager(RecordedHistoryPersister {
            wallet: ctx.wallet,
            managed: projection,
            history: RecordedHistory {
                required_instant_locks: Default::default(),
                owned_prevouts: Default::default(),
                transactions: vec![
                    stored(&asset_lock, TransactionContext::Mempool),
                    stored(
                        &winner,
                        match in_block(100) {
                            TransactionContext::InBlock(block) => {
                                TransactionContext::InChainLockedBlock(block)
                            }
                            _ => unreachable!(),
                        },
                    ),
                ],
                instant_locks: BTreeMap::new(),
            },
            asset_locks: [(
                out_point,
                TrackedAssetLock {
                    operation_id: None,
                    shielded_recipient: None,
                    out_point,
                    transaction: asset_lock.clone(),
                    account_index: 0,
                    funding_type: AssetLockFundingType::IdentityRegistration,
                    identity_index: 0,
                    amount: 120_000,
                    status: AssetLockStatus::InstantSendLocked,
                    proof: Some(AssetLockProof::Instant(InstantAssetLockProof::new(
                        instant_lock,
                        asset_lock.clone(),
                        0,
                    ))),
                },
            )]
            .into_iter()
            .collect(),
        });
        let spv_storage = tempfile::TempDir::new().unwrap();
        manager
            .spv_manager
            .start(
                dash_spv::ClientConfig::testnet()
                    .with_storage_path(spv_storage.path())
                    .with_restrict_to_configured_peers(true),
            )
            .await
            .unwrap();
        manager.spv_manager.install_history_fixture(&fixture).await;
        manager
            .load_from_persistor()
            .await
            .expect("the wallet must load");
        let mut core = manager
            .wallet_manager
            .read()
            .await
            .get_wallet_info(&wallet_id)
            .expect("the loaded wallet must be registered")
            .core_wallet
            .clone();

        for (transaction, height) in [(&funding, 90), (&other_funding, 91)] {
            core.check_core_transaction(transaction, in_block(height), &mut wallet, true, true)
                .await;
        }

        let holds = |outpoint| core.utxos().iter().any(|utxo| utxo.outpoint == outpoint);
        assert!(!holds(contested), "the winner spent the contested coin");
        assert!(
            holds(other),
            "the coin only the defeated funding spent is unspent again"
        );
    }

    /// A funding left out of the replay for unsafe amounts was not defeated:
    /// nothing proves its inputs free, so a final lock still claims them.
    // TODO(rust-dashcore#1640): re-enable with dash_spv::test_utils::masternode_list_engine(&client)?.write().await.install_test_instant_lock_cycle(cyclehash, quorums); enable dash-spv/test-utils only under [dev-dependencies]
    // The fixture's cyclehash must be a header-chain block at a DKG cycle start (genesis works).
    #[cfg(any())] // needs a quorum-signed InstantLock the SPV runtime verifies
    #[tokio::test]
    async fn should_keep_the_claim_of_a_final_lock_whose_funding_was_only_left_out() {
        use key_wallet::transaction_checking::wallet_checker::WalletTransactionChecker;
        use key_wallet::transaction_checking::BlockInfo;

        let (ctx, funding) = TestWalletContext::new_random()
            .with_mempool_funding(100_000)
            .await;
        let wallet_id = ctx.wallet.compute_wallet_id();
        let coin = dashcore::OutPoint {
            txid: funding.txid(),
            vout: 0,
        };
        let asset_lock = spend_to(coin, 1 << 63);
        let out_point = dashcore::OutPoint {
            txid: asset_lock.txid(),
            vout: 0,
        };
        let fixture =
            dash_spv::test_utils::InstantLockFixture::new(Network::Testnet, &asset_lock).unwrap();
        let proof = dpp::prelude::AssetLockProof::Instant(
            dpp::identity::state_transition::asset_lock_proof::instant::InstantAssetLockProof::new(
                fixture.instant_lock().clone(),
                asset_lock.clone(),
                0,
            ),
        );
        let mut wallet = ctx.wallet.clone();
        let manager = make_history_manager(RecordedHistoryPersister {
            managed: ManagedWalletInfo::from_wallet(&ctx.wallet, 0),
            wallet: ctx.wallet,
            history: RecordedHistory {
                required_instant_locks: Default::default(),
                owned_prevouts: Default::default(),
                transactions: vec![StoredTransaction {
                    txid: asset_lock.txid(),
                    transaction: asset_lock.clone(),
                    context: TransactionContext::Mempool,
                    stored_net_amount: None,
                    stored_direction: None,
                    owned_inputs: Vec::new(),
                }],
                instant_locks: BTreeMap::new(),
            },
            asset_locks: [(
                out_point,
                TrackedAssetLock {
                    operation_id: None,
                    shielded_recipient: None,
                    out_point,
                    transaction: asset_lock,
                    account_index: 0,
                    funding_type: AssetLockFundingType::IdentityRegistration,
                    identity_index: 0,
                    amount: 74_000,
                    status: AssetLockStatus::InstantSendLocked,
                    proof: Some(proof),
                },
            )]
            .into_iter()
            .collect(),
        });
        let spv_storage = tempfile::TempDir::new().unwrap();
        manager
            .spv_manager
            .start(
                dash_spv::ClientConfig::testnet()
                    .with_storage_path(spv_storage.path())
                    .with_restrict_to_configured_peers(true),
            )
            .await
            .unwrap();
        manager.spv_manager.install_history_fixture(&fixture).await;
        manager
            .load_from_persistor()
            .await
            .expect("the wallet must load");
        let mut core = manager
            .wallet_manager
            .read()
            .await
            .get_wallet_info(&wallet_id)
            .expect("the loaded wallet must be registered")
            .core_wallet
            .clone();

        let block = BlockInfo::new(90, dashcore::BlockHash::from_byte_array([90; 32]), 90);
        core.check_core_transaction(
            &funding,
            TransactionContext::InBlock(block),
            &mut wallet,
            true,
            true,
        )
        .await;

        assert!(
            !core.utxos().iter().any(|utxo| utxo.outpoint == coin),
            "the lock's input stays claimed"
        );
    }

    /// A stored record whose amounts overflow the checker's signed arithmetic
    /// must not stop the wallet from loading: it is left out, and the coin it
    /// spends stays reserved.
    #[tokio::test]
    async fn should_load_wallet_whose_stored_history_holds_unsafe_amounts() {
        let (ctx, funding) = TestWalletContext::new_random()
            .with_mempool_funding(100_000)
            .await;
        let wallet_id = ctx.wallet.compute_wallet_id();
        let funded_outpoint = dashcore::OutPoint {
            txid: funding.txid(),
            vout: 0,
        };
        let coin = ctx.managed_wallet.accounts.standard_bip44_accounts[&ChildIndex::ZERO].utxos
            [&funded_outpoint]
            .clone();
        let mut unsafe_spend = spend_to(funded_outpoint, 1 << 63);
        unsafe_spend.output[0].script_pubkey = coin.txout.script_pubkey.clone();

        let unsafe_spend = authorize(
            &ctx.wallet,
            &ctx.managed_wallet,
            &coin.address,
            unsafe_spend,
        );

        let mut projection = ManagedWalletInfo::from_wallet(&ctx.wallet, 0);
        projection
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .expect("bip44 account")
            .utxos
            .insert(funded_outpoint, coin);
        projection.update_balance();
        let stored = |transaction: dashcore::Transaction| StoredTransaction {
            txid: transaction.txid(),
            transaction,
            context: TransactionContext::Mempool,
            stored_net_amount: None,
            stored_direction: None,
            owned_inputs: Vec::new(),
        };
        let manager = make_history_manager(RecordedHistoryPersister {
            wallet: ctx.wallet,
            managed: projection,
            history: RecordedHistory {
                required_instant_locks: Default::default(),
                owned_prevouts: Default::default(),
                transactions: vec![stored(unsafe_spend), stored(funding)],
                instant_locks: BTreeMap::new(),
            },
            asset_locks: BTreeMap::new(),
        });

        manager
            .load_from_persistor()
            .await
            .expect("the wallet must load");

        let wallet = manager
            .get_wallet(&wallet_id)
            .await
            .expect("the loaded wallet must be registered");
        let balance = wallet.balance();
        assert_eq!(
            balance.confirmed() + balance.unconfirmed(),
            0,
            "the coin the unsafe record spends must stay reserved"
        );
    }

    #[tokio::test]
    async fn should_load_legacy_status_only_history_and_recompute_rescan_after_restart() {
        use crate::manager::history_replay::tests::confirmed_spend_fixture;
        use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
        use key_wallet::transaction_checking::WalletTransactionChecker;

        let (wallet, mut managed, funding, mut records, spent) = confirmed_spend_fixture().await;
        managed.metadata.birth_height = 80;
        managed.update_synced_height(500);
        let spend = records[1].transaction.clone();
        let mined = records[1].context.clone();
        records[1].context = TransactionContext::Mempool;
        // V4 -> V5 adds an empty lock table; the host restores only the IS status.
        let mut history = RecordedHistory {
            required_instant_locks: [spend.txid()].into(),
            transactions: records.into_iter().map(StoredTransaction::from).collect(),
            ..Default::default()
        };
        for row in &mut history.transactions {
            row.owned_inputs.clear(); // The host restore ABI carries no input details.
        }
        let id = wallet.compute_wallet_id();
        for _restart in 0..2 {
            let manager = make_history_manager(RecordedHistoryPersister {
                wallet: wallet.clone(),
                managed: managed.clone(),
                history: history.clone(),
                asset_locks: BTreeMap::new(),
            });
            manager.load_from_persistor().await.unwrap();
            let wm = manager.wallet_manager.read().await;
            let mut core = wm.get_wallet_info(&id).unwrap().core_wallet.clone();
            assert!(core.synced_height() <= 79);
            assert!(matches!(
                core.accounts.standard_bip44_accounts[&ChildIndex::ZERO].transactions()
                    [&spend.txid()]
                    .context,
                TransactionContext::Mempool
            ));
            assert!(!core.instant_send_locks().contains(&spend.txid()));
            assert!(!core.utxos().iter().any(|coin| coin.outpoint == spent));
            drop(wm);
            // A filter rescan redelivers the funding before its spending block.
            core.check_core_transaction(
                &funding,
                history.transactions[0].context.clone(),
                &mut wallet.clone(),
                true,
                true,
            )
            .await;
            assert!(!core.utxos().iter().any(|coin| coin.outpoint == spent));
            core.check_core_transaction(&spend, mined.clone(), &mut wallet.clone(), true, true)
                .await;
            assert_eq!(
                core.accounts.standard_bip44_accounts[&ChildIndex::ZERO].transactions()
                    [&spend.txid()]
                    .context,
                mined
            );
        }
        // Persisted block context ends recovery without supplying an InstantLock.
        history.transactions[1].context = mined;
        history.required_instant_locks.clear();
        let manager = make_history_manager(RecordedHistoryPersister {
            wallet,
            managed,
            history,
            asset_locks: BTreeMap::new(),
        });
        manager.load_from_persistor().await.unwrap();
        assert_eq!(
            manager
                .wallet_manager
                .read()
                .await
                .get_wallet_info(&id)
                .unwrap()
                .core_wallet
                .synced_height(),
            500
        );
    }

    #[tokio::test]
    async fn should_keep_legacy_status_only_inputs_claimed_without_funding_history() {
        use crate::manager::history_replay::tests::confirmed_spend_fixture;
        use key_wallet::transaction_checking::WalletTransactionChecker;

        let (mut wallet, managed, funding, records, spent) = confirmed_spend_fixture().await;
        let mut spend = StoredTransaction::from(records[1].clone());
        spend.context = TransactionContext::Mempool;
        spend.owned_inputs.clear();
        let id = wallet.compute_wallet_id();
        let manager = make_history_manager(RecordedHistoryPersister {
            wallet: wallet.clone(),
            managed,
            history: RecordedHistory {
                required_instant_locks: [spend.txid].into(),
                transactions: vec![spend],
                ..Default::default()
            },
            asset_locks: BTreeMap::new(),
        });
        manager.load_from_persistor().await.unwrap();
        let mut core = manager
            .wallet_manager
            .read()
            .await
            .get_wallet_info(&id)
            .unwrap()
            .core_wallet
            .clone();
        core.check_core_transaction(
            &funding,
            records[0].context.clone(),
            &mut wallet,
            true,
            true,
        )
        .await;
        assert!(!core.utxos().iter().any(|coin| coin.outpoint == spent));
    }

    #[tokio::test]
    async fn should_clear_legacy_finality_flags_without_advancing_an_earlier_cursor() {
        use crate::manager::history_replay::tests::confirmed_spend_fixture;

        let (wallet, mut managed, funding, records, _) = confirmed_spend_fixture().await;
        managed.metadata.birth_height = 80;
        for coin in managed
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .unwrap()
            .utxos
            .values_mut()
        {
            coin.is_instantlocked = true;
        }
        let mut incoming = StoredTransaction::from(records[0].clone());
        incoming.context = TransactionContext::Mempool;
        let id = wallet.compute_wallet_id();
        for cursor in [0, 50, 500] {
            managed.update_synced_height(cursor);
            // Exercise the default persister path, which delegates replay to load.rs.
            let manager = PlatformWalletManager::new(
                Arc::new(
                    dash_sdk::SdkBuilder::new_mock()
                        .with_network(Network::Testnet)
                        .build()
                        .unwrap(),
                ),
                Arc::new(RecordedHistoryPersister {
                    wallet: wallet.clone(),
                    managed: managed.clone(),
                    history: RecordedHistory {
                        required_instant_locks: [funding.txid()].into(),
                        transactions: vec![incoming.clone()],
                        ..Default::default()
                    },
                    asset_locks: BTreeMap::new(),
                }),
                Arc::new(NoopTestEventHandler),
            );
            manager.load_from_persistor().await.unwrap();
            let wm = manager.wallet_manager.read().await;
            let core = &wm.get_wallet_info(&id).unwrap().core_wallet;
            assert_eq!(core.synced_height(), cursor.min(79));
            assert_eq!(core.balance.confirmed(), 0);
            assert_eq!(core.balance.unconfirmed(), 20_000);
            assert!(core
                .utxos()
                .iter()
                .all(|coin| !coin.is_instantlocked && !coin.is_confirmed));
        }
    }

    #[tokio::test]
    async fn should_reject_legacy_status_with_stored_unverified_lock_material() {
        use crate::manager::history_replay::{
            replay_wallet_history_blocking, tests::confirmed_spend_fixture,
        };
        use dashcore::InstantLock;

        let (wallet, managed, _, records, _) = confirmed_spend_fixture().await;
        let mut spend = StoredTransaction::from(records[1].clone());
        spend.context = TransactionContext::Mempool;
        let txid = spend.txid;
        let persister = RecordedHistoryPersister {
            wallet,
            managed,
            history: RecordedHistory {
                required_instant_locks: [txid].into(),
                instant_locks: [(
                    txid,
                    InstantLock {
                        txid,
                        ..Default::default()
                    },
                )]
                .into(),
                transactions: vec![spend],
                ..Default::default()
            },
            asset_locks: BTreeMap::new(),
        };
        let mut state = persister
            .load()
            .unwrap()
            .wallets
            .into_values()
            .next()
            .unwrap();
        assert!(matches!(
            replay_wallet_history_blocking(&mut state, &Default::default()),
            Err(super::HistoryReplayError::MissingFinalityEvidence { txids }) if txids.contains(&txid)
        ));
        let manager = make_history_manager(persister);
        assert!(manager.load_from_persistor().await.is_err());
        assert!(manager.list_wallet_ids_blocking().is_empty());
    }

    /// Loader unit fixture: supplies owner-prepared outcomes; real backend transaction
    /// durability is covered by SQLite/FFI integration tests.
    struct PreparedHistoryPersister(RecordedHistoryPersister);

    impl PlatformWalletPersistence for PreparedHistoryPersister {
        fn store(
            &self,
            wallet_id: WalletId,
            changes: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            self.0.store(wallet_id, changes)
        }
        fn flush(&self, wallet_id: WalletId) -> Result<(), PersistenceError> {
            self.0.flush(wallet_id)
        }
        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            self.0.load()
        }
        fn load_wallet_with_replay(
            &self,
            wallet_id: WalletId,
            evidence: &crate::changeset::recorded_history::ReplayEvidence,
        ) -> Result<super::super::history_replay::HistoryReplayLoad, PersistenceError> {
            let mut loaded = self.load_with_replay(evidence)?;
            loaded.state.wallets.retain(|id, _| *id == wallet_id);
            loaded.outcomes.retain(|id, _| *id == wallet_id);
            Ok(loaded)
        }
        fn load_with_replay(
            &self,
            evidence: &crate::changeset::recorded_history::ReplayEvidence,
        ) -> Result<super::super::history_replay::HistoryReplayLoad, PersistenceError> {
            let mut state = self.load()?;
            let mut outcomes = BTreeMap::new();
            for (id, wallet) in &mut state.wallets {
                let outcome =
                    super::super::history_replay::replay_wallet_history_blocking(wallet, evidence)
                        .map_err(PersistenceError::backend)?;
                outcomes.insert(*id, outcome);
            }
            Ok(super::super::history_replay::HistoryReplayLoad { state, outcomes })
        }
    }

    fn make_history_manager(
        persister: RecordedHistoryPersister,
    ) -> Arc<PlatformWalletManager<PreparedHistoryPersister>> {
        // Testnet, like the SPV client these tests start for history evidence.
        let sdk = Arc::new(
            dash_sdk::SdkBuilder::new_mock()
                .with_network(Network::Testnet)
                .build()
                .expect("mock sdk"),
        );
        let event_handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopTestEventHandler);
        Arc::new(PlatformWalletManager::new(
            sdk,
            Arc::new(PreparedHistoryPersister(persister)),
            event_handler,
        ))
    }

    /// Hands back the stored transactions lacking accounting (`None` once
    /// backfilled), serves funding transactions by txid, and records what
    /// the manager persists. Like a host, a stored row takes its
    /// transaction out of the unaccounted set and a complete backfill sets
    /// the marker.
    struct HistoryPersister {
        wallet: Wallet,
        managed: ManagedWalletInfo,
        unaccounted: Mutex<Option<Vec<Transaction>>>,
        stored_transactions: Mutex<BTreeMap<Txid, Transaction>>,
        failing_lookup: bool,
        /// Every stored transaction is found but cannot be handed over: the
        /// lenient record read reports a miss, the strict body read fails.
        unusable_funding: bool,
        lookups: Mutex<Vec<Txid>>,
        stored: Mutex<Vec<(WalletId, Vec<WalletAccounting>, bool)>>,
    }

    impl PlatformWalletPersistence for HistoryPersister {
        fn store(
            &self,
            _wallet_id: WalletId,
            _changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            Ok(())
        }

        fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
            Ok(())
        }

        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            SingleWalletPersister {
                wallet: self.wallet.clone(),
                managed: self.managed.clone(),
            }
            .load()
        }

        fn get_core_tx_record(
            &self,
            _wallet_id: WalletId,
            txid: &Txid,
        ) -> Result<Option<TransactionRecord>, PersistenceError> {
            if self.failing_lookup {
                return Err(PersistenceError::backend("store unreadable"));
            }
            if self.unusable_funding {
                return Ok(None);
            }
            Ok(self
                .stored_transactions
                .lock()
                .unwrap()
                .get(txid)
                .map(|tx| {
                    TransactionRecord::new(
                        tx.clone(),
                        AccountType::Standard {
                            index: ChildIndex::ZERO,
                            standard_account_type: StandardAccountType::BIP44Account,
                        },
                        TransactionContext::Mempool,
                        TransactionType::Standard,
                        TransactionDirection::Incoming,
                        Vec::new(),
                        Vec::new(),
                        0,
                    )
                }))
        }

        fn get_core_transaction(
            &self,
            wallet_id: WalletId,
            txid: &Txid,
        ) -> Result<Option<Transaction>, PersistenceError> {
            self.lookups.lock().unwrap().push(*txid);
            if self.unusable_funding && self.stored_transactions.lock().unwrap().contains_key(txid)
            {
                return Err(PersistenceError::backend("stored but unreadable"));
            }
            Ok(self
                .get_core_tx_record(wallet_id, txid)?
                .map(|record| record.transaction))
        }

        fn load_core_history_for_accounting(
            &self,
            _wallet_id: WalletId,
        ) -> Result<Option<Vec<Transaction>>, PersistenceError> {
            Ok(self.unaccounted.lock().unwrap().clone())
        }

        fn store_history_accounting(
            &self,
            wallet_id: WalletId,
            rows: &[WalletAccounting],
            complete: bool,
        ) -> Result<(), PersistenceError> {
            self.stored
                .lock()
                .unwrap()
                .push((wallet_id, rows.to_vec(), complete));
            let mut unaccounted = self.unaccounted.lock().unwrap();
            if complete {
                *unaccounted = None;
            } else if let Some(unaccounted) = unaccounted.as_mut() {
                unaccounted.retain(|tx| rows.iter().all(|row| row.txid != tx.txid()));
            }
            Ok(())
        }
    }

    /// A wallet funded by `funding` (100_000 duffs, output 0), and a spend of
    /// that coin paying 74_000 to a foreign address.
    async fn funded_wallet() -> (Wallet, ManagedWalletInfo, Transaction, Transaction) {
        let (ctx, funding) = TestWalletContext::new_random()
            .with_mempool_funding(100_000)
            .await;
        let spend = spend_to(OutPoint::new(funding.txid(), 0), 74_000);
        (ctx.wallet, ctx.managed_wallet, funding, spend)
    }

    async fn backfill(persister: HistoryPersister) -> Arc<HistoryPersister> {
        let persister = Arc::new(persister);
        let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
        let event_handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopTestEventHandler);
        let manager = PlatformWalletManager::new(sdk, Arc::clone(&persister), event_handler);
        manager
            .load_from_persistor()
            .await
            .expect("the wallet must load");
        persister
    }

    fn history_persister(
        wallet: Wallet,
        managed: ManagedWalletInfo,
        unaccounted: Option<Vec<Transaction>>,
        stored: &[&Transaction],
    ) -> HistoryPersister {
        HistoryPersister {
            wallet,
            managed,
            unaccounted: Mutex::new(unaccounted),
            stored_transactions: Mutex::new(
                stored.iter().map(|tx| (tx.txid(), (*tx).clone())).collect(),
            ),
            failing_lookup: false,
            unusable_funding: false,
            lookups: Mutex::new(Vec::new()),
            stored: Mutex::new(Vec::new()),
        }
    }

    fn without_utxos(mut managed: ManagedWalletInfo) -> ManagedWalletInfo {
        for account in managed.accounts.standard_bip44_accounts.values_mut() {
            account.utxos.clear();
        }
        managed
    }

    /// Rows stored before per-wallet accounting are backfilled at load. A
    /// spend whose coin is among the unaccounted transactions resolves
    /// without a lookup; only the funding transaction's foreign prevout is
    /// asked for (and not found).
    #[tokio::test]
    async fn load_backfills_accounting_for_unaccounted_history() {
        let (wallet, managed, funding, spend) = funded_wallet().await;
        let wallet_id = wallet.compute_wallet_id();
        let persister = backfill(history_persister(
            wallet,
            without_utxos(managed),
            Some(vec![funding.clone(), spend.clone()]),
            &[],
        ))
        .await;

        assert_eq!(
            *persister.stored.lock().unwrap(),
            vec![(
                wallet_id,
                vec![
                    WalletAccounting {
                        txid: funding.txid(),
                        net_amount: 100_000,
                        direction: TransactionDirection::Incoming,
                        fee: None,
                    },
                    WalletAccounting {
                        txid: spend.txid(),
                        net_amount: -100_000,
                        direction: TransactionDirection::Outgoing,
                        fee: Some(26_000),
                    },
                ],
                true
            )]
        );
        assert!(
            !persister.lookups.lock().unwrap().contains(&funding.txid()),
            "the spend's coin resolves from the unaccounted funding transaction"
        );
    }

    /// A spend whose coin is neither among the unaccounted transactions nor
    /// a UTXO any more resolves through the funding transaction the manager
    /// fetches itself; the host is never asked to send its whole history.
    #[tokio::test]
    async fn load_fetches_the_funding_transaction_a_backfilled_spend_needs() {
        let (wallet, managed, funding, spend) = funded_wallet().await;
        let persister = backfill(history_persister(
            wallet,
            without_utxos(managed),
            Some(vec![spend.clone()]),
            &[&funding],
        ))
        .await;

        assert_eq!(*persister.lookups.lock().unwrap(), vec![funding.txid()]);
        let stored = persister.stored.lock().unwrap().clone();
        assert_eq!(stored.len(), 1);
        assert!(stored[0].2, "every transaction was accounted");
        assert_eq!(
            stored[0].1,
            vec![WalletAccounting {
                txid: spend.txid(),
                net_amount: -100_000,
                direction: TransactionDirection::Outgoing,
                fee: Some(26_000),
            }]
        );
    }

    /// A failed funding lookup writes nothing, so the backfill (and the
    /// completion it records) runs again at the next load.
    #[tokio::test]
    async fn load_writes_no_backfill_when_a_funding_lookup_fails() {
        let (wallet, managed, _, spend) = funded_wallet().await;
        let mut persister =
            history_persister(wallet, without_utxos(managed), Some(vec![spend]), &[]);
        persister.failing_lookup = true;
        let persister = backfill(persister).await;

        assert_eq!(persister.lookups.lock().unwrap().len(), 1);
        assert!(persister.stored.lock().unwrap().is_empty());
    }

    /// A funding transaction the host stores but cannot hand over (an
    /// InstantSend-only row the lenient record read drops, a failing read)
    /// fails the round: nothing is written, not even the rows that did
    /// resolve, so the next load runs the whole backfill again.
    #[tokio::test]
    async fn load_writes_no_backfill_when_a_stored_funding_transaction_is_unusable() {
        let (wallet, managed, funding, spend) = funded_wallet().await;
        let mut persister = history_persister(
            wallet,
            without_utxos(managed),
            Some(vec![spend]),
            &[&funding],
        );
        persister.unusable_funding = true;
        let persister = backfill(persister).await;

        assert_eq!(*persister.lookups.lock().unwrap(), vec![funding.txid()]);
        assert!(persister.stored.lock().unwrap().is_empty());
    }

    /// `spend` with its input redeemed by the key behind `funding`'s output
    /// 0, the wallet's own receive address: what the wallet itself signed.
    fn signed_by_the_wallet(
        managed: &ManagedWalletInfo,
        funding: &Transaction,
        mut spend: Transaction,
    ) -> Transaction {
        use key_wallet::managed_account::address_pool::PublicKeyType;
        use key_wallet::managed_account::ManagedAccountRef;

        let address =
            dashcore::Address::from_script(&funding.output[0].script_pubkey, managed.network)
                .expect("the funding pays a P2PKH address");
        let Some(PublicKeyType::ECDSA(pubkey)) =
            ManagedAccountRef::Funds(&managed.accounts.standard_bip44_accounts[&ChildIndex::ZERO])
                .get_address_info(&address)
                .and_then(|info| info.public_key)
        else {
            panic!("the wallet derived the funded address from an ECDSA key");
        };
        spend.input[0].script_sig = dashcore::script::Builder::new()
            .push_slice(<&dashcore::script::PushBytes>::try_from(&[0x30; 71][..]).unwrap())
            .push_slice(<&dashcore::script::PushBytes>::try_from(&pubkey[..]).unwrap())
            .into_script();
        spend
    }

    /// A spend the wallet signed whose funding transaction the host does not
    /// have yet is left without a row and keeps the backfill open: no
    /// completion marker. A later load of the same, already registered,
    /// wallet retries it and writes the row once the funding transaction is
    /// there, and only then completes. A load after that reads nothing.
    #[tokio::test]
    async fn load_leaves_an_unresolvable_wallet_spend_open_then_fills_it_at_a_later_load() {
        let (wallet, managed, funding, spend) = funded_wallet().await;
        let wallet_id = wallet.compute_wallet_id();
        let managed = without_utxos(managed);
        let spend = signed_by_the_wallet(&managed, &funding, spend);
        let persister = Arc::new(history_persister(
            wallet,
            managed,
            Some(vec![spend.clone()]),
            &[],
        ));
        let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
        let event_handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopTestEventHandler);
        let manager = PlatformWalletManager::new(sdk, Arc::clone(&persister), event_handler);

        manager.load_from_persistor().await.expect("first load");
        assert_eq!(
            *persister.stored.lock().unwrap(),
            vec![(wallet_id, Vec::new(), false)],
            "skipped: no row, and the backfill stays open"
        );

        persister
            .stored_transactions
            .lock()
            .unwrap()
            .insert(funding.txid(), funding.clone());
        manager.load_from_persistor().await.expect("second load");
        assert_eq!(
            persister.stored.lock().unwrap()[1..],
            [(
                wallet_id,
                vec![WalletAccounting {
                    txid: spend.txid(),
                    net_amount: -100_000,
                    direction: TransactionDirection::Outgoing,
                    fee: Some(26_000),
                }],
                true
            )],
            "filled by the retry on the already registered wallet"
        );

        manager.load_from_persistor().await.expect("third load");
        assert_eq!(
            persister.stored.lock().unwrap().len(),
            2,
            "a completed backfill is not run again"
        );
    }

    /// Nothing unaccounted still completes the backfill, so the host stops
    /// being asked; an already backfilled wallet is left alone.
    #[tokio::test]
    async fn load_completes_an_empty_backfill_and_skips_a_finished_one() {
        let (wallet, managed, _, _) = funded_wallet().await;
        let wallet_id = wallet.compute_wallet_id();
        let empty = backfill(history_persister(
            wallet.clone(),
            managed.clone(),
            Some(Vec::new()),
            &[],
        ))
        .await;
        assert_eq!(
            *empty.stored.lock().unwrap(),
            vec![(wallet_id, Vec::new(), true)]
        );

        let finished = backfill(history_persister(wallet, managed, None, &[])).await;
        assert!(finished.stored.lock().unwrap().is_empty());
    }

    fn make_pending_manager(
        persister: PendingSendPersister,
    ) -> Arc<PlatformWalletManager<PendingSendPersister>> {
        let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
        let event_handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopTestEventHandler);
        Arc::new(PlatformWalletManager::new(
            sdk,
            Arc::new(persister),
            event_handler,
        ))
    }

    /// The app re-activates its per-network manager on every SDK emission,
    /// which re-runs `load_from_persistor` against a manager that already
    /// holds the persisted wallet. The second (and every later) call must
    /// be a no-op `Ok(())` — NOT a `WalletExists`-wrapped
    /// `WalletCreation` error, which crashes the app on the main
    /// thread. Exactly one wallet stays registered across the calls.
    #[tokio::test]
    async fn repeated_load_from_persistor_is_idempotent() {
        let ctx = TestWalletContext::new_random();
        let expected_id = ctx.wallet.compute_wallet_id();
        let manager = make_manager(SingleWalletPersister {
            wallet: ctx.wallet,
            managed: ctx.managed_wallet,
        });

        manager
            .load_from_persistor()
            .await
            .expect("first load registers the persisted wallet");
        assert_eq!(
            manager.wallet_ids().await,
            vec![expected_id],
            "first load must register exactly the persisted wallet"
        );

        // Re-hydrating with the wallet already present must be a silent
        // no-op, not `Failed to register persisted wallet in WalletManager:
        // Wallet already exists`.
        manager
            .load_from_persistor()
            .await
            .expect("second load must be an idempotent no-op, not an error");
        manager
            .load_from_persistor()
            .await
            .expect("third load must also be idempotent");

        assert_eq!(
            manager.wallet_ids().await,
            vec![expected_id],
            "idempotent reloads must not duplicate or drop the wallet"
        );
    }

    /// Lifecycle hazard: a rollback must not remove a registration it did not
    /// make.
    ///
    /// The interleaving: this load publishes generation G1 under an id, a
    /// concurrent `remove_wallet` frees that id, a registration publishes G2
    /// under it, and only then does a later iteration of this load fail and
    /// reach the rollback. Removing by id alone deletes G2 — a live wallet
    /// whose owner is still using it, and one this call never created.
    ///
    /// Both halves are pinned: the entry is reclaimed while it is still ours,
    /// and refused once it is not. The inner-manager rollback keys off this
    /// same answer, so a wallet left in `self.wallets` is never stripped of
    /// its backing either.
    #[tokio::test]
    async fn rollback_only_reclaims_the_generation_this_load_published() {
        let ctx = TestWalletContext::new_random();
        let expected_id = ctx.wallet.compute_wallet_id();
        let manager = make_manager(SingleWalletPersister {
            wallet: ctx.wallet,
            managed: ctx.managed_wallet,
        });
        manager
            .load_from_persistor()
            .await
            .expect("first load succeeds");

        let published = manager.wallets.load();
        let wallet = published
            .get(&expected_id)
            .expect("the load registered the wallet");
        let ours = Arc::clone(wallet.generation());

        assert_eq!(
            rollback_targets(&[(expected_id, Arc::clone(&ours))], &published),
            vec![expected_id],
            "a registration still holding this load's generation is ours to roll back"
        );

        // The same id, a different generation — what a removal plus a
        // re-registration leaves behind.
        let superseding = Arc::new(WalletGeneration::new());
        assert!(
            !Arc::ptr_eq(&ours, &superseding),
            "the fixture must model two distinct generations"
        );
        assert!(
            rollback_targets(&[(expected_id, superseding)], &published).is_empty(),
            "a generation this load never published must survive its rollback"
        );
    }

    /// Drives the rollback itself, not just the predicate it consults.
    ///
    /// `rollback_only_reclaims_the_generation_this_load_published` covers
    /// `rollback_targets` in isolation; this one fails a load AFTER a wallet
    /// has been published, so the `rcu` closure, the per-attempt verdict
    /// hand-off, and the branch that decides whether the inner manager entry
    /// is removed all execute. Inverting that decision leaves the sibling
    /// test green while stripping a live wallet of its backing, so the two
    /// are not redundant.
    #[tokio::test]
    async fn a_failed_load_rolls_back_the_wallet_it_had_already_published() {
        let ctx = TestWalletContext::new_random();
        let expected_id = ctx.wallet.compute_wallet_id();
        let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
        let event_handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopTestEventHandler);
        let manager = Arc::new(PlatformWalletManager::new(
            sdk,
            Arc::new(MismatchedSecondWalletPersister {
                wallet: ctx.wallet,
                managed: ctx.managed_wallet,
            }),
            event_handler,
        ));

        let result = manager.load_from_persistor().await;
        assert!(
            result.is_err(),
            "the id-mismatched second entry must fail the load"
        );

        assert!(
            manager.get_wallet(&expected_id).await.is_none(),
            "the wallet published before the failure must be rolled back out of the map"
        );
        assert!(
            manager
                .wallet_manager
                .read()
                .await
                .get_wallet(&expected_id)
                .is_none(),
            "and out of the inner manager, so a retry can re-insert it"
        );
    }
}

/// Clear the outbound-account marker of every established contact whose
/// restored DashPay external pool holds an address the account's current
/// xpub (on `wallet`) does not derive at that index, so the contact sweep
/// rebuilds the account instead of trusting the pool. Returns how many
/// markers were cleared.
fn distrust_markers_of_foreign_external_pools(
    wallet: &key_wallet::Wallet,
    info: &mut PlatformWalletInfo,
) -> usize {
    let foreign: Vec<_> = info
        .core_wallet
        .accounts
        .dashpay_external_accounts
        .iter()
        // Only a marker can be distrusted, so a relationship without one
        // costs no derivation.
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
    /// How many restored pools [`pool_derives_from`] validated on this
    /// thread, so a test can show a load did no derivation it did not need.
    static POOL_VALIDATIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How many restored pools have been validated on this thread.
#[cfg(test)]
pub(crate) fn pool_validations_on_this_thread() -> usize {
    POOL_VALIDATIONS.with(std::cell::Cell::get)
}

/// Clear every restored outbound-account marker on `info`. Returns how many
/// were set.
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
    /// if its pool could not reach it. Keys at or below it may already be handed
    /// out, so none of them may fund an asset lock.
    pub funding_issuance_floors: BTreeMap<AccountType, u32>,
}

/// Restore persisted address pools onto the matching managed accounts of
/// `wallet_info`, the skeleton `ManagedWalletInfo::from_wallet(wallet, ..)`
/// built: every used flag, and every address past the window it pre-derived,
/// comes from these rows.
///
/// A DashPay payment pool is restored like an asset-lock funding pool: an
/// address reserved for a withdrawal is used whether or not the chain shows
/// it. The cutoff is the highest valid normal index in the persisted rows.
/// Any address at or below the cutoff that no row restored is marked used in
/// these pools, since the chain cannot show whether its key was handed out.
/// If an asset-lock funding pool cannot reach the cutoff, its cutoff is recorded
/// in [`AddressPoolRestoreStats::funding_issuance_floors`].
///
/// Covers the funds-bearing accounts, the asset-lock funding accounts and the
/// four provider key accounts. Each pool's rows go through
/// the crate's address-row restore with the key source of their account, so rows
/// missing below a persisted one are derived; entries naming the same pool
/// are restored together, under one gap-fill budget. A pool whose account or
/// pool type the wallet does not hold is dropped as a whole and counts once.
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
        // Funds accounts live in keyed maps and the key accounts in `Option`
        // fields; both unify to `&mut ManagedAccountType`. One match, since a
        // fallback could not re-borrow `wallet_info.accounts`.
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
            // Asset-lock funding key-accounts (identity registration / top-up
            // / invitation / address top-up). These MUST be restored: their
            // credit outputs are OP_RETURN-payload outputs that never appear
            // as on-chain UTXOs, so SPV can never rediscover their used
            // indices — the persisted pool is the ONLY thing that carries the
            // next-unused index across a restart. Dropping them (an
            // unmatched `_ => None`) resets the pool to index 0 every launch;
            // for `IdentityInvitation` that reused the EXPORTED one-time
            // voucher key across invitations (a bearer-key reuse: one leaked
            // link could then claim every same-key invite).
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
            // Masternode provider key-material accounts — dedicated
            // `Option<ManagedCoreKeysAccount>` fields. Restoring these
            // rehydrates the used-flags + beyond-gap indices of the
            // owner / voting / operator / platform-node pools.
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

/// Whether every address in `pool` is the one `account` derives at its index.
///
/// Each restored index is derived on its own through key-wallet's
/// [`AccountDerivation::derive_address_at`] — the derivation that generates
/// the pool — so the cost follows the restored rows (a sparse row at a huge
/// index costs one derivation) and the check cannot drift from address
/// generation. The comparison is by script, which is what the pool watches
/// and pays to, so an address encoded for another network still matches its
/// key. A failed derivation counts as a mismatch, and a hardened pool never
/// matches: its children cannot be derived from a public key.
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
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use dash_async::WorkerStatus;

    use super::*;
    use crate::changeset::{PersistenceError, PersistenceErrorKind, PlatformWalletChangeSet};
    use crate::events::PlatformEventHandler;
    use crate::manager::WalletWorker;
    use crate::test_support::NoopTestEventHandler;
    use key_wallet::bip32::ChildIndex;

    /// Strong `Arc<P>` clones a freshly built [`PlatformWalletManager`] holds:
    /// its `persister` field, the `DashPayPaymentHandler`, and the
    /// `IdentitySyncManager` — the wallet-event adapter deliberately excluded.
    const MANAGER_PERSISTER_HOLDERS: usize = 3;

    /// Persister whose `load()` always fails.
    struct FailingLoadPersister;

    impl PlatformWalletPersistence for FailingLoadPersister {
        fn store(
            &self,
            _wallet_id: WalletId,
            _changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            Ok(())
        }

        fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
            Ok(())
        }

        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            Err(PersistenceError::backend("simulated load failure"))
        }
    }

    struct TransientOnceLoadPersister {
        load_calls: AtomicUsize,
    }

    impl PlatformWalletPersistence for TransientOnceLoadPersister {
        fn store(
            &self,
            _wallet_id: WalletId,
            _changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            Ok(())
        }

        fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
            Ok(())
        }

        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            if self.load_calls.fetch_add(1, Ordering::SeqCst) == 0 {
                return Err(PersistenceError::backend_with_kind(
                    PersistenceErrorKind::Transient,
                    "simulated transient load failure",
                ));
            }
            Ok(ClientStartState::default())
        }
    }

    /// Fails `load()` permanently once, then succeeds.
    #[derive(Default)]
    struct FatalOnceLoadPersister {
        load_calls: AtomicUsize,
    }

    impl PlatformWalletPersistence for FatalOnceLoadPersister {
        fn store(
            &self,
            _wallet_id: WalletId,
            _changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            Ok(())
        }

        fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
            Ok(())
        }

        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            if self.load_calls.fetch_add(1, Ordering::SeqCst) == 0 {
                return Err(PersistenceError::backend("simulated fatal load failure"));
            }
            Ok(ClientStartState::default())
        }
    }

    fn make_manager<P: PlatformWalletPersistence + 'static>(
        persister: Arc<P>,
    ) -> PlatformWalletManager<P> {
        let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
        let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopTestEventHandler);
        PlatformWalletManager::new(sdk, persister, handler)
    }

    #[tokio::test]
    async fn transient_load_failure_during_startup_rehydration_surfaces_immediately() {
        let persister = Arc::new(TransientOnceLoadPersister {
            load_calls: AtomicUsize::new(0),
        });
        let probe = Arc::clone(&persister);
        let manager = make_manager(persister);

        let err = manager
            .load_from_persistor()
            .await
            .expect_err("transient startup load failure must reach the caller");

        match err {
            PlatformWalletError::PersisterLoad(source) => assert!(source.is_transient()),
            other => panic!("expected transient PersisterLoad, got {other:?}"),
        }
        assert_eq!(probe.load_calls.load(Ordering::SeqCst), 1);
    }

    /// Isolating by construction: the count is read on a live, idle manager
    /// with nothing dropped or aborted, so no teardown path can stand in for
    /// the weak-reference property.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn adapter_holds_no_strong_persister_reference() {
        let persister = Arc::new(FailingLoadPersister);
        let probe = Arc::clone(&persister);
        let _manager = make_manager(persister);

        assert_eq!(
            Arc::strong_count(&probe),
            MANAGER_PERSISTER_HOLDERS + 1,
            "expected exactly {} strong persister references — the manager's \
             own `persister` field, the DashPayPaymentHandler on the event \
             fan-out, the IdentitySyncManager, and this test's probe. The idle \
             wallet-event adapter must not be among them: it holds a Weak<P> \
             and upgrades it per batch",
            MANAGER_PERSISTER_HOLDERS + 1
        );
    }

    /// Running the manager-wide, one-way `shutdown()` on this failure path
    /// seals every coordinator's admission gate and joins the wallet-event
    /// adapter, so the retry returns `Ok(())` onto a manager that can never
    /// sync or persist again (#4133).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn manager_stays_usable_after_a_failed_load() {
        let manager = make_manager(Arc::new(FatalOnceLoadPersister::default()));

        let err = manager
            .load_from_persistor()
            .await
            .expect_err("the first load must fail");
        assert!(
            matches!(err, PlatformWalletError::PersisterLoad(_)),
            "load failure must surface as the typed PersisterLoad variant, got {err:?}"
        );

        manager
            .load_from_persistor()
            .await
            .expect("a load retried after a failed one must succeed");

        assert!(
            !manager.identity_sync_manager.sync_admission_closed(),
            "a failed load must leave sync admission open — a sealed gate \
             makes every later `Ok(())` a lie"
        );

        // The adapter's receiver is taken exactly once, so a joined adapter
        // cannot be respawned: `Ok` means the reused manager still persists.
        let report = manager.shutdown().await;
        assert_eq!(
            report.per_worker.get(&WalletWorker::EventAdapter),
            Some(&WorkerStatus::Ok),
            "the wallet-event adapter must still have been running for \
             shutdown to join it: {report:?}"
        );
    }

    /// Dropping the manager after a failed load releases the persister — the
    /// precondition for reconstructing on the same path without a spurious
    /// `WalletStorageError::AlreadyOpen` masking the real error (#4133).
    ///
    /// Isolates nothing: the count is the product of the whole teardown, so one
    /// participant may regress while another still releases.
    /// `adapter_holds_no_strong_persister_reference` pins the weak reference.
    // TODO: cover the composed open -> failed load -> reopen from
    // platform-wallet-storage; neither side asserts it today.
    // Multi-thread: dropping the manager runs upstream's `Drop`, whose
    // `ThreadRegistry::shutdown()` asserts a multi-thread runtime.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn failed_load_releases_persister_for_reconstruct() {
        let persister = Arc::new(FailingLoadPersister);
        let probe = Arc::clone(&persister);
        let manager = make_manager(persister);

        let err = manager
            .load_from_persistor()
            .await
            .expect_err("load must fail");
        assert!(
            matches!(err, PlatformWalletError::PersisterLoad(_)),
            "load failure must surface as the typed PersisterLoad variant, got {err:?}"
        );
        assert_eq!(
            Arc::strong_count(&probe),
            MANAGER_PERSISTER_HOLDERS + 1,
            "a failed load tears nothing down, so the manager's own references \
             must be exactly as they were before the call"
        );

        drop(manager);
        assert_eq!(
            Arc::strong_count(&probe),
            1,
            "after a failed load and a drop nothing may still hold the persister"
        );
    }

    /// A dirty drop releases the persister **synchronously**, bounded only by a
    /// batch commit in flight (see
    /// `an_in_flight_commit_holds_a_strong_persister_reference` in
    /// `changeset::core_bridge`); the adapter is idle here.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn dropping_manager_releases_persister_synchronously_when_adapter_idle() {
        let persister = Arc::new(FailingLoadPersister);
        let probe = Arc::clone(&persister);
        let manager = make_manager(persister);
        assert_eq!(
            Arc::strong_count(&probe),
            MANAGER_PERSISTER_HOLDERS + 1,
            "the manager must hold its persister before the drop for this to \
             mean anything"
        );

        // Dirty drop: `shutdown` is never called, so nothing joins the adapter.
        drop(manager);

        assert_eq!(
            Arc::strong_count(&probe),
            1,
            "dropping the manager must release the persister immediately — an \
             idle adapter holds no strong reference to await"
        );
    }

    /// Restored-address validation catches a row another xpub derived. The
    /// expected addresses come from key-wallet's own per-index derivation, so
    /// the validator cannot drift from it unnoticed (dashpay/platform#4302
    /// review). key-wallet refuses rows past the next index to derive, so a
    /// restored pool holds no sparse rows.
    #[test]
    fn restored_address_validation_catches_a_row_another_xpub_derived() {
        use key_wallet::account::derivation::AccountDerivation;
        use key_wallet::account::AccountType;
        use key_wallet::bip32::{ExtendedPrivKey, ExtendedPubKey};
        use key_wallet::managed_account::address_pool::AddressPoolType;
        use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
        use key_wallet::managed_account::ManagedCoreFundsAccount;

        let account = |seed: u8| key_wallet::Account {
            parent_wallet_id: None,
            account_type: AccountType::DashpayExternalAccount {
                index: ChildIndex::ZERO,
                user_identity_id: [0xAA; 32],
                friend_identity_id: [0x01; 32],
            },
            network: dashcore::Network::Testnet,
            account_xpub: ExtendedPubKey::from_priv(
                &ExtendedPrivKey::new_master(dashcore::Network::Testnet, &[seed; 32])
                    .expect("master"),
            ),
            is_watch_only: true,
        };
        let (current, previous) = (account(1), account(2));
        let managed = ManagedCoreFundsAccount::from_account(&current).expect("managed account");
        let pool = managed.managed_account_type().address_pools()[0].clone();
        assert_eq!(pool.pool_type(), AddressPoolType::Absent);
        assert!(super::pool_derives_from(&pool, &current));

        let last = pool.highest_generated().expect("generated window");
        let with_last_row_from = |from: &key_wallet::Account| {
            let mut pool = pool.clone();
            let mut info = pool.addresses()[&last].clone();
            info.address = from
                .derive_address_at(AddressPoolType::Absent, last, None)
                .expect("key-wallet derives the row");
            pool.insert(info).expect("replace the last row");
            pool
        };

        assert!(super::pool_derives_from(
            &with_last_row_from(&current),
            &current
        ));
        assert!(
            !super::pool_derives_from(&with_last_row_from(&previous), &current),
            "a row the current account does not derive is caught"
        );
    }
}

#[cfg(all(test, feature = "shielded"))]
mod private_payment_hold_tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use key_wallet::test_utils::TestWalletContext;
    use key_wallet::wallet::ManagedWalletInfo;
    use key_wallet::Wallet;

    use crate::changeset::{
        ClientStartState, ClientWalletStartState, IdentityManagerStartState, PersistenceError,
        PlatformWalletChangeSet, PlatformWalletPersistence, ShieldedSyncStartState,
    };
    use crate::events::PlatformEventHandler;
    use crate::test_support::NoopTestEventHandler;
    use crate::wallet::identity::ManagedIdentity;
    use crate::wallet::platform_wallet::WalletId;
    use crate::wallet::shielded::store::{PendingRedrive, PrivatePaymentEntry};
    use crate::wallet::shielded::{
        FileBackedShieldedStore, PrivateContactPayment, ShieldedStore, SubwalletId,
    };
    use crate::PlatformWalletManager;
    use dpp::identity::v0::IdentityV0;
    use dpp::prelude::Identifier;

    /// The identity the bound wallet manages, which paid for a private
    /// contact request to [`RECIPIENT`] in an earlier process.
    const SENDER: [u8; 32] = [0xB1; 32];
    /// The identity that private request is to.
    const RECIPIENT: [u8; 32] = [0xA1; 32];

    /// Two wallets, of which only `bound` has a persisted shielded viewing
    /// key: it bound a shielded account in an earlier process, and manages
    /// [`SENDER`].
    struct ShieldedTracePersister {
        wallets: Vec<(Wallet, ManagedWalletInfo)>,
        bound: WalletId,
    }

    impl PlatformWalletPersistence for ShieldedTracePersister {
        fn store(
            &self,
            _wallet_id: WalletId,
            _changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            Ok(())
        }

        fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
            Ok(())
        }

        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            let wallets = self
                .wallets
                .iter()
                .map(|(wallet, managed)| {
                    let wallet_id = wallet.compute_wallet_id();
                    let mut identity_manager = IdentityManagerStartState::default();
                    if wallet_id == self.bound {
                        let sender = ManagedIdentity::new(
                            dpp::identity::Identity::V0(IdentityV0 {
                                id: Identifier::from(SENDER),
                                public_keys: BTreeMap::new(),
                                balance: 0,
                                revision: 1,
                            }),
                            0,
                        );
                        identity_manager
                            .wallet_identities
                            .insert(wallet_id, BTreeMap::from([(0, sender)]));
                    }
                    (
                        wallet_id,
                        ClientWalletStartState {
                            wallet: wallet.clone(),
                            wallet_info: managed.clone(),
                            identity_manager,
                            unused_asset_locks: BTreeMap::new(),
                            unconfirmed_outgoing_txs: Vec::new(),
                            dashpay_backfill: Default::default(),
                            funding_issuance_floors: Default::default(),
                            recorded_history: Default::default(),
                        },
                    )
                })
                .collect();
            let mut shielded = ShieldedSyncStartState::default();
            shielded
                .viewing_keys
                .insert(SubwalletId::new(self.bound, 0), vec![0; 96]);
            Ok(ClientStartState {
                wallets,
                shielded,
                ..Default::default()
            })
        }
    }

    /// A manager over two wallets, only the first of which bound a shielded
    /// account before; with their ids.
    fn manager() -> (
        Arc<PlatformWalletManager<ShieldedTracePersister>>,
        WalletId,
        WalletId,
    ) {
        let bound = TestWalletContext::new_random();
        let unbound = TestWalletContext::new_random();
        let bound_id = bound.wallet.compute_wallet_id();
        let unbound_id = unbound.wallet.compute_wallet_id();
        let persister = ShieldedTracePersister {
            wallets: vec![
                (bound.wallet, bound.managed_wallet),
                (unbound.wallet, unbound.managed_wallet),
            ],
            bound: bound_id,
        };
        let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
        let event_handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopTestEventHandler);
        let manager = Arc::new(PlatformWalletManager::new(
            sdk,
            Arc::new(persister),
            event_handler,
        ));
        (manager, bound_id, unbound_id)
    }

    /// Whether `wallet_id`'s public contact requests wait for its private
    /// payments to be restored.
    async fn held(
        manager: &PlatformWalletManager<ShieldedTracePersister>,
        wallet_id: WalletId,
    ) -> bool {
        manager
            .get_wallet(&wallet_id)
            .await
            .expect("loaded")
            .persister()
            .private_payments_unrestored()
    }

    /// Save, in the shielded store at `path`, the bound wallet's payment for a
    /// private contact request from [`SENDER`] to [`RECIPIENT`] that may
    /// still execute, as an earlier process left it: its redrive record and
    /// its journal record.
    fn save_payment(path: &std::path::Path, bound: WalletId) {
        let mut store = FileBackedShieldedStore::open_path(path, 100).expect("the store");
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
            .expect("the payment saved");
    }

    /// Whether `wallet_id`'s [`SENDER`] holds its pair with [`RECIPIENT`],
    /// which refuses every request to it, public or private.
    async fn pair_held(
        manager: &PlatformWalletManager<ShieldedTracePersister>,
        wallet_id: WalletId,
    ) -> bool {
        let wallet = manager.get_wallet(&wallet_id).await.expect("loaded");
        let wm = wallet.wallet_manager().read().await;
        wm.get_wallet_info(&wallet_id)
            .and_then(|info| {
                info.identity_manager
                    .managed_identity(&Identifier::from(SENDER))
            })
            .is_some_and(|sender| {
                sender
                    .dashpay()
                    .private_reply_pending(&Identifier::from(RECIPIENT))
            })
    }

    /// A loaded wallet that bound a shielded account before holds its public
    /// contact requests until the shielded store is configured, which
    /// restores its private payment's pair with no keys and releases the
    /// wallet; one that never bound a shielded account is never held.
    #[tokio::test]
    async fn should_hold_a_loaded_wallet_that_bound_a_shielded_account_until_the_store_opens() {
        let (manager, bound, unbound) = manager();
        let dir = tempfile::tempdir().expect("a directory");
        let path = dir.path().join("tree.sqlite");
        save_payment(&path, bound);
        manager.load_from_persistor().await.expect("loaded");
        assert!(
            held(&manager, bound).await,
            "may have an unrestored payment"
        );
        assert!(!pair_held(&manager, bound).await, "not restored yet");
        assert!(
            !held(&manager, unbound).await,
            "never bound a shielded account"
        );

        manager.configure_shielded(&path).await.expect("configured");
        assert!(!held(&manager, bound).await, "restored from the store");
        assert!(pair_held(&manager, bound).await, "the pair is held");
    }

    /// A wallet loaded once the shielded store is configured is restored by
    /// the load itself, its private payment's pair held.
    #[tokio::test]
    async fn should_restore_a_wallet_loaded_once_the_store_is_configured() {
        let (manager, bound, _) = manager();
        let dir = tempfile::tempdir().expect("a directory");
        let path = dir.path().join("tree.sqlite");
        save_payment(&path, bound);
        manager.configure_shielded(&path).await.expect("configured");
        manager.load_from_persistor().await.expect("loaded");
        assert!(!held(&manager, bound).await, "restored by the load");
        assert!(pair_held(&manager, bound).await, "the pair is held");
    }

    /// A second manager configuring the store a live manager holds is refused
    /// with the store's own error, naming the file, and the live manager keeps
    /// its store.
    #[tokio::test]
    async fn should_refuse_a_second_manager_configuring_a_live_store() {
        let (first, _, _) = manager();
        let (second, _, _) = manager();
        let dir = tempfile::tempdir().expect("a directory");
        let path = dir.path().join("tree.sqlite");
        first.configure_shielded(&path).await.expect("configured");
        match second.configure_shielded(&path).await {
            Err(crate::error::PlatformWalletError::ShieldedStoreError(message)) => assert!(
                message.contains("already open") && message.contains(&path.display().to_string()),
                "{message}"
            ),
            other => panic!("expected the store to be refused: {other:?}"),
        }
        assert!(second.shielded_coordinator().await.is_none());
        assert!(first.shielded_coordinator().await.is_some());
    }
}

#[cfg(test)]
mod address_pool_restore_tests {
    use super::*;
    use crate::wallet::address_pool_restore::{derive_through, MAX_RESTORE_GAP_FILL};
    use key_wallet::bip32::{ChildIndex, ExtendedPrivKey, ExtendedPubKey};
    use key_wallet::managed_account::address_pool::AddressState;
    use key_wallet::managed_account::ManagedCoreFundsAccount;
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;
    use key_wallet::Network;

    const BIP44_0: AccountType = AccountType::Standard {
        index: ChildIndex::ZERO,
        standard_account_type: StandardAccountType::BIP44Account,
    };

    fn wallet_and_info() -> (Wallet, ManagedWalletInfo) {
        let wallet = Wallet::from_seed_bytes(
            [5u8; 64],
            Network::Testnet,
            WalletAccountCreationOptions::Default,
        )
        .expect("wallet from seed");
        let info = ManagedWalletInfo::from_wallet(&wallet, 0);
        (wallet, info)
    }

    fn external_pool(info: &mut ManagedWalletInfo) -> &mut AddressPool {
        info.accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .expect("BIP44 account 0")
            .managed_account_type_mut()
            .address_pools_mut()
            .into_iter()
            .find(|pool| pool.pool_type() == AddressPoolType::External)
            .expect("external pool")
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

    #[test]
    fn should_restore_a_row_leaving_a_gap_with_its_accounts_key_source() {
        let (wallet, mut info) = wallet_and_info();
        let mut probe = external_pool(&mut info).clone();
        let index = probe.highest_generated().map_or(0, |h| h + 1) + 5;
        derive_through(&mut probe, &wallet.key_source_for_account(BIP44_0), index)
            .expect("derive the persisted row");
        let mut row = probe.addresses()[&index].clone();
        row.state = AddressState::Used;

        let stats = restore_account_address_pools(
            &wallet,
            &mut info,
            vec![entry(BIP44_0, AddressPoolType::External, vec![row])],
        );

        assert_eq!(
            stats,
            AddressPoolRestoreStats {
                routed: 1,
                dropped: 0,
                ..Default::default()
            }
        );
        let pool = external_pool(&mut info);
        assert!((0..index).all(|i| pool.addresses().contains_key(&i)));
        assert!(pool.addresses()[&(index - 1)].is_available());
        assert_eq!(pool.highest_used(), Some(index));
    }

    /// A lost invitation row may hold a key already exported in a voucher,
    /// and the chain cannot show it was used, so the next voucher after a
    /// restart must take a never-issued index instead.
    #[test]
    fn should_not_reissue_a_lost_invitation_row_after_restart() {
        let (wallet, mut info) = wallet_and_info();
        let key_source = wallet.key_source_for_account(AccountType::IdentityInvitation);
        let mut probe = info
            .accounts
            .identity_invitation
            .as_mut()
            .expect("managed invitation account")
            .managed_account_type_mut()
            .address_pools_mut()
            .remove(0)
            .clone();
        let lost = probe.highest_generated().map_or(0, |h| h + 1);
        // Used rows through `lost + 1`, then the unused window the wallet
        // derived past them.
        let last = lost + 1 + probe.gap_limit();
        derive_through(&mut probe, &key_source, last).expect("derive the probe rows");
        let rows = (0..=last)
            .filter(|index| *index != lost)
            .map(|index| {
                let mut row = probe.addresses()[&index].clone();
                if index <= lost + 1 {
                    row.state = AddressState::Used;
                }
                row
            })
            .collect();

        restore_account_address_pools(
            &wallet,
            &mut info,
            vec![entry(
                AccountType::IdentityInvitation,
                probe.pool_type(),
                rows,
            )],
        );

        // The selection `AssetLockManager::peek_next_funding_address` makes:
        // no key source, so only an already derived, unused row is eligible.
        let next = info
            .accounts
            .identity_invitation
            .as_mut()
            .expect("managed invitation account")
            .next_address(None)
            .expect("next funding address");
        assert_eq!(next, probe.addresses()[&(lost + 2)].address);
    }

    /// A lost invitation row may hold an exported voucher key whether it
    /// lies inside the window `from_wallet` pre-derives (index 2) or is
    /// derived to close the gap below a later row (index 5): with used rows
    /// 0–6 persisted except the lost one, the next voucher takes index 7.
    #[test]
    fn should_not_reissue_a_lost_invitation_row_below_the_highest_persisted_row() {
        let highest_used = 6;
        for lost in [2, 5] {
            let (wallet, mut info) = wallet_and_info();
            let key_source = wallet.key_source_for_account(AccountType::IdentityInvitation);
            let mut pool = info
                .accounts
                .identity_invitation
                .as_mut()
                .expect("managed invitation account")
                .managed_account_type_mut()
                .address_pools_mut()
                .remove(0)
                .clone();
            // The unused window the wallet derived past the used rows.
            let last = highest_used + pool.gap_limit();
            derive_through(&mut pool, &key_source, last).expect("derive the persisted rows");
            let rows = (0..=last)
                .filter(|index| *index != lost)
                .map(|index| {
                    let mut row = pool.addresses()[&index].clone();
                    if index <= highest_used {
                        row.state = AddressState::Used;
                    }
                    row
                })
                .collect();

            restore_account_address_pools(
                &wallet,
                &mut info,
                vec![entry(
                    AccountType::IdentityInvitation,
                    pool.pool_type(),
                    rows,
                )],
            );

            // The selection `AssetLockManager::peek_next_funding_address` makes.
            let next = info
                .accounts
                .identity_invitation
                .as_mut()
                .expect("managed invitation account")
                .next_address(None)
                .expect("next funding address");
            assert_ne!(next, pool.addresses()[&lost].address, "lost index {lost}");
            assert_eq!(
                next,
                pool.addresses()[&(highest_used + 1)].address,
                "lost index {lost}"
            );
        }
    }

    #[test]
    fn should_issue_the_next_invitation_key_despite_an_invalid_persisted_index() {
        let (wallet, mut info) = wallet_and_info();
        let pool = info
            .accounts
            .identity_invitation
            .as_mut()
            .expect("managed invitation account")
            .managed_account_type_mut()
            .address_pools_mut()
            .remove(0);
        let mut used = pool.addresses()[&0].clone();
        used.state = AddressState::Used;
        let expected = pool.addresses()[&1].address.clone();
        let mut corrupt = pool.addresses()[&2].clone();
        corrupt.index = u32::MAX;
        let pool_type = pool.pool_type();

        let stats = restore_account_address_pools(
            &wallet,
            &mut info,
            vec![entry(
                AccountType::IdentityInvitation,
                pool_type,
                vec![used, corrupt],
            )],
        );

        assert_eq!(stats.routed, 1);
        assert_eq!(stats.dropped, 1);
        assert!(stats.funding_issuance_floors.is_empty());
        let next = info
            .accounts
            .identity_invitation
            .as_mut()
            .expect("managed invitation account")
            .next_address(None)
            .expect("next funding address");
        assert_eq!(next, expected);
    }

    #[test]
    fn should_share_one_gap_fill_budget_across_entries_for_the_same_pool() {
        let (wallet, mut info) = wallet_and_info();
        let mut probe = external_pool(&mut info).clone();
        let first = probe.highest_generated().map_or(0, |h| h + 1) + MAX_RESTORE_GAP_FILL / 2;
        let second = first + 1 + MAX_RESTORE_GAP_FILL / 2 + 1;
        derive_through(&mut probe, &wallet.key_source_for_account(BIP44_0), second)
            .expect("derive the persisted rows");
        let row = |index: u32| vec![probe.addresses()[&index].clone()];

        let stats = restore_account_address_pools(
            &wallet,
            &mut info,
            vec![
                entry(BIP44_0, AddressPoolType::External, row(first)),
                entry(BIP44_0, AddressPoolType::External, row(second)),
            ],
        );

        assert_eq!(
            stats,
            AddressPoolRestoreStats {
                routed: 1,
                dropped: 1,
                ..Default::default()
            }
        );
    }

    #[test]
    fn should_drop_a_pool_whose_account_the_wallet_does_not_hold() {
        let (wallet, mut info) = wallet_and_info();
        let row = external_pool(&mut info).addresses()[&0].clone();

        let stats = restore_account_address_pools(
            &wallet,
            &mut info,
            vec![entry(
                AccountType::CoinJoin {
                    index: ChildIndex::new_const(9),
                },
                AddressPoolType::External,
                vec![row],
            )],
        );

        assert_eq!(
            stats,
            AddressPoolRestoreStats {
                routed: 0,
                dropped: 1,
                ..Default::default()
            }
        );
    }

    #[test]
    fn should_drop_a_pool_whose_type_the_account_lacks() {
        let (wallet, mut info) = wallet_and_info();
        let row = external_pool(&mut info).addresses()[&0].clone();

        let stats = restore_account_address_pools(
            &wallet,
            &mut info,
            vec![entry(BIP44_0, AddressPoolType::AbsentHardened, vec![row])],
        );

        assert_eq!(
            stats,
            AddressPoolRestoreStats {
                routed: 0,
                dropped: 1,
                ..Default::default()
            }
        );
    }

    /// A DashPay payout address reserved for a withdrawal is used whether or
    /// not the withdrawal reached Core, so a lost row of the contact's pool
    /// must not be handed out again after a restart.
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
            .expect("add the contact account");
        let managed = ManagedCoreFundsAccount::from_account(
            wallet
                .accounts
                .account_of_type(account_type)
                .expect("contact account"),
        )
        .expect("managed contact account");
        info.accounts
            .insert_funds_bearing_account(managed)
            .expect("register the managed contact account");
        let key_source = wallet.key_source_for_account(account_type);
        let mut probe = info.accounts.dashpay_external_accounts[&key]
            .managed_account_type()
            .address_pools()[0]
            .clone();
        let lost = probe.highest_generated().map_or(0, |h| h + 1);
        // Used rows through `lost + 1`, then the unused window past them.
        let last = lost + 1 + probe.gap_limit();
        derive_through(&mut probe, &key_source, last).expect("derive the probe rows");
        let rows = (0..=last)
            .filter(|index| *index != lost)
            .map(|index| {
                let mut row = probe.addresses()[&index].clone();
                if index <= lost + 1 {
                    row.state = AddressState::Used;
                }
                row
            })
            .collect();

        restore_account_address_pools(
            &wallet,
            &mut info,
            vec![entry(account_type, probe.pool_type(), rows)],
        );

        // The selection `reserve_contact_payment_address` makes.
        let next = info
            .accounts
            .dashpay_external_accounts
            .get_mut(&key)
            .expect("managed contact account")
            .next_address(Some(&contact_xpub))
            .expect("next payment address");
        assert_eq!(next, probe.addresses()[&(lost + 2)].address);
    }
}

#[cfg(test)]
mod masternode_collateral_load_tests {
    //! A load locks the collateral of the masternodes the manager already
    //! knows, including one whose registration the wallet never processed.

    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex};

    use dashcore::{BlockHash, OutPoint, Transaction};
    use key_wallet::test_utils::TestWalletContext;
    use key_wallet::transaction_checking::{BlockInfo, TransactionContext};
    use key_wallet::wallet::managed_wallet_info::transaction_building::AccountTypePreference;
    use key_wallet::wallet::ManagedWalletInfo;
    use key_wallet::Wallet;

    use crate::changeset::{
        ClientStartState, ClientWalletStartState, IdentityManagerStartState, PersistenceError,
        PlatformWalletChangeSet, PlatformWalletPersistence,
    };
    use crate::masternode::{RegistrationDetails, TrackedMasternode, TrackedMasternodeSnapshot};
    use crate::test_support::{NoopTestEventHandler, MASTERNODE_COLLATERAL_DUFFS};
    use crate::wallet::platform_wallet::WalletId;
    use crate::PlatformWalletManager;

    const SPARE: u64 = 500_000_000;

    /// Hands back one wallet and one tracked masternode, and records the
    /// outpoint locks it is asked to store.
    struct TrackedCollateralPersister {
        wallet: Wallet,
        managed: ManagedWalletInfo,
        tracked: TrackedMasternode,
        stored_locks: Mutex<Vec<(WalletId, BTreeMap<OutPoint, bool>)>>,
    }

    impl PlatformWalletPersistence for TrackedCollateralPersister {
        fn store(
            &self,
            wallet_id: WalletId,
            changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            if let Some(core) = changeset.core {
                if !core.outpoint_locks.is_empty() {
                    self.stored_locks
                        .lock()
                        .expect("stored locks")
                        .push((wallet_id, core.outpoint_locks));
                }
            }
            Ok(())
        }

        fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
            Ok(())
        }

        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            let mut wallets = BTreeMap::new();
            wallets.insert(
                self.wallet.compute_wallet_id(),
                ClientWalletStartState {
                    wallet: self.wallet.clone(),
                    wallet_info: self.managed.clone(),
                    identity_manager: IdentityManagerStartState::default(),
                    unused_asset_locks: BTreeMap::new(),
                    unconfirmed_outgoing_txs: Vec::new(),
                    dashpay_backfill: Default::default(),
                    funding_issuance_floors: Default::default(),
                    recorded_history: Default::default(),
                },
            );
            Ok(ClientStartState {
                wallets,
                ..Default::default()
            })
        }

        fn load_tracked_masternodes(
            &self,
            _network: dashcore::Network,
        ) -> Result<Vec<TrackedMasternode>, PersistenceError> {
            Ok(vec![self.tracked.clone()])
        }
    }

    /// The user tracks a masternode whose collateral sits in this wallet but
    /// whose registration the wallet never processed (funded and signed
    /// elsewhere). After a load the collateral is locked: it is out of the
    /// spendable balance and out of every send's coin selection, and the
    /// lock is stored.
    #[tokio::test]
    async fn should_lock_a_tracked_masternodes_collateral_on_load() {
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

        let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
        let persister = Arc::new(TrackedCollateralPersister {
            wallet: ctx.wallet,
            managed: ctx.managed_wallet,
            tracked,
            stored_locks: Mutex::new(Vec::new()),
        });
        let manager = Arc::new(PlatformWalletManager::new(
            sdk,
            Arc::clone(&persister),
            Arc::new(NoopTestEventHandler) as _,
        ));
        manager
            .load_from_persistor()
            .await
            .expect("the wallet must load");

        let wallet = manager
            .get_wallet(&wallet_id)
            .await
            .expect("the loaded wallet must be registered");
        assert_eq!(
            wallet.locked_outpoints().await.expect("locks"),
            vec![collateral]
        );
        assert_eq!(wallet.balance().locked(), MASTERNODE_COLLATERAL_DUFFS);
        assert_eq!(
            wallet
                .core()
                .pooled_spendable_balance(&[AccountTypePreference::BIP44][..], 0)
                .await
                .expect("pooled balance"),
            SPARE,
            "coin selection sees only the spare coin"
        );
        assert_eq!(
            *persister.stored_locks.lock().expect("stored locks"),
            vec![(wallet_id, BTreeMap::from([(collateral, true)]))],
            "the load stores the lock it made"
        );
    }
}
