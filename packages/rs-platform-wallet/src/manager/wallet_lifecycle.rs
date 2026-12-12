//! Wallet creation, registration, and removal on [`PlatformWalletManager`].

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
#[cfg(test)]
use std::future::Future;
#[cfg(test)]
use std::pin::Pin;
use std::sync::Arc;
#[cfg(test)]
use std::sync::Mutex;

use dash_spv::chain::CheckpointManager;
use dashcore::OutPoint;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::prelude::Identifier;
use key_wallet::account::AccountType;
use key_wallet::bip32::ExtendedPubKey;
use key_wallet::managed_account::address_pool::AddressPoolType;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use key_wallet::wallet::managed_wallet_info::ManagedWalletInfo;
use key_wallet::wallet::Wallet;
use key_wallet::{AddressInfo, Network};
use key_wallet_manager::WalletError;
use zeroize::Zeroizing;

use crate::broadcaster::SpvBroadcaster;
#[cfg(any(feature = "bls", feature = "eddsa"))]
use crate::changeset::ProviderKeyExtendedPubKey;
use crate::changeset::{
    AccountAddressPoolEntry, AccountRegistrationEntry, ClientStartState, ClientWalletStartState,
    CoreChangeSet, DashPayBackfillRecord, PersistenceCapabilities, PlatformAddressChangeSet,
    PlatformAddressSyncStartState, PlatformWalletChangeSet, PlatformWalletPersistence,
    PrivateContactRequestsPosition, ProviderKeyAccountEntry, WalletMetadataEntry,
};
use crate::error::PlatformWalletError;
use crate::util::lock_unpoisoned;
use crate::wallet::core::WalletGeneration;
use crate::wallet::mnemonic::parse_mnemonic_any_language;
use crate::wallet::platform_addresses::P2pqkhAddressBook;
use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};
#[cfg(feature = "eddsa")]
use crate::wallet::provider_key_at_index::{
    derive_platform_node_public_keys, populate_platform_node_pool,
    PLATFORM_NODE_KEY_PREDERIVE_COUNT,
};
use crate::wallet::PlatformWallet;

use super::{run_blocking_load, PlatformWalletManager};

fn already_registered(wallet_id: WalletId) -> PlatformWalletError {
    PlatformWalletError::WalletAlreadyExists(WalletError::WalletExists(wallet_id).to_string())
}

/// Test-only rendezvous fired inside [`PlatformWalletManager::remove_wallet_with_teardown`]
/// between the inner-manager removal and the public-map removal.
#[cfg(test)]
pub(crate) type RemoveWalletMidpointHook =
    Box<dyn Fn(&WalletId) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

#[cfg(test)]
pub(crate) static REMOVE_WALLET_MIDPOINT_HOOK: Mutex<Option<RemoveWalletMidpointHook>> =
    Mutex::new(None);

type PreRegistrationState = (
    BTreeMap<WalletId, PlatformAddressSyncStartState>,
    BTreeMap<WalletId, (u32, DashPayBackfillRecord)>,
    BTreeSet<Identifier>,
);

type PoolAddressSnapshot = (AddressPoolType, Vec<AddressInfo>);
type AccountAddressSnapshot = (AccountType, Vec<PoolAddressSnapshot>);

struct RegistrationMaterial {
    account_specs: Vec<(AccountType, ExtendedPubKey)>,
    provider_key_account_registrations: Vec<ProviderKeyAccountEntry>,
    address_snapshots: Vec<AccountAddressSnapshot>,
    wallet_group_id: WalletId,
}

impl<P: PlatformWalletPersistence + 'static> PlatformWalletManager<P> {
    /// Create a [`PlatformWallet`] from a BIP-39 mnemonic phrase (auto-detecting
    /// wordlist language via [`parse_mnemonic_any_language`]).
    ///
    /// `birth_height_override`: `None` uses SPV's confirmed header tip (falling
    /// back to the latest network checkpoint); `Some(0)` requests a full scan
    /// from genesis; `Some(h)` pins the scan start to height `h`.
    pub async fn create_wallet_from_mnemonic(
        &self,
        mnemonic_phrase: &str,
        network: Network,
        accounts: WalletAccountCreationOptions,
        birth_height_override: Option<u32>,
    ) -> Result<Arc<PlatformWallet>, PlatformWalletError> {
        let mnemonic = parse_mnemonic_any_language(mnemonic_phrase)
            .map_err(|e| PlatformWalletError::WalletCreation(format!("Invalid mnemonic: {}", e)))?;
        let wallet = Wallet::from_mnemonic(mnemonic, network, accounts).map_err(|e| {
            PlatformWalletError::WalletCreation(format!(
                "Failed to create wallet from mnemonic: {}",
                e
            ))
        })?;
        self.register_wallet(wallet, birth_height_override).await
    }

    /// Create a [`PlatformWallet`] from raw 64-byte seed material.
    ///
    /// See [`Self::create_wallet_from_mnemonic`] for `birth_height_override` semantics.
    pub async fn create_wallet_from_seed_bytes(
        &self,
        network: Network,
        seed_bytes: &[u8; 64],
        accounts: WalletAccountCreationOptions,
        birth_height_override: Option<u32>,
    ) -> Result<Arc<PlatformWallet>, PlatformWalletError> {
        let seed = Zeroizing::new(*seed_bytes);
        let wallet = Wallet::from_seed_bytes(*seed, network, accounts).map_err(|e| {
            PlatformWalletError::WalletCreation(format!(
                "Failed to create wallet from seed bytes: {}",
                e
            ))
        })?;
        self.register_wallet(wallet, birth_height_override).await
    }

    async fn resolve_birth_height(&self, birth_height_override: Option<u32>) -> u32 {
        if let Some(h) = birth_height_override {
            return h;
        }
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

    fn snapshot_registration_material(
        wallet: &Wallet,
        wallet_info: &mut ManagedWalletInfo,
    ) -> RegistrationMaterial {
        let account_specs = wallet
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
            .bls_account_of_type(AccountType::ProviderOperatorKeys)
        {
            provider_key_account_registrations.push(ProviderKeyAccountEntry {
                account_type: AccountType::ProviderOperatorKeys,
                extended_public_key: ProviderKeyExtendedPubKey::Bls(bls.bls_public_key.clone()),
            });
        }
        #[cfg(feature = "eddsa")]
        if let Some(eddsa) = wallet
            .accounts
            .eddsa_account_of_type(AccountType::ProviderPlatformKeys)
        {
            // Pre-derive Ed25519 platform-node keys while the wallet is still
            // seed-bearing (SLIP-10 is hardened-only). Failures are non-fatal.
            let derived = derive_platform_node_public_keys(
                wallet,
                wallet.network,
                PLATFORM_NODE_KEY_PREDERIVE_COUNT,
            )
            .unwrap_or_else(|e| {
                tracing::warn!(
                    error = %e,
                    "failed to pre-derive platform-node keys at registration; \
                     the Node Keys screen will fall back to the resolver path"
                );
                Vec::new()
            });
            if let Err(e) = populate_platform_node_pool(wallet_info, &derived, wallet.network) {
                tracing::warn!(
                    error = %e,
                    "failed to populate the managed platform-node pool at registration; \
                     the Node Keys screen will fall back to the resolver path"
                );
            }
            provider_key_account_registrations.push(ProviderKeyAccountEntry {
                account_type: AccountType::ProviderPlatformKeys,
                extended_public_key: ProviderKeyExtendedPubKey::EdDSA(
                    eddsa.ed25519_public_key.clone(),
                ),
            });
        }

        let mut address_snapshots: Vec<_> = wallet_info
            .all_managed_accounts()
            .iter()
            .map(|managed| {
                let account_type = managed.managed_account_type().to_account_type();
                let pools = managed
                    .managed_account_type()
                    .address_pools()
                    .iter()
                    .map(|pool| {
                        (
                            pool.pool_type(),
                            pool.addresses().values().cloned().collect(),
                        )
                    })
                    .collect();
                (account_type, pools)
            })
            .collect();

        for managed in wallet_info.all_platform_payment_managed_accounts() {
            let account_type = AccountType::PlatformPayment {
                account: managed.account,
                key_class: managed.key_class,
            };
            let pool = &managed.addresses;
            address_snapshots.push((
                account_type,
                vec![(
                    pool.pool_type(),
                    pool.addresses().values().cloned().collect(),
                )],
            ));
        }

        let wallet_group_id = wallet
            .root_extended_pub_key_cow()
            .map(|root| Wallet::compute_wallet_id_from_root_extended_pub_key(&root, None))
            .unwrap_or(wallet.wallet_id);

        RegistrationMaterial {
            account_specs,
            provider_key_account_registrations,
            address_snapshots,
            wallet_group_id,
        }
    }

    async fn load_pre_registration_state(
        &self,
        registration_wallet_id: WalletId,
    ) -> Result<PreRegistrationState, PlatformWalletError> {
        let load_persister: Arc<dyn PlatformWalletPersistence> = Arc::clone(&self.persister) as _;
        match run_blocking_load(move || load_persister.load()).await {
            Ok(ClientStartState {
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
                let host_wallets = wallets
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
                    .collect();
                Ok((platform_addresses, host_wallets, retained_markers))
            }
            Err(e) => {
                tracing::error!(
                    wallet_id = %hex::encode(registration_wallet_id),
                    transient = e.is_transient(),
                    error = %e,
                    "failed to load persisted wallet state; \
                     registration aborted before the wallet was registered"
                );
                Err(PlatformWalletError::from_load_failure(e))
            }
        }
    }

    fn build_registration_changeset(
        &self,
        wallet_id: WalletId,
        birth_height: u32,
        material: RegistrationMaterial,
        registration_locks: Vec<OutPoint>,
        p2pqkh_addresses: &P2pqkhAddressBook,
    ) -> PlatformWalletChangeSet {
        let mut changeset = PlatformWalletChangeSet {
            wallet_metadata: Some(WalletMetadataEntry {
                network: self.sdk.network,
                wallet_group_id: material.wallet_group_id,
                birth_height,
            }),
            account_registrations: material
                .account_specs
                .into_iter()
                .map(|(account_type, account_xpub)| AccountRegistrationEntry {
                    account_type,
                    account_xpub,
                })
                .collect(),
            provider_key_account_registrations: material.provider_key_account_registrations,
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

        for (account_type, pools) in material.address_snapshots {
            for (pool_type, addresses) in pools {
                if !addresses.is_empty() {
                    changeset
                        .account_address_pools
                        .push(AccountAddressPoolEntry {
                            account_type,
                            pool_type,
                            addresses,
                        });
                }
            }
        }
        changeset
    }

    /// Register a pre-built `Wallet`: insert into `WalletManager`, persist
    /// registration metadata/accounts/pools, initialize platform addresses,
    /// and publish into `self.wallets`. Deliberately runs no identity discovery.
    async fn register_wallet(
        &self,
        mut wallet: Wallet,
        birth_height_override: Option<u32>,
    ) -> Result<Arc<PlatformWallet>, PlatformWalletError> {
        let birth_height = self.resolve_birth_height(birth_height_override).await;
        let mut wallet_info = ManagedWalletInfo::from_wallet(&wallet, birth_height);

        let registration_wallet_id = wallet.compute_wallet_id();
        let generation = Arc::new(WalletGeneration::with_fences(
            self.in_broadcast_fences_for(&registration_wallet_id),
        ));

        let material = Self::snapshot_registration_material(&wallet, &mut wallet_info);

        let mut platform_info =
            PlatformWalletInfo::with_generation(wallet_info, Arc::clone(&generation));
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

        // Fast-path duplicate check before the blocking persister read.
        if self
            .wallet_manager
            .read()
            .await
            .get_wallet_info(&registration_wallet_id)
            .is_some()
        {
            return Err(already_registered(registration_wallet_id));
        }

        // Read persisted state BEFORE publishing to `wallet_manager`, so a
        // transient read failure guarantees no SPV scan/event write occurred.
        let (mut persisted_platform_addresses, mut host_wallets, retained_markers) = self
            .load_pre_registration_state(registration_wallet_id)
            .await?;

        platform_info
            .identity_manager
            .retain_private_payment_markers(retained_markers);
        let created_cursor = platform_info.core_wallet.metadata.synced_height;
        let (snapshot_cursor, host_backfill) = match host_wallets.remove(&registration_wallet_id) {
            Some((cursor, record)) => (Some(cursor), record),
            None => (None, Default::default()),
        };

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
            self.insert_wallet_with_backfill_and_cursor(
                &mut durable_cursors,
                registration_wallet_id,
                wallet,
                platform_info,
                host_backfill,
                created_cursor,
                snapshot_cursor,
                |e| match e {
                    WalletError::WalletExists(id) => already_registered(id),
                    other => PlatformWalletError::WalletCreation(format!(
                        "Failed to register wallet in WalletManager: {}",
                        other
                    )),
                },
            )
            .await?
        };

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
            lock_unpoisoned(&self.in_broadcast_fences).insert(wallet_id, fences);
        }

        let persisted_platform_addresses = persisted_platform_addresses.remove(&wallet_id);
        let registration_changeset = self.build_registration_changeset(
            wallet_id,
            birth_height,
            material,
            registration_locks,
            &p2pqkh_addresses,
        );

        if let Err(e) = self.persister.store(wallet_id, registration_changeset) {
            tracing::error!(
                wallet_id = %hex::encode(wallet_id),
                transient = e.is_transient(),
                error = %e,
                "failed to persist wallet registration changeset"
            );
            self.rollback_wallet_manager_insert(&wallet_id).await;
            return Err(PlatformWalletError::from_store_failure(&*self.persister, e));
        }

        let broadcaster = Arc::new(SpvBroadcaster::new(Arc::clone(&self.spv_manager)));
        let platform_wallet = Arc::new(
            self.build_and_init_platform_wallet(
                wallet_id,
                generation,
                broadcaster,
                Some(&p2pqkh_addresses),
                persisted_platform_addresses,
            )
            .await?,
        );

        #[cfg(feature = "shielded")]
        self.hold_or_restore_private_payments(&platform_wallet)
            .await;

        self.publish_wallet_and_seed_balance(wallet_id, &platform_wallet)
            .await;

        #[cfg(feature = "shielded")]
        self.restore_private_payments_configured_since(&platform_wallet)
            .await;

        Ok(platform_wallet)
    }

    /// Remove a wallet from the manager under its generation's lifecycle gate.
    pub async fn remove_wallet(
        &self,
        wallet_id: &WalletId,
    ) -> Result<Arc<PlatformWallet>, PlatformWalletError> {
        self.remove_wallet_with_teardown(wallet_id, |_| {}).await
    }

    /// Remove a wallet and invoke `tear_down` under that generation's exclusive
    /// lifecycle gate as one linearization point.
    ///
    /// Lock order: generation teardown gate first, manager locks second.
    /// All ID-keyed side registries (shielded coordinator, identity-sync rows,
    /// TXO reconciler) are unregistered before freeing `wallet_id` in
    /// `wallet_manager`, and the public-map removal matches generation identity
    /// so a concurrent same-id recreation survives intact.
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
            let still_current = self
                .wallets
                .load()
                .get(wallet_id)
                .is_some_and(|wallet| Arc::ptr_eq(wallet.generation(), candidate.generation()));
            if still_current {
                break (candidate, guard);
            }
            drop(guard);
        };
        let generation = Arc::clone(removed.generation());

        // Snapshot owned identities and unregister all ID-keyed side registries
        // BEFORE freeing `wallet_id` in `wallet_manager`.
        let owned_identity_ids: Vec<Identifier> = {
            let wm = self.wallet_manager.read().await;
            wm.get_wallet_info(wallet_id)
                .and_then(|info| info.identity_manager.wallet_identities.get(wallet_id))
                .map(|inner| {
                    inner
                        .values()
                        .map(|managed| managed.identity.id())
                        .collect()
                })
                .unwrap_or_default()
        };

        #[cfg(feature = "shielded")]
        removed.mark_shielded_detached();
        #[cfg(feature = "shielded")]
        if let Some(coordinator) = self.shielded_coordinator().await {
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
            let pending = lock_unpoisoned(&REMOVE_WALLET_MIDPOINT_HOOK)
                .as_ref()
                .map(|hook| hook(wallet_id));
            if let Some(rendezvous) = pending {
                rendezvous.await;
            }
        }

        {
            let entry_is_ours = Cell::new(false);
            self.wallets.rcu(|wallets| {
                let ours = wallets
                    .get(wallet_id)
                    .is_some_and(|wallet| Arc::ptr_eq(wallet.generation(), &generation));
                entry_is_ours.set(ours);
                if ours {
                    let mut next = BTreeMap::clone(wallets);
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

/// Identities of `wallet_id` whose private contact request scan state record
/// has `private_payments_unresolved` set (either on the live wallet or retained
/// across an earlier removal).
fn retained_private_payment_markers(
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
mod tests {
    use std::error::Error;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex, OnceLock, Weak};
    use std::time::{Duration, Instant};

    use dashcore::{OutPoint, ScriptBuf, Transaction, TxIn, Txid, Witness};
    use dpp::identity::Identity;
    use dpp::prelude::Identifier;
    use dpp::version::PlatformVersion;
    use key_wallet::mnemonic::Mnemonic;
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;
    use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
    use key_wallet::wallet::Wallet;
    use key_wallet::Network;
    use key_wallet_manager::{WalletInterface, WalletManager};
    use tokio::sync::RwLock;
    use tracing::Level;
    use zeroize::Zeroizing;

    use super::REMOVE_WALLET_MIDPOINT_HOOK;
    use crate::changeset::{
        ClientStartState, DurableCursor, PersistenceError, PersistenceErrorKind,
        PlatformWalletChangeSet, PlatformWalletPersistence,
    };
    use crate::error::PlatformWalletError;
    use crate::events::PlatformEventHandler;
    use crate::manager::txo_reconcile::{TxoReconcileFinish, TxoReconcileRead, TxoReconcileStart};
    use crate::test_support::doubles::{mock_testnet_sdk, NoopEventHandler};
    use crate::test_support::persisters::RecordingPersister;
    use crate::test_support::test_platform_wallet_manager;
    use crate::test_support::tracing_capture::{RecordedEvents, RecordingGuard};
    use crate::util::lock_unpoisoned;
    use crate::wallet::core::WalletGeneration;
    use crate::wallet::identity::network::IdentityDiscoveryOptions;
    use crate::wallet::identity::state::managed_identity::ManagedIdentity;
    use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};
    use crate::wallet::PlatformWallet;
    use crate::PlatformWalletManager;

    const TEST_MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon \
         abandon abandon abandon abandon abandon about";

    fn seed_bytes() -> Zeroizing<[u8; 64]> {
        Mnemonic::from_phrase(TEST_MNEMONIC)
            .expect("valid test mnemonic")
            .to_seed("")
    }

    fn wallet_for(network: Network) -> Wallet {
        Wallet::from_mnemonic(
            Mnemonic::from_phrase(TEST_MNEMONIC).expect("valid"),
            network,
            WalletAccountCreationOptions::Default,
        )
        .expect("wallet")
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

    fn recording_manager() -> (
        Arc<PlatformWalletManager<RecordingPersister>>,
        Arc<RecordingPersister>,
    ) {
        let persister = Arc::new(RecordingPersister::new());
        (make_manager(Arc::clone(&persister)), persister)
    }

    async fn create_on<P: PlatformWalletPersistence + 'static>(
        manager: &PlatformWalletManager<P>,
        network: Network,
        seed: &[u8; 64],
    ) -> Result<Arc<PlatformWallet>, PlatformWalletError> {
        manager
            .create_wallet_from_seed_bytes(
                network,
                seed,
                WalletAccountCreationOptions::Default,
                Some(0),
            )
            .await
    }

    fn dummy_spend(outpoint: OutPoint) -> Transaction {
        Transaction {
            version: 2,
            lock_time: 0,
            input: vec![TxIn {
                previous_output: outpoint,
                script_sig: ScriptBuf::new(),
                sequence: 0xffff_ffff,
                witness: Witness::new(),
            }],
            output: Vec::new(),
            special_transaction_payload: None,
        }
    }

    fn transient() -> PersistenceError {
        PersistenceError::backend_with_kind(PersistenceErrorKind::Transient, "SQLITE_BUSY")
    }

    fn fatal() -> PersistenceError {
        PersistenceError::backend_with_kind(PersistenceErrorKind::Fatal, "corruption")
    }

    fn count_stores(
        persister: &RecordingPersister,
        pred: impl Fn(&PlatformWalletChangeSet) -> bool,
    ) -> usize {
        persister
            .stored()
            .into_iter()
            .filter(|(_, cs)| pred(cs))
            .count()
    }

    #[test]
    fn scoped_wallet_ids_and_group_id_invariants() {
        let nets = [
            Network::Mainnet,
            Network::Testnet,
            Network::Devnet,
            Network::Regtest,
        ];
        let ids: Vec<_> = nets.iter().map(|&n| wallet_for(n).wallet_id).collect();
        for i in 0..ids.len() {
            assert_eq!(ids[i], wallet_for(nets[i]).wallet_id);
            for j in (i + 1)..ids.len() {
                assert_ne!(ids[i], ids[j]);
            }
        }
        let group_id = |n| {
            let w = wallet_for(n);
            w.root_extended_pub_key_cow()
                .map(|root| Wallet::compute_wallet_id_from_root_extended_pub_key(&root, None))
                .unwrap_or(w.wallet_id)
        };
        let g_main = group_id(Network::Mainnet);
        for &n in &nets[1..] {
            assert_eq!(g_main, group_id(n));
        }
        assert_ne!(g_main, ids[0]);
    }

    #[tokio::test]
    async fn register_wallet_records_no_scan_verdict_and_rejects_duplicates() {
        let (manager, persister) = recording_manager();
        let seed = seed_bytes();
        let wallet = create_on(&manager, Network::Testnet, &seed)
            .await
            .expect("first create");

        assert!(persister
            .stored()
            .iter()
            .all(|(_, cs)| cs.identity_scan_state.is_none() && cs.identities.is_none()));
        assert!(!wallet
            .wallet_manager()
            .read()
            .await
            .get_wallet_info(&wallet.wallet_id())
            .expect("info")
            .identity_manager
            .identity_scan_is_incomplete(&wallet.wallet_id()));

        assert!(matches!(
            create_on(&manager, Network::Testnet, &seed).await,
            Err(PlatformWalletError::WalletAlreadyExists(_))
        ));
    }

    #[tokio::test]
    async fn a_same_id_registration_inherits_the_removed_wallets_barrier() {
        let (manager, _) = recording_manager();
        let seed = seed_bytes();
        let wallet_id = create_on(&manager, Network::Testnet, &seed)
            .await
            .expect("first create")
            .wallet_id();
        let predecessor_generation = {
            let mut wm = manager.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            for _ in 0..3 {
                info.rewind_barrier.note_emitted();
            }
            info.rewind_barrier.arm();
            info.rewind_barrier.note_account_registered();
            WalletInfoInterface::account_generation(info)
        };
        manager.remove_wallet(&wallet_id).await.expect("remove");
        assert_eq!(manager.durable_cursors.retired()[&wallet_id].in_flight, 3);

        create_on(&manager, Network::Testnet, &seed)
            .await
            .expect("second create");
        assert!(manager.durable_cursors.retired().get(&wallet_id).is_none());

        let wm = manager.wallet_manager.read().await;
        let info = wm.get_wallet_info(&wallet_id).expect("published");
        let retired = info.rewind_barrier.retire(0);
        assert_eq!(retired.in_flight, 3);
        assert!(retired.epoch > 1);
        assert!(WalletInfoInterface::account_generation(info) > predecessor_generation);
    }

    #[tokio::test]
    async fn a_wallet_is_published_and_its_durable_cursor_seeded_in_one_step() {
        let (manager, _) = recording_manager();
        let seed = seed_bytes();
        let wallet_id = create_on(&manager, Network::Testnet, &seed)
            .await
            .expect("first create")
            .wallet_id();
        manager.remove_wallet(&wallet_id).await.expect("remove");

        let mut gate = manager.durable_cursors.lock().await;
        gate.insert(wallet_id, DurableCursor::at(777));
        let mgr = Arc::clone(&manager);
        let seed_copy = seed.clone();
        let registering =
            tokio::spawn(async move { create_on(&mgr, Network::Testnet, &seed_copy).await });
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(manager
            .wallet_manager
            .read()
            .await
            .get_wallet_info(&wallet_id)
            .is_none());
        drop(gate);

        registering.await.expect("join").expect("second create");
        let wm = manager.wallet_manager.read().await;
        let info = wm.get_wallet_info(&wallet_id).expect("published");
        let created_cursor = info.core_wallet.synced_height();
        assert_eq!(
            manager
                .durable_cursors
                .lock()
                .await
                .get(&wallet_id)
                .map(|c| c.height),
            Some(777)
        );
        assert!(created_cursor < 777);
        assert_eq!(
            info.dashpay_backfill.unpersisted_cursor,
            Some(created_cursor)
        );
    }

    #[tokio::test]
    async fn pending_fences_are_inherited_on_recreate_and_isolated_per_wallet() {
        let (manager, _) = recording_manager();
        let seed = seed_bytes();
        let first = create_on(&manager, Network::Testnet, &seed)
            .await
            .expect("testnet");
        let second = create_on(&manager, Network::Devnet, &seed)
            .await
            .expect("devnet");
        let wallet_id = first.wallet_id();
        assert_ne!(wallet_id, second.wallet_id());

        let funded = OutPoint::new(Txid::from_byte_array([0x7E; 32]), 0);
        let tx = dummy_spend(funded);
        first
            .generation()
            .pin_in_broadcast(&tx)
            .settle_pending_spend();
        assert_eq!(first.generation().in_broadcast_conflict(&tx), Some(funded));
        assert_eq!(second.generation().in_broadcast_conflict(&tx), None);

        manager.remove_wallet(&wallet_id).await.expect("remove");
        let recreated = create_on(&manager, Network::Testnet, &seed)
            .await
            .expect("recreate");
        assert_eq!(recreated.wallet_id(), wallet_id);
        assert_eq!(
            recreated.generation().in_broadcast_conflict(&tx),
            Some(funded)
        );
    }

    #[tokio::test]
    async fn registration_store_and_load_failure_classification_without_retry() {
        let seed = seed_bytes();

        let expect_store = |res: Result<_, PlatformWalletError>, want_transient: bool| match res {
            Err(PlatformWalletError::PersisterStore(pe)) => {
                assert_eq!(pe.is_transient(), want_transient)
            }
            other => panic!("expected PersisterStore, got {other:?}"),
        };
        let expect_load = |res: Result<_, PlatformWalletError>, want_transient: bool| match res {
            Err(PlatformWalletError::PersisterLoad(pe)) => {
                assert_eq!(pe.is_transient(), want_transient)
            }
            other => panic!("expected PersisterLoad, got {other:?}"),
        };

        // Transient store with reissue attestation -> transient PersisterStore + rollback.
        let p = Arc::new(RecordingPersister::new().reissuing_a_store_after_a_transient_failure());
        p.fail_next_store(PersistenceErrorKind::Transient);
        let mgr = make_manager(Arc::clone(&p));
        expect_store(create_on(&mgr, Network::Testnet, &seed).await, true);
        assert_eq!(count_stores(&p, |cs| cs.wallet_metadata.is_some()), 1);
        assert_eq!(p.flush_count(), 0);
        assert!(mgr.wallet_ids().await.is_empty());

        // Transient store without reissue attestation -> downgraded non-transient.
        let p = Arc::new(RecordingPersister::new());
        p.fail_next_store(PersistenceErrorKind::Transient);
        expect_store(
            create_on(&make_manager(p), Network::Testnet, &seed).await,
            false,
        );

        // Fatal store -> non-transient PersisterStore, no retry.
        let p = Arc::new(RecordingPersister::new().reissuing_a_store_after_a_transient_failure());
        p.fail_next_store(PersistenceErrorKind::Fatal);
        expect_store(
            create_on(&make_manager(Arc::clone(&p)), Network::Testnet, &seed).await,
            false,
        );
        assert_eq!(
            (
                count_stores(&p, |cs| cs.wallet_metadata.is_some()),
                p.flush_count()
            ),
            (1, 0)
        );

        // Transient load -> transient PersisterLoad, leaves registration unwritten, retry succeeds.
        let loads = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&loads);
        let p = Arc::new(RecordingPersister::new().loading(move || {
            counter.fetch_add(1, Ordering::SeqCst);
            ClientStartState::default()
        }));
        p.fail_next_load(PersistenceErrorKind::Transient);
        let mgr = make_manager(Arc::clone(&p));
        expect_load(create_on(&mgr, Network::Testnet, &seed).await, true);
        assert_eq!(
            (
                loads.load(Ordering::SeqCst),
                count_stores(&p, |cs| cs.wallet_metadata.is_some())
            ),
            (0, 0)
        );
        create_on(&mgr, Network::Testnet, &seed)
            .await
            .expect("retry");
        assert_eq!(count_stores(&p, |cs| cs.wallet_metadata.is_some()), 1);

        // Fatal load -> non-transient PersisterLoad, no retry.
        let p = Arc::new(RecordingPersister::new());
        p.fail_next_load(PersistenceErrorKind::Fatal);
        expect_load(
            create_on(&make_manager(p), Network::Testnet, &seed).await,
            false,
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_registration_read_precedes_any_wallet_the_event_producer_can_see() {
        struct SpvRacingPersister {
            wallet_manager: OnceLock<Weak<RwLock<WalletManager<PlatformWalletInfo>>>>,
            store_calls: AtomicUsize,
            wallet_visible_during_load: AtomicBool,
            healthy: AtomicBool,
        }

        impl PlatformWalletPersistence for SpvRacingPersister {
            fn store(
                &self,
                _wallet_id: WalletId,
                _changeset: PlatformWalletChangeSet,
            ) -> Result<(), PersistenceError> {
                self.store_calls.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }

            fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
                Ok(())
            }

            fn load(&self) -> Result<ClientStartState, PersistenceError> {
                let manager = self
                    .wallet_manager
                    .get()
                    .and_then(Weak::upgrade)
                    .expect("wired");
                let emitted = {
                    let mut wm = manager.blocking_write();
                    match wm.get_all_wallet_infos().keys().next().copied() {
                        Some(wallet_id) => {
                            self.wallet_visible_during_load
                                .store(true, Ordering::SeqCst);
                            wm.update_wallet_synced_height(&wallet_id, 1_000);
                            true
                        }
                        None => false,
                    }
                };
                if emitted {
                    let deadline = Instant::now() + Duration::from_secs(5);
                    while self.store_calls.load(Ordering::SeqCst) == 0 && Instant::now() < deadline
                    {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                }
                if self.healthy.load(Ordering::SeqCst) {
                    Ok(ClientStartState::default())
                } else {
                    Err(transient())
                }
            }
        }

        let persister = Arc::new(SpvRacingPersister {
            wallet_manager: OnceLock::new(),
            store_calls: AtomicUsize::new(0),
            wallet_visible_during_load: AtomicBool::new(false),
            healthy: AtomicBool::new(false),
        });
        let manager = make_manager(Arc::clone(&persister));
        let _ = persister
            .wallet_manager
            .set(Arc::downgrade(&manager.wallet_manager));

        let seed = seed_bytes();
        match create_on(&manager, Network::Testnet, &seed)
            .await
            .expect_err("abort")
        {
            PlatformWalletError::PersisterLoad(pe) => assert!(pe.is_transient()),
            other => panic!("got {other:?}"),
        }
        assert_eq!(persister.store_calls.load(Ordering::SeqCst), 0);
        assert!(!persister.wallet_visible_during_load.load(Ordering::SeqCst));

        persister.healthy.store(true, Ordering::SeqCst);
        create_on(&manager, Network::Testnet, &seed)
            .await
            .expect("retry");
        assert!(!persister.wallet_visible_during_load.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn scan_verdict_store_failures_are_logged_and_do_not_mask_discovery_failure() {
        for kind in [PersistenceErrorKind::Transient, PersistenceErrorKind::Fatal] {
            let (manager, persister) = recording_manager();
            let recorder = RecordedEvents::default();
            let _guard = RecordingGuard::install(recorder.clone());

            let wallet = create_on(&manager, Network::Testnet, &seed_bytes())
                .await
                .expect("registration");
            assert!(!wallet.state().await.wallet().has_seed());
            assert_eq!(
                count_stores(&persister, |cs| cs.identity_scan_state.is_some()),
                0
            );

            persister.fail_next_store(kind);
            let error = wallet
                .identity()
                .discover(IdentityDiscoveryOptions {
                    start_index: Some(0),
                    gap_limit: 1,
                })
                .await
                .expect_err("requires resident key");
            assert!(matches!(error, PlatformWalletError::InvalidIdentityData(_)));

            let wm = manager.wallet_manager.read().await;
            let verdict = wm
                .get_wallet_info(&wallet.wallet_id())
                .expect("info")
                .identity_manager
                .identity_scan_state(&wallet.wallet_id())
                .expect("verdict");
            assert!(!verdict.complete);
            assert_eq!(verdict.failed_indices, vec![0]);
            assert_eq!(
                count_stores(&persister, |cs| cs.identity_scan_state.is_some()),
                1
            );
            assert_eq!(persister.flush_count(), 0);

            if kind == PersistenceErrorKind::Transient {
                let events = recorder.entries();
                assert!(events.iter().any(|(l, m)| *l == Level::WARN
                    && m.contains("identity-scan verdict could not be persisted")));
                assert!(!events
                    .iter()
                    .any(|(l, m)| *l == Level::ERROR && m.contains("identity-scan verdict")));
            }
        }
    }

    #[test]
    fn typed_variants_preserve_classification_matching_and_source() {
        let attesting = RecordingPersister::new().reissuing_a_store_after_a_transient_failure();
        let store_err = PlatformWalletError::from_store_failure(&attesting, transient());
        assert!(matches!(&store_err, PlatformWalletError::PersisterStore(pe) if pe.is_transient()));
        assert!(store_err.source().is_some());

        let retaining = RecordingPersister::new();
        let narrowed = PlatformWalletError::from_store_failure(&retaining, transient());
        assert!(matches!(&narrowed, PlatformWalletError::PersisterStore(pe) if !pe.is_transient()));
        assert!(narrowed.source().is_some());

        let load_err = PlatformWalletError::from_load_failure(fatal());
        assert!(matches!(&load_err, PlatformWalletError::PersisterLoad(pe) if !pe.is_transient()));
        assert!(load_err.source().is_some());

        let restore_err =
            PlatformWalletError::from_restore_failure(PlatformWalletError::WalletLocked);
        assert!(restore_err.source().is_some());
        assert!(matches!(
            restore_err,
            PlatformWalletError::PersisterRestore(inner) if matches!(*inner, PlatformWalletError::WalletLocked)
        ));
        assert!(matches!(
            PlatformWalletError::from_store_failure(&attesting, fatal()),
            PlatformWalletError::PersisterStore(_)
        ));
    }

    #[tokio::test]
    async fn removal_leaves_a_generation_registered_during_it_intact() {
        struct MidpointHookGuard;
        impl Drop for MidpointHookGuard {
            fn drop(&mut self) {
                *lock_unpoisoned(&REMOVE_WALLET_MIDPOINT_HOOK) = None;
            }
        }

        const SHARED_IDENTITY_ID: [u8; 32] = [0x1D; 32];
        let (manager, wallet_id) = test_platform_wallet_manager().await;
        let original = manager.get_wallet(&wallet_id).await.expect("registered");

        let identity_id = Identifier::new(SHARED_IDENTITY_ID);
        {
            let mut wm = manager.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            let identity = Identity::new_with_id_and_keys(
                identity_id,
                Default::default(),
                PlatformVersion::latest(),
            )
            .expect("identity");
            info.identity_manager
                .wallet_identities
                .entry(wallet_id)
                .or_default()
                .insert(0, ManagedIdentity::new(identity, 0));
        }
        manager
            .identity_sync_manager
            .register_identity(identity_id, [])
            .await;

        let recreated: Arc<Mutex<Option<Arc<PlatformWallet>>>> = Arc::new(Mutex::new(None));
        let _hook_guard = MidpointHookGuard;
        {
            let manager_for_hook = Arc::clone(&manager);
            let recreated_slot = Arc::clone(&recreated);
            let fired = AtomicBool::new(false);
            *lock_unpoisoned(&REMOVE_WALLET_MIDPOINT_HOOK) = Some(Box::new(move |id| {
                let already_fired = fired.swap(true, Ordering::SeqCst);
                let manager = Arc::clone(&manager_for_hook);
                let recreated_slot = Arc::clone(&recreated_slot);
                let id = *id;
                Box::pin(async move {
                    if already_fired {
                        return;
                    }
                    let wallet = create_on(&manager, Network::Testnet, &seed_bytes())
                        .await
                        .expect("midpoint re-registration");
                    assert_eq!(wallet.wallet_id(), id);
                    manager
                        .identity_sync_manager
                        .register_identity(Identifier::new(SHARED_IDENTITY_ID), [])
                        .await;
                    assert!(manager
                        .txo_reconciler()
                        .claim_without_gate(&id, 0)
                        .is_some());
                    *lock_unpoisoned(&recreated_slot) = Some(wallet);
                })
            }));
        }

        let torn_down: Arc<Mutex<Option<Arc<WalletGeneration>>>> = Arc::new(Mutex::new(None));
        let torn_down_slot = Arc::clone(&torn_down);
        let removed = manager
            .remove_wallet_with_teardown(&wallet_id, move |wallet| {
                *lock_unpoisoned(&torn_down_slot) = Some(Arc::clone(wallet.generation()));
            })
            .await
            .expect("removal");

        let recreated = lock_unpoisoned(&recreated).clone().expect("recreated");
        assert!(!Arc::ptr_eq(original.generation(), recreated.generation()));
        assert!(Arc::ptr_eq(removed.generation(), original.generation()));
        assert!(Arc::ptr_eq(
            &lock_unpoisoned(&torn_down).clone().expect("torn_down"),
            original.generation()
        ));
        assert!(Arc::ptr_eq(
            manager.get_wallet(&wallet_id).await.unwrap().generation(),
            recreated.generation()
        ));
        assert!(recreated.core().is_current_generation().await);
        assert!(!original.core().is_current_generation().await);
        assert!(
            manager
                .identity_sync_manager
                .is_identity_registered(&identity_id)
                .await
        );

        let reconciler = manager.txo_reconciler();
        let (_, held) = match reconciler.heal_page_held(&wallet_id, 0).await {
            Some(TxoReconcileRead::Page(page, held)) => (page, held),
            other => panic!("expected page, got {other:?}"),
        };
        drop(held);
        reconciler.heal_page_applied(&wallet_id);
        reconciler.finish(&wallet_id, TxoReconcileFinish::Ran);
        let next = reconciler
            .claim_without_gate(&wallet_id, 0)
            .expect("finished");
        assert_ne!(next.start, TxoReconcileStart::Heal { resumed: false });
        reconciler.finish(&wallet_id, TxoReconcileFinish::NotRun);
    }
}
