//! Wallet creation, registration, and removal on [`PlatformWalletManager`].

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use dash_spv::chain::CheckpointManager;
use dpp::prelude::Identifier;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use key_wallet::wallet::managed_wallet_info::ManagedWalletInfo;
use key_wallet::wallet::Wallet;
use key_wallet::Network;

#[cfg(any(feature = "bls", feature = "eddsa"))]
use crate::changeset::ProviderKeyExtendedPubKey;
use crate::changeset::{
    AccountAddressPoolEntry, AccountRegistrationEntry, ClientWalletStartState, CoreChangeSet,
    PersistenceCapabilities, PlatformAddressChangeSet, PlatformWalletChangeSet,
    PlatformWalletPersistence, PrivateContactRequestsPosition, ProviderKeyAccountEntry,
    WalletMetadataEntry,
};
use crate::error::PlatformWalletError;
use crate::wallet::core::WalletGeneration;
use crate::wallet::mnemonic::parse_mnemonic_any_language;
use crate::wallet::platform_addresses::P2pqkhAddressBook;
use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};
use crate::wallet::PlatformWallet;

use super::PlatformWalletManager;

fn already_registered(wallet_id: WalletId) -> PlatformWalletError {
    PlatformWalletError::WalletAlreadyExists(
        key_wallet_manager::WalletError::WalletExists(wallet_id).to_string(),
    )
}

#[cfg(test)]
pub(crate) type RemoveWalletMidpointHook = Box<
    dyn Fn(
            &WalletId,
            &Arc<WalletGeneration>,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>
        + Send
        + Sync,
>;

#[cfg(test)]
pub(crate) static REMOVE_WALLET_MIDPOINT_HOOK: std::sync::Mutex<Option<RemoveWalletMidpointHook>> =
    std::sync::Mutex::new(None);

impl<P: PlatformWalletPersistence + 'static> PlatformWalletManager<P> {
    /// Create a PlatformWallet from a BIP39 mnemonic phrase and the wallet's
    /// optional BIP-39 passphrase (the "25th word"; `""` for none).
    ///
    /// The mnemonic's language is auto-detected by trying each
    /// supported BIP-39 wordlist in turn (see
    /// [`parse_mnemonic_any_language`]). The passphrase is part of the seed,
    /// so the same phrase with another passphrase is another wallet with
    /// another id, and `""` is the wallet, and the id, this method created
    /// before it took a passphrase. For out-of-band seed material use
    /// [`Self::create_wallet_from_seed_bytes`].
    ///
    /// The passphrase is not kept: the wallet holds no key material once it is
    /// registered, and everything derived later comes from what the host's
    /// mnemonic resolver returns. A host that creates a wallet with a
    /// passphrase must return the same passphrase from its resolver, or the
    /// wallet derives the keys of another wallet.
    ///
    /// `birth_height_override` controls SPV's compact-filter scan
    /// window for the new wallet. `None` (the default for fresh
    /// wallets) resolves the birth height from SPV's current
    /// confirmed header tip, so the scan window is `[H_now, ∞)` and
    /// anything funded before init is invisible — **but** when SPV is
    /// not running yet or header state is unavailable (e.g. wallet
    /// created before the SPV client is started), it falls back to
    /// the latest network checkpoint height, keeping the scan near
    /// the chain head instead of rescanning from genesis. `Some(0)`
    /// always requests a full historical scan from genesis (use
    /// sparingly — expensive on long-lived chains, but required when
    /// an address may have received funds before the wallet was first
    /// registered). `Some(h)` pins the scan start to a specific block
    /// height, useful when a known funding block is on record.
    pub async fn create_wallet_from_mnemonic(
        &self,
        mnemonic_phrase: &str,
        passphrase: &str,
        network: Network,
        accounts: WalletAccountCreationOptions,
        birth_height_override: Option<u32>,
    ) -> Result<Arc<PlatformWallet>, PlatformWalletError> {
        // Built from the seed, not with `Wallet::from_mnemonic`: key-wallet's
        // mnemonic wallet always derives without a passphrase. Both read the
        // same root key off the same seed, so `""` keeps its id and accounts.
        //
        // The seed is wiped here, before registration: nothing after this
        // block needs it, and registration awaits.
        let wallet = {
            let seed = parse_mnemonic_any_language(mnemonic_phrase)
                .map_err(|e| {
                    PlatformWalletError::WalletCreation(format!("Invalid mnemonic: {}", e))
                })?
                .to_seed(passphrase);
            Wallet::from_seed_bytes(*seed, network, accounts).map_err(|e| {
                PlatformWalletError::WalletCreation(format!(
                    "Failed to create wallet from mnemonic: {}",
                    e
                ))
            })?
        };
        self.register_wallet(wallet, birth_height_override).await
    }

    /// Create a PlatformWallet from raw seed bytes, initialize persisted
    /// state, register it with the manager and return an `Arc` handle.
    pub async fn create_wallet_from_seed_bytes(
        &self,
        network: Network,
        seed_bytes: &[u8; 64],
        accounts: WalletAccountCreationOptions,
        birth_height_override: Option<u32>,
    ) -> Result<Arc<PlatformWallet>, PlatformWalletError> {
        let seed = zeroize::Zeroizing::new(*seed_bytes);
        let wallet = Wallet::from_seed_bytes(*seed, network, accounts).map_err(|e| {
            PlatformWalletError::WalletCreation(format!(
                "Failed to create wallet from seed bytes: {}",
                e
            ))
        })?;
        self.register_wallet(wallet, birth_height_override).await
    }

    #[allow(clippy::type_complexity)]
    async fn register_wallet(
        &self,
        mut wallet: Wallet,
        birth_height_override: Option<u32>,
    ) -> Result<Arc<PlatformWallet>, PlatformWalletError> {
        let birth_height: u32 = match birth_height_override {
            Some(h) => h,
            None => {
                let tip = self
                    .spv_manager
                    .sync_progress()
                    .await
                    .and_then(|p| p.headers().ok().map(|h| h.tip_height()))
                    .unwrap_or(0);
                if tip > 0 {
                    tip
                } else {
                    CheckpointManager::for_network(self.sdk.network)
                        .checkpoints()
                        .last()
                        .map(|checkpoint| checkpoint.height())
                        .unwrap_or(0)
                }
            }
        };

        let mut wallet_info = ManagedWalletInfo::from_wallet(&wallet, birth_height);

        let registration_wallet_id = wallet.compute_wallet_id();
        let generation = Arc::new(WalletGeneration::with_fences(
            self.in_broadcast_fences_for(&registration_wallet_id),
        ));

        let account_specs: Vec<(
            key_wallet::account::AccountType,
            key_wallet::bip32::ExtendedPubKey,
        )> = wallet
            .accounts
            .all_accounts()
            .iter()
            .map(|a| (a.account_type, a.account_xpub))
            .collect();
        #[allow(unused_mut)]
        let mut provider_key_account_registrations: Vec<ProviderKeyAccountEntry> = Vec::new();
        #[cfg(feature = "bls")]
        if let Some(bls) = wallet
            .accounts
            .bls_account_of_type(key_wallet::account::AccountType::ProviderOperatorKeys)
        {
            provider_key_account_registrations.push(ProviderKeyAccountEntry {
                account_type: key_wallet::account::AccountType::ProviderOperatorKeys,
                extended_public_key: ProviderKeyExtendedPubKey::Bls(bls.bls_public_key.clone()),
            });
        }
        #[cfg(feature = "eddsa")]
        if let Some(eddsa) = wallet
            .accounts
            .eddsa_account_of_type(key_wallet::account::AccountType::ProviderPlatformKeys)
        {
            let derived_platform_node_keys =
                crate::wallet::provider_key_at_index::derive_platform_node_public_keys(
                    &wallet,
                    wallet.network,
                    crate::wallet::provider_key_at_index::PLATFORM_NODE_KEY_PREDERIVE_COUNT,
                )
                .unwrap_or_else(|e| {
                    tracing::warn!(
                        error = %e,
                        "failed to pre-derive platform-node keys at registration; \
                         the Node Keys screen will fall back to the resolver path"
                    );
                    Vec::new()
                });
            if let Err(e) = crate::wallet::provider_key_at_index::populate_platform_node_pool(
                &mut wallet_info,
                &derived_platform_node_keys,
                wallet.network,
            ) {
                tracing::warn!(
                    error = %e,
                    "failed to populate the managed platform-node pool at registration; \
                     the Node Keys screen will fall back to the resolver path"
                );
            }
            provider_key_account_registrations.push(ProviderKeyAccountEntry {
                account_type: key_wallet::account::AccountType::ProviderPlatformKeys,
                extended_public_key: ProviderKeyExtendedPubKey::EdDSA(
                    eddsa.ed25519_public_key.clone(),
                ),
            });
        }
        let mut address_snapshots: Vec<(
            key_wallet::account::AccountType,
            Vec<(
                key_wallet::managed_account::address_pool::AddressPoolType,
                Vec<key_wallet::AddressInfo>,
            )>,
        )> = wallet_info
            .all_managed_accounts()
            .iter()
            .map(|managed| {
                let account_type = managed.managed_account_type().to_account_type();
                let pools = managed
                    .managed_account_type()
                    .address_pools()
                    .iter()
                    .map(|pool| {
                        let infos: Vec<key_wallet::AddressInfo> =
                            pool.addresses().values().cloned().collect();
                        (pool.pool_type(), infos)
                    })
                    .collect();
                (account_type, pools)
            })
            .collect();

        // Platform payment (DIP-17) accounts sit in their own
        // collection and each owns a single `AddressPool`. Snapshot
        // them here so the Storage Explorer can show them under the
        // PlatformPayment account row alongside core pools.
        for managed in wallet_info.all_platform_payment_managed_accounts() {
            let account_type = key_wallet::account::AccountType::PlatformPayment {
                account: managed.account,
                key_class: managed.key_class,
            };
            let pool = &managed.addresses;
            let infos: Vec<key_wallet::AddressInfo> = pool.addresses().values().cloned().collect();
            address_snapshots.push((account_type, vec![(pool.pool_type(), infos)]));
        }

        let wallet_group_id = wallet
            .root_extended_pub_key_cow()
            .map(|root| Wallet::compute_wallet_id_from_root_extended_pub_key(&root, None))
            .unwrap_or(wallet.wallet_id);

        let mut platform_info = PlatformWalletInfo {
            observed_input_conflicts: Default::default(),
            finalized_spends: Default::default(),
            core_wallet: wallet_info,
            generation: Arc::clone(&generation),
            identity_manager: crate::wallet::identity::IdentityManager::new(),
            tracked_asset_locks: std::collections::BTreeMap::new(),
            dpns_name_states: std::collections::BTreeMap::new(),
            dashpay_backfill: Default::default(),
            rewind_barrier: Default::default(),
            tracked_collaterals: Default::default(),
            funding_issuance_floors: Default::default(),
        };
        let registration_locks = platform_info.lock_known_masternode_collaterals(
            &self.tracked_masternodes_service().known_collaterals(),
        );

        let stores_p2pqkh_addresses = self
            .persister
            .persistence_capabilities()
            .contains(PersistenceCapabilities::PLATFORM_P2PQKH_ADDRESSES);
        let p2pqkh_addresses = if stores_p2pqkh_addresses {
            P2pqkhAddressBook::derive_for_wallet(&wallet).unwrap_or_else(|e| {
                tracing::warn!(
                    error = %e,
                    "failed to derive the wallet's first P2PQKH addresses at registration; \
                     it derives them when it is handed its seed"
                );
                Default::default()
            })
        } else {
            P2pqkhAddressBook::default()
        };

        wallet.downgrade_to_external_signable();

        {
            let wm = self.wallet_manager.read().await;
            if wm.get_wallet_info(&registration_wallet_id).is_some() {
                return Err(already_registered(registration_wallet_id));
            }
        }

        let load_persister: Arc<dyn PlatformWalletPersistence> = Arc::clone(&self.persister) as _;
        let (mut persisted_platform_addresses, mut host_wallets, retained_markers) =
            match super::run_blocking_load(move || load_persister.load()).await {
                Ok(crate::changeset::ClientStartState {
                    platform_addresses,
                    wallets,
                    retained_private_contact_scan_states,
                    ..
                }) => {
                    let retained_markers = retained_private_payment_markers(
                        registration_wallet_id,
                        &wallets,
                        &retained_private_contact_scan_states,
                    );
                    (
                        platform_addresses,
                        wallets
                            .into_iter()
                            .map(|(id, state)| {
                                (
                                    id,
                                    (
                                        state.wallet_info.metadata.synced_height,
                                        state.dashpay_backfill,
                                    ),
                                )
                            })
                            .collect::<std::collections::BTreeMap<
                                WalletId,
                                (u32, crate::changeset::DashPayBackfillRecord),
                            >>(),
                        retained_markers,
                    )
                }
                Err(e) => {
                    tracing::error!(
                        wallet_id = %hex::encode(registration_wallet_id),
                        transient = e.is_transient(),
                        error = %e,
                        "failed to load persisted wallet state; \
                         registration aborted before the wallet was registered"
                    );
                    return Err(PlatformWalletError::from_load_failure(e));
                }
            };

        // Lock cursors before the manager. Seed and settle backfill before publishing to SPV. A
        // predecessor may have committed after the snapshot: its durable cursor wins even if the
        // snapshot has no row. Carry a lower in-memory cursor as a reset in the inherited epoch.
        //
        // Keep coverage only for receival accounts this wallet actually watches. A predecessor
        // could publish, store coverage and disappear after our read, so a cursor entry also
        // requires settling the record. Otherwise a restart can restore unwatched accounts
        // beside an advanced cursor (dashpay/platform#4302).
        platform_info
            .identity_manager
            .retain_private_payment_markers(retained_markers);
        let created_cursor = platform_info.core_wallet.metadata.synced_height;
        let (snapshot_cursor, mut host_backfill) =
            match host_wallets.remove(&registration_wallet_id) {
                Some((cursor, record)) => (Some(cursor), record),
                None => (None, Default::default()),
            };
        let dropped = super::retain_coverage_for_held_accounts(
            &mut host_backfill,
            &platform_info.core_wallet,
        );
        let wallet_id = {
            let mut durable_cursors = self.durable_cursors.lock().await;
            if self
                .wallet_manager
                .read()
                .await
                .get_wallet_info(&registration_wallet_id)
                .is_some()
            {
                return Err(already_registered(registration_wallet_id));
            }
            let host_backfill = self.settle_published_backfill(
                &mut durable_cursors,
                registration_wallet_id,
                host_backfill,
                dropped,
                created_cursor,
                snapshot_cursor.unwrap_or(created_cursor),
            )?;
            let mut wm = self.wallet_manager.write().await;
            let wallet_id = wm
                .insert_wallet(wallet, platform_info)
                .map_err(|e| match e {
                    key_wallet_manager::WalletError::WalletExists(id) => already_registered(id),
                    other => PlatformWalletError::WalletCreation(format!(
                        "Failed to register wallet in WalletManager: {}",
                        other
                    )),
                })?;
            let host_cursor = durable_cursors
                .get(&wallet_id)
                .map(|entry| entry.height)
                .or(snapshot_cursor)
                .unwrap_or(created_cursor);
            self.inherit_rewind_barrier(&mut wm, &wallet_id);
            if let Some(info) = wm.get_wallet_info_mut(&wallet_id) {
                info.dashpay_backfill = host_backfill;
                if created_cursor < host_cursor {
                    let epoch = info.rewind_barrier.epoch();
                    info.dashpay_backfill.owe_cursor(created_cursor, epoch);
                }
            }
            durable_cursors
                .entry(wallet_id)
                .or_insert(crate::changeset::DurableCursor::at(host_cursor));
            wallet_id
        };

        // `insert_wallet` recomputes the id from the (now external-signable)
        // wallet. The two agree by construction — the downgrade flips only the
        // wallet TYPE, and the type's own branch returns the same stamped
        // network-scoped digest — but the fence map is safety state, so a
        // divergence must not silently key it under an id nothing will look up.
        // Alias the same `Arc` under the authoritative id instead: one map,
        // reachable either way.
        debug_assert_eq!(
            wallet_id, registration_wallet_id,
            "the registered wallet id must match the id the fence map was keyed by"
        );
        if wallet_id != registration_wallet_id {
            tracing::error!(
                registered = %hex::encode(wallet_id),
                fenced_as = %hex::encode(registration_wallet_id),
                "wallet id changed across registration; aliasing the in-broadcast \
                 fence map under both"
            );
            let fences = self.in_broadcast_fences_for(&registration_wallet_id);
            self.in_broadcast_fences
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(wallet_id, fences);
        }

        let persisted_platform_addresses = persisted_platform_addresses.remove(&wallet_id);

        let mut registration_changeset = PlatformWalletChangeSet {
            wallet_metadata: Some(WalletMetadataEntry {
                network: self.sdk.network,
                wallet_group_id,
                birth_height,
            }),
            account_registrations: account_specs
                .iter()
                .map(|(account_type, account_xpub)| AccountRegistrationEntry {
                    account_type: *account_type,
                    account_xpub: *account_xpub,
                })
                .collect(),
            provider_key_account_registrations,
            core: (!registration_locks.is_empty()).then(|| CoreChangeSet {
                outpoint_locks: registration_locks
                    .into_iter()
                    .map(|outpoint| (outpoint, true))
                    .collect(),
                ..CoreChangeSet::default()
            }),
            platform_addresses: (!p2pqkh_addresses.is_empty()).then(|| PlatformAddressChangeSet {
                p2pqkh_addresses: p2pqkh_addresses.entries(wallet_id),
                ..Default::default()
            }),
            ..Default::default()
        };

        for (account_type, pools) in &address_snapshots {
            for (pool_type, infos) in pools {
                if infos.is_empty() {
                    continue;
                }
                registration_changeset
                    .account_address_pools
                    .push(AccountAddressPoolEntry {
                        account_type: *account_type,
                        pool_type: *pool_type,
                        addresses: infos.clone(),
                    });
            }
        }

        if let Err(e) = self.persister.store(wallet_id, registration_changeset) {
            tracing::error!(
                wallet_id = %hex::encode(wallet_id),
                transient = e.is_transient(),
                error = %e,
                "failed to persist wallet registration changeset"
            );
            let mut wm = self.wallet_manager.write().await;
            if let Err(remove_err) = self.remove_from_wallet_manager(&mut wm, &wallet_id) {
                tracing::warn!(
                    wallet_id = %hex::encode(wallet_id),
                    error = %remove_err,
                    "rollback: remove_wallet failed while unwinding a failed wallet registration"
                );
            }
            return Err(PlatformWalletError::from_store_failure(&*self.persister, e));
        }

        // Build the PlatformWallet handle.
        let broadcaster = Arc::new(crate::broadcaster::SpvBroadcaster::new(Arc::clone(
            &self.spv_manager,
        )));

        let persister_dyn: Arc<dyn PlatformWalletPersistence> = Arc::clone(&self.persister) as _;
        let platform_wallet = PlatformWallet::new(
            Arc::clone(&self.sdk),
            wallet_id,
            Arc::clone(&self.wallet_manager),
            generation,
            Arc::clone(&self.lock_notify),
            persister_dyn,
            broadcaster,
            Arc::clone(&self.sync_fault),
            Arc::clone(&self.durable_cursors),
            #[cfg(feature = "shielded")]
            Arc::clone(&self.shielded_coordinator),
        );

        platform_wallet
            .platform()
            .hold_p2pqkh_addresses(&p2pqkh_addresses);

        if let Some(persisted) = persisted_platform_addresses {
            if let Err(e) = platform_wallet
                .platform()
                .initialize_from_persisted(persisted)
                .await
            {
                tracing::error!(
                    wallet_id = %hex::encode(wallet_id),
                    error = %e,
                    "failed to restore persisted platform-address state"
                );
                let mut wm = self.wallet_manager.write().await;
                if let Err(remove_err) = self.remove_from_wallet_manager(&mut wm, &wallet_id) {
                    tracing::warn!(
                        wallet_id = %hex::encode(wallet_id),
                        error = %remove_err,
                        "rollback: remove_wallet failed while unwinding a failed wallet setup"
                    );
                }
                return Err(PlatformWalletError::from_restore_failure(e));
            }
        } else {
            platform_wallet.platform().initialize().await;
        }

        let platform_wallet = Arc::new(platform_wallet);

        #[cfg(feature = "shielded")]
        self.hold_or_restore_private_payments(&platform_wallet)
            .await;

        self.wallets.rcu(|wallets| {
            let mut wallets = std::collections::BTreeMap::clone(wallets);
            wallets.insert(wallet_id, Arc::clone(&platform_wallet));
            wallets
        });
        #[cfg(feature = "shielded")]
        self.restore_private_payments_configured_since(&platform_wallet)
            .await;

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

        Ok(platform_wallet)
    }

    /// Remove a wallet from the manager.
    ///
    /// Runs under the removed generation's lifecycle gate — see
    /// [`remove_wallet_with_teardown`](Self::remove_wallet_with_teardown), of
    /// which this is the no-extra-teardown case, also for what dropping the
    /// future part way leaves behind.
    pub async fn remove_wallet(
        &self,
        wallet_id: &WalletId,
    ) -> Result<Arc<PlatformWallet>, PlatformWalletError> {
        self.remove_wallet_with_teardown(wallet_id, |_| {}).await
    }

    /// Remove one wallet generation and run `tear_down` under its exclusive lifecycle gate.
    ///
    /// The synchronous callback can sweep signed-payment tokens and finalized transaction handles
    /// before another payment can use them. Both the callback and return value refer to the
    /// generation validated under the gate, never a replacement registered under the same ID.
    ///
    /// # Lock order
    ///
    /// Look up the gate, release the directory guard, then acquire the generation gate **before**
    /// manager locks. Payment operations use the same order. Registration does not take the old
    /// gate: it can publish a new generation between removal from the inner manager and removal
    /// from the public directory. Only remove the directory entry if it still names the old
    /// generation. The shielded coordinator detaches by ID; a new registration has not yet bound
    /// its shielded accounts.
    ///
    /// # Cancellation
    ///
    /// Drive the returned future to completion. Dropped part way, it leaves the wallet partly
    /// removed: its pending operations may be gone and its shielded accounts detached while it is
    /// still registered. Calling this again finishes the removal; do not go on using the wallet.
    pub async fn remove_wallet_with_teardown<F>(
        &self,
        wallet_id: &WalletId,
        tear_down: F,
    ) -> Result<Arc<PlatformWallet>, PlatformWalletError>
    where
        F: FnOnce(&Arc<PlatformWallet>),
    {
        let (removed, _teardown) = loop {
            let candidate = {
                let wallets = self.wallets.load();
                match wallets.get(wallet_id) {
                    None => {
                        return Err(PlatformWalletError::WalletNotFound(hex::encode(wallet_id)))
                    }
                    Some(wallet) => Arc::clone(wallet),
                }
            };
            let guard = candidate.generation().teardown_guard().await;
            let still_current = {
                let wallets = self.wallets.load();
                wallets
                    .get(wallet_id)
                    .is_some_and(|wallet| Arc::ptr_eq(wallet.generation(), candidate.generation()))
            };
            if still_current {
                break (candidate, guard);
            }
            drop(guard);
        };
        let generation = Arc::clone(removed.generation());

        // The wallet's pending operations go first, before anything is torn
        // down, so that a store that cannot remove them refuses the removal
        // with the wallet intact: a record left behind would outlive the
        // wipe and hold its intent key against a wallet re-created under the
        // same id. The teardown gate held here excludes every send of this
        // generation, so none of its operations is being dispatched, and one
        // that started before the gate finds its record gone and sends
        // nothing. Like the other id-keyed cleanup below, this runs before
        // the id is freed, so it cannot take a re-created wallet's records.
        self.outbox
            .purge_wallet(*wallet_id)
            .map_err(|error| PlatformWalletError::PendingOperationStore(error.to_string()))?;

        let owned_identity_ids: Vec<dpp::prelude::Identifier> = {
            let wm = self.wallet_manager.read().await;
            match wm.get_wallet_info(wallet_id) {
                Some(info) => info
                    .identity_manager
                    .wallet_identities
                    .get(wallet_id)
                    .map(|inner| {
                        use dpp::identity::accessors::IdentityGettersV0;
                        inner
                            .values()
                            .map(|managed| managed.identity.id())
                            .collect()
                    })
                    .unwrap_or_default(),
                None => Vec::new(),
            }
        };

        // Detach the wallet's shielded state from the network
        // coordinator. After the Phase-2b refactor the coordinator
        // owns the per-`SubwalletId` viewing-key registry and the
        // per-wallet `WalletPersister`; without this call a deleted
        // wallet's shielded notes keep getting fetched,
        // trial-decrypted, and re-persisted through the stale
        // persister on the next `coordinator.sync()` pass —
        // resurrecting private shielded history on disk after the
        // host believed the wallet was gone. Drops the registry +
        // persister entries and the per-subwallet store state.
        //
        // The handle is marked detached first: a caller that resolved
        // this wallet before the removal can still be inside a bind
        // (the seed-backed path resolves a mnemonic through the host,
        // so it may take arbitrarily long), and its registration would
        // otherwise land after the unregister below and resurrect
        // exactly the state this call exists to drop. The flag is read
        // inside the coordinator's install transaction, which the
        // unregister also takes, so the two cannot interleave.
        // Unconditional: a removal with no coordinator yet has nothing
        // to unregister, but the handle must still be barred from
        // binding onto one a later `configure_shielded` installs.
        //
        // Inside the shielded admission protocol, in its lock order after
        // the generation gate: the wallet's `shield_guard`, then a shared
        // admission, both held to the end of the removal. Every shielded
        // persist path of the handle checks the detached flag under those
        // same locks before it writes, so each write either lands before
        // this returns (and the host's deletion after it removes it) or is
        // refused. The admission is the removal one, granted while a host
        // wipe is pending: deleting a wallet is not what a pending wipe
        // guards against.
        #[cfg(feature = "shielded")]
        let _shield_guard = Arc::clone(&removed.shield_guard).lock_owned().await;
        #[cfg(feature = "shielded")]
        let coordinator = self.shielded_coordinator().await;
        #[cfg(feature = "shielded")]
        let _admission = match coordinator.as_ref() {
            Some(coordinator) => Some(coordinator.admit_removal().await),
            None => None,
        };
        #[cfg(feature = "shielded")]
        removed.mark_shielded_detached();
        #[cfg(feature = "shielded")]
        if let Some(coordinator) = coordinator.as_ref() {
            coordinator.unregister_wallet(*wallet_id).await;
        }

        for identity_id in &owned_identity_ids {
            self.identity_sync_manager
                .unregister_identity(identity_id)
                .await;
        }

        {
            let mut wm = self.wallet_manager.write().await;
            let late_identity_count = wm
                .get_wallet_info(wallet_id)
                .and_then(|info| info.identity_manager.wallet_identities.get(wallet_id))
                .map(|inner| inner.len())
                .unwrap_or(0)
                .saturating_sub(owned_identity_ids.len());
            if late_identity_count > 0 {
                tracing::warn!(
                    wallet_id = %hex::encode(wallet_id),
                    late_identity_count,
                    "remove_wallet: identities were added while the wallet was being removed; \
                     their identity-sync rows are left for the next launch to reconcile"
                );
            }
            self.forget_txo_reconcile(wallet_id);
            if let Err(e) = self.remove_from_wallet_manager(&mut wm, wallet_id) {
                tracing::warn!(
                    wallet_id = %hex::encode(wallet_id),
                    error = %e,
                    "remove_wallet: inner wallet-manager removal failed (state may be inconsistent)"
                );
            }
        }

        #[cfg(test)]
        {
            let pending = REMOVE_WALLET_MIDPOINT_HOOK
                .lock()
                .expect("remove-wallet midpoint hook mutex")
                .as_ref()
                .map(|hook| hook(wallet_id, &generation));
            if let Some(rendezvous) = pending {
                rendezvous.await;
            }
        }

        {
            let entry_is_ours = std::cell::Cell::new(false);
            self.wallets.rcu(|wallets| {
                let ours = wallets
                    .get(wallet_id)
                    .is_some_and(|wallet| Arc::ptr_eq(wallet.generation(), &generation));
                entry_is_ours.set(ours);
                if ours {
                    let mut next = std::collections::BTreeMap::clone(wallets);
                    next.remove(wallet_id);
                    Arc::new(next)
                } else {
                    Arc::clone(wallets)
                }
            });
            if !entry_is_ours.get() {
                tracing::warn!(
                    wallet_id = %hex::encode(wallet_id),
                    "remove_wallet: a new generation was registered under this id while the \
                     previous one was being removed; leaving the new registration in place"
                );
            }
        }

        tear_down(&removed);

        Ok(removed)
    }
}

pub(super) fn retained_private_payment_markers(
    wallet_id: WalletId,
    wallets: &BTreeMap<WalletId, ClientWalletStartState>,
    retained: &BTreeMap<WalletId, BTreeMap<Identifier, PrivateContactRequestsPosition>>,
) -> BTreeSet<Identifier> {
    let held = wallets
        .get(&wallet_id)
        .into_iter()
        .flat_map(|state| state.identity_manager.wallet_identities.values())
        .flat_map(|identities| identities.values())
        .filter(|managed| managed.dashpay().private_payments_unresolved())
        .map(|managed| managed.id());
    let kept = retained
        .get(&wallet_id)
        .into_iter()
        .flat_map(|records| records.iter())
        .filter(|(_, record)| record.private_payments_unresolved)
        .map(|(owner, _)| *owner);
    held.chain(kept).collect()
}

#[cfg(test)]
mod scoped_wallet_id_tests {
    use key_wallet::mnemonic::Mnemonic;
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;
    use key_wallet::wallet::Wallet;
    use key_wallet::Network;

    const TEST_MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon \
         abandon abandon abandon abandon abandon about";

    fn wallet_id_for(network: Network) -> [u8; 32] {
        let mnemonic = Mnemonic::from_phrase(TEST_MNEMONIC).expect("valid test mnemonic");
        let wallet =
            Wallet::from_mnemonic(mnemonic, network, WalletAccountCreationOptions::Default)
                .expect("wallet construction");
        wallet.wallet_id
    }

    fn wallet_group_id_for(network: Network) -> [u8; 32] {
        let mnemonic = Mnemonic::from_phrase(TEST_MNEMONIC).expect("valid test mnemonic");
        let wallet =
            Wallet::from_mnemonic(mnemonic, network, WalletAccountCreationOptions::Default)
                .expect("wallet construction");
        wallet
            .root_extended_pub_key_cow()
            .map(|root| Wallet::compute_wallet_id_from_root_extended_pub_key(&root, None))
            .unwrap_or(wallet.wallet_id)
    }

    #[test]
    fn same_mnemonic_yields_distinct_ids_per_network() {
        let mainnet = wallet_id_for(Network::Mainnet);
        let testnet = wallet_id_for(Network::Testnet);
        let devnet = wallet_id_for(Network::Devnet);
        let regtest = wallet_id_for(Network::Regtest);

        let all = [mainnet, testnet, devnet, regtest];
        for i in 0..all.len() {
            for j in (i + 1)..all.len() {
                assert_ne!(
                    all[i], all[j],
                    "wallet ids for two different networks must differ \
                     (index {i} vs {j}) — scoped-id regression"
                );
            }
        }
    }

    #[test]
    fn same_mnemonic_same_network_is_stable() {
        for network in [
            Network::Mainnet,
            Network::Testnet,
            Network::Devnet,
            Network::Regtest,
        ] {
            assert_eq!(
                wallet_id_for(network),
                wallet_id_for(network),
                "wallet id must be stable across re-derivation for {network:?}"
            );
        }
    }

    #[test]
    fn group_id_is_network_independent_and_differs_from_scoped_id() {
        let g_main = wallet_group_id_for(Network::Mainnet);
        let g_test = wallet_group_id_for(Network::Testnet);
        let g_dev = wallet_group_id_for(Network::Devnet);
        let g_reg = wallet_group_id_for(Network::Regtest);

        // Same seed → identical group id across every network.
        assert_eq!(g_main, g_test, "group id must not depend on network");
        assert_eq!(g_main, g_dev, "group id must not depend on network");
        assert_eq!(g_main, g_reg, "group id must not depend on network");

        // …but the group id is NOT the scoped id (else grouping siblings
        // by it would degenerate to the per-network id and miss them).
        assert_ne!(
            g_main,
            wallet_id_for(Network::Mainnet),
            "group id must differ from the network-scoped id"
        );
    }
}

#[cfg(test)]
mod register_wallet_duplicate_tests;

#[cfg(test)]
mod persister_error_tests;

#[cfg(test)]
mod remove_versus_recreate_tests;
