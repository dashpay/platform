//! The main [`PlatformWallet`] struct combining core, identity (+DashPay),
//! platform-address, and (feature-gated) shielded sub-wallets.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::future::Future;
use std::ops::{Deref, DerefMut};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
use dash_sdk::platform::transition::put_settings::PutSettings;
use dash_sdk::query_types::AddressInfos;
use dash_sdk::Sdk;
use dashcore::{Network, OutPoint, Txid};
use dpp::address_funds::PlatformAddress;
use dpp::fee::Credits;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey};
use dpp::prelude::{CoreBlockHeight, Identifier};
use key_wallet::account::AccountType;
use key_wallet::wallet::managed_wallet_info::ManagedWalletInfo;
use key_wallet::wallet::Wallet;
use key_wallet_manager::WalletManager;
use tokio::sync::{Notify, RwLock, RwLockReadGuard, RwLockWriteGuard};

use super::apply::ApplyError;
use super::asset_lock::manager::AssetLockManager;
use super::asset_lock::sync::locate::{BlockHeaderSource, DapiSpvLocator};
use super::asset_lock::tracked::TrackedAssetLock;
use super::core::{CoreWallet, WalletBalance, WalletGeneration};
use super::identity::network::sdk_writer::SdkWriter;
use super::identity::network::{
    identity_create_size_for_inputs, identity_funding_fee_for_inputs,
    refuse_keys_the_network_refuses_now, stored_input_key_refusal, IdentityFundingInputs,
    NoStoredKeyAddressSigner, TopUpScope,
};
use super::identity::{IdentityManager, IdentityWallet};
use super::persister::WalletPersister;
use super::platform_addresses::PlatformAddressWallet;
#[cfg(feature = "shielded")]
use super::shielded::bind::ShieldedWalletState;
#[cfg(all(test, feature = "shielded"))]
use super::shielded::tips::test_hooks::{after_publication_check, before_publication_check};
#[cfg(feature = "shielded")]
use super::shielded::{AccountViewingKeys, ContactShieldedAddresses};
use crate::broadcaster::SpvBroadcaster;
use crate::changeset::core_bridge::RewindBarrier;
use crate::changeset::{
    ClientStartState, DashPayBackfillRecord, DpnsNameStateEntry, DurableCursors, PersistenceError,
    PlatformWalletChangeSet, PlatformWalletPersistence,
};
use crate::error::PlatformWalletError;
#[cfg(feature = "shielded")]
use crate::validated_shielded_address;
use crate::{DashPayProfile, PaymentAddressUpdate, ProfileUpdate};

#[cfg(feature = "shielded")]
pub use super::shielded::shield_input_plan::ShieldedShieldPreflight;
#[cfg(feature = "shielded")]
pub use super::shielded::wallet_ops::PrivateReplyPayment;

/// Unique identifier for a wallet (32-byte hash).
pub type WalletId = [u8; 32];

/// One confirmed spend of a tracked asset lock's input as the double-spend
/// screen last saw it in live transaction history (session-scoped, never persisted).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ObservedInputConflict {
    /// The confirmed transaction the screen saw spending the input.
    pub spender: Txid,
    /// The block height it was seen at.
    pub height: CoreBlockHeight,
}

/// Consolidated mutable state for a platform wallet inside
/// `WalletManager<PlatformWalletInfo>.wallet_infos`.
///
/// Key material (`Wallet`) lives in `WalletManager.wallets`, not here.
/// Per-generation state (`Arc<WalletGeneration>`) is `pub(crate)` so external
/// mutable accessors cannot split generation identity (`Arc::ptr_eq`).
pub struct PlatformWalletInfo {
    /// Core wallet metadata, accounts, UTXOs, balances.
    pub core_wallet: ManagedWalletInfo,
    /// Generation identity (`Arc::ptr_eq`), lock-free balance, and lifecycle gate.
    pub(crate) generation: Arc<WalletGeneration>,
    pub identity_manager: IdentityManager,
    pub tracked_asset_locks: BTreeMap<OutPoint, TrackedAssetLock>,
    /// Session-scoped double-spend evidence for tracked asset locks.
    pub observed_input_conflicts: Mutex<BTreeMap<OutPoint, ObservedInputConflict>>,
    /// Owned outpoints spent by ChainLocked transactions evicted from history.
    pub finalized_spends: HashSet<OutPoint>,
    /// Session-lifetime DPNS username marketplace states keyed by domain doc id.
    pub dpns_name_states: BTreeMap<Identifier, DpnsNameStateEntry>,
    /// Durable half of the DashPay `coreHeight` backfill guard.
    pub dashpay_backfill: DashPayBackfillRecord,
    /// Orders queued `SyncHeightAdvanced` events against in-memory cursor rewinds.
    pub rewind_barrier: RewindBarrier,
    /// Outpoints of tracked masternode collaterals to lock on arrival.
    pub(crate) tracked_collaterals: BTreeSet<OutPoint>,
    /// Per asset-lock funding account floor index below which no key may be issued.
    pub(crate) funding_issuance_floors: BTreeMap<AccountType, u32>,
}

/// Platform wallet handle combining core, identity (+DashPay), platform-address,
/// and (feature-gated) shielded sub-wallets.
///
/// Cheaply cloneable shared handle: all clones share the same underlying state.
#[derive(Clone)]
pub struct PlatformWallet {
    pub(crate) wallet_id: WalletId,
    pub(crate) sdk: Arc<Sdk>,
    pub(crate) wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    pub(crate) core: CoreWallet<SpvBroadcaster>,
    pub(crate) identity: IdentityWallet<SpvBroadcaster>,
    pub(crate) platform: PlatformAddressWallet,
    /// Shared asset lock manager.
    pub(crate) asset_locks: Arc<AssetLockManager<SpvBroadcaster>>,
    /// Per-wallet persistence handle.
    pub(crate) persister: WalletPersister,
    /// This generation's shared state, cloned from `PlatformWalletInfo.generation`.
    pub(crate) generation: Arc<WalletGeneration>,
    /// Per-account Orchard viewing keys (no ASK), mirrored on the coordinator.
    #[cfg(feature = "shielded")]
    pub(crate) shielded_keys: Arc<RwLock<Option<BTreeMap<u32, AccountViewingKeys>>>>,
    /// Per-wallet single-flight guard for shield-class operations.
    #[cfg(feature = "shielded")]
    pub(crate) shield_guard: Arc<tokio::sync::Mutex<()>>,
    /// Serializes changes to the bound shielded account set.
    #[cfg(feature = "shielded")]
    pub(crate) shielded_config_lock: Arc<tokio::sync::Mutex<()>>,
    /// Remaining per-wallet shielded synchronization and session state.
    #[cfg(feature = "shielded")]
    pub(crate) shielded: ShieldedWalletState,
}

impl PlatformWallet {
    /// Access the core wallet (balance, UTXOs, addresses).
    pub fn core(&self) -> &CoreWallet<SpvBroadcaster> {
        &self.core
    }

    /// Access the identity wallet (identity lifecycle + DashPay).
    pub fn identity(&self) -> &IdentityWallet<SpvBroadcaster> {
        &self.identity
    }

    /// Access the platform address wallet.
    pub fn platform(&self) -> &PlatformAddressWallet {
        &self.platform
    }

    /// Access the shared asset lock manager.
    pub fn asset_locks(&self) -> &Arc<AssetLockManager<SpvBroadcaster>> {
        &self.asset_locks
    }

    /// Get the wallet ID.
    pub fn wallet_id(&self) -> WalletId {
        self.wallet_id
    }

    /// The Dash network this wallet operates on.
    pub fn network(&self) -> Network {
        self.asset_locks.network()
    }

    /// Get a reference to the SDK.
    pub fn sdk(&self) -> &Sdk {
        &self.sdk
    }

    /// Clone the underlying `Arc<Sdk>`.
    pub fn sdk_arc(&self) -> Arc<Sdk> {
        Arc::clone(&self.sdk)
    }

    /// Get a reference to the shared wallet manager lock.
    pub fn wallet_manager(&self) -> &Arc<RwLock<WalletManager<PlatformWalletInfo>>> {
        &self.wallet_manager
    }

    /// Get the lock-free balance for UI reads.
    pub fn balance(&self) -> &WalletBalance {
        self.generation.balance()
    }

    /// This wallet's [`WalletGeneration`] `Arc`.
    pub fn generation(&self) -> &Arc<WalletGeneration> {
        &self.generation
    }

    /// Get a reference to the per-wallet persistence handle.
    pub fn persister(&self) -> &WalletPersister {
        &self.persister
    }

    /// Read-lock the wallet manager and return a guard dereferencing to `PlatformWalletInfo`.
    pub async fn state(&self) -> WalletStateReadGuard<'_> {
        WalletStateReadGuard {
            guard: self.wallet_manager.read().await,
            wallet_id: self.wallet_id,
        }
    }

    /// Write-lock the wallet manager and return a mutable guard to `PlatformWalletInfo`.
    pub async fn state_mut(&self) -> WalletStateWriteGuard<'_> {
        WalletStateWriteGuard {
            guard: self.wallet_manager.write().await,
            wallet_id: self.wallet_id,
        }
    }

    /// Blocking read-lock (do not call from a tokio async context).
    pub fn state_blocking(&self) -> WalletStateReadGuard<'_> {
        WalletStateReadGuard {
            guard: self.wallet_manager.blocking_read(),
            wallet_id: self.wallet_id,
        }
    }

    /// Blocking write-lock (do not call from a tokio async context).
    pub fn state_mut_blocking(&self) -> WalletStateWriteGuard<'_> {
        WalletStateWriteGuard {
            guard: self.wallet_manager.blocking_write(),
            wallet_id: self.wallet_id,
        }
    }

    /// Non-blocking read-lock; returns `None` if contended.
    pub fn try_state(&self) -> Option<WalletStateReadGuard<'_>> {
        self.wallet_manager
            .try_read()
            .ok()
            .map(|guard| WalletStateReadGuard {
                guard,
                wallet_id: self.wallet_id,
            })
    }

    /// Non-blocking write-lock; returns `None` if contended.
    pub fn try_state_mut(&self) -> Option<WalletStateWriteGuard<'_>> {
        self.wallet_manager
            .try_write()
            .ok()
            .map(|guard| WalletStateWriteGuard {
                guard,
                wallet_id: self.wallet_id,
            })
    }

    /// Construct a `PlatformWallet` for a wallet already inserted into `wallet_manager`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        sdk: Arc<Sdk>,
        wallet_id: WalletId,
        wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
        generation: Arc<WalletGeneration>,
        lock_notify: Arc<Notify>,
        persister: Arc<dyn PlatformWalletPersistence>,
        broadcaster: Arc<SpvBroadcaster>,
        sync_fault: Arc<AtomicBool>,
        durable_cursors: DurableCursors,
    ) -> Self {
        let wallet_persister = WalletPersister::new(wallet_id, persister);

        let core = CoreWallet::new(
            Arc::clone(&sdk),
            Arc::clone(&wallet_manager),
            wallet_id,
            Arc::clone(&broadcaster),
            Arc::clone(&generation),
        );

        let dashpay_broadcaster = Arc::clone(&broadcaster);
        let mined_height_locator = Arc::new(DapiSpvLocator::new(
            Arc::clone(&sdk),
            Arc::clone(&broadcaster) as Arc<dyn BlockHeaderSource>,
        ));
        let asset_locks = Arc::new(
            AssetLockManager::new(
                Arc::clone(&sdk),
                Arc::clone(&wallet_manager),
                wallet_id,
                lock_notify,
                broadcaster,
                wallet_persister.clone(),
            )
            .with_mined_height_locator(mined_height_locator),
        );

        #[cfg(feature = "shielded")]
        let shielded_keys = Arc::new(RwLock::new(None));

        let identity: IdentityWallet<SpvBroadcaster> = IdentityWallet {
            sdk: Arc::clone(&sdk),
            wallet_manager: Arc::clone(&wallet_manager),
            wallet_id,
            asset_locks: Arc::clone(&asset_locks),
            persister: wallet_persister.clone(),
            sync_fault,
            durable_cursors,
            generation: Arc::clone(&generation),
            broadcaster: dashpay_broadcaster,
            sdk_writer: Arc::new(SdkWriter::new(Arc::clone(&sdk))),
            document_erase_gate: Default::default(),
            dpns_operation_gate: Default::default(),
            dpns_sync_progress: Arc::new(Mutex::new(BTreeMap::new())),
            #[cfg(feature = "shielded")]
            contact_shielded_addresses: ContactShieldedAddresses::new(Arc::clone(&shielded_keys)),
        };

        let platform = PlatformAddressWallet::new(
            Arc::clone(&sdk),
            Arc::clone(&wallet_manager),
            wallet_id,
            Arc::clone(&asset_locks),
            wallet_persister.clone(),
            Arc::clone(&generation),
        );

        Self {
            wallet_id,
            sdk,
            wallet_manager,
            core,
            identity,
            platform,
            asset_locks,
            persister: wallet_persister,
            generation,
            #[cfg(feature = "shielded")]
            shielded_keys,
            #[cfg(feature = "shielded")]
            shield_guard: Arc::new(tokio::sync::Mutex::new(())),
            #[cfg(feature = "shielded")]
            shielded_config_lock: Arc::new(tokio::sync::Mutex::new(())),
            #[cfg(feature = "shielded")]
            shielded: ShieldedWalletState::default(),
        }
    }

    // -----------------------------------------------------------------
    // Address-funded identity flows (compose identity + platform sub-wallets)
    // -----------------------------------------------------------------

    /// Top up any identity's credit balance by spending platform addresses,
    /// writing back the balance if locally managed and reconciling spent addresses.
    pub async fn top_up_identity_from_addresses<S, I>(
        &self,
        identity_id: &Identifier,
        inputs: I,
        address_signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<Credits, PlatformWalletError>
    where
        S: Signer<PlatformAddress> + Send + Sync,
        I: IntoIterator<Item = (PlatformAddress, Credits)> + Send,
    {
        self.top_up_identity(
            identity_id,
            inputs,
            address_signer,
            settings,
            TopUpScope::AnyIdentity,
        )
        .await
    }

    /// Top up a managed identity from platform addresses (prefer [`Self::top_up_identity_from_addresses`]).
    #[deprecated(
        note = "use `top_up_identity_from_addresses`, which tops up any identity and writes a \
                managed identity's balance back"
    )]
    pub async fn top_up_from_addresses<S, I>(
        &self,
        identity_id: &Identifier,
        inputs: I,
        address_signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<Credits, PlatformWalletError>
    where
        S: Signer<PlatformAddress> + Send + Sync,
        I: IntoIterator<Item = (PlatformAddress, Credits)> + Send,
    {
        self.top_up_identity(
            identity_id,
            inputs,
            address_signer,
            settings,
            TopUpScope::ManagedOnly,
        )
        .await
    }

    /// Top up an external identity from platform addresses (prefer [`Self::top_up_identity_from_addresses`]).
    #[deprecated(
        note = "use `top_up_identity_from_addresses`, which tops up any identity and writes a \
                managed identity's balance back"
    )]
    pub async fn top_up_external_identity_from_addresses<S, I>(
        &self,
        identity_id: &Identifier,
        inputs: I,
        address_signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<Credits, PlatformWalletError>
    where
        S: Signer<PlatformAddress> + Send + Sync,
        I: IntoIterator<Item = (PlatformAddress, Credits)> + Send,
    {
        self.top_up_identity_from_addresses(identity_id, inputs, address_signer, settings)
            .await
    }

    async fn top_up_identity<S, I>(
        &self,
        identity_id: &Identifier,
        inputs: I,
        address_signer: &S,
        settings: Option<PutSettings>,
        scope: TopUpScope,
    ) -> Result<Credits, PlatformWalletError>
    where
        S: Signer<PlatformAddress> + Send + Sync,
        I: IntoIterator<Item = (PlatformAddress, Credits)> + Send,
    {
        self.top_up_identity_with(
            identity_id,
            self.identity.sign_top_up_from_addresses(
                identity_id,
                inputs,
                address_signer,
                settings,
                scope,
            ),
            |signed| self.identity.send_signed_top_up(signed),
        )
        .await
    }

    /// Two-step address top-up seam: `sign` runs outside the lifecycle gate;
    /// `send`, balance write-back, and address reconciliation run under it.
    pub(crate) async fn top_up_identity_with<T, SendFut>(
        &self,
        identity_id: &Identifier,
        sign: impl Future<Output = Result<T, PlatformWalletError>>,
        send: impl FnOnce(T) -> SendFut,
    ) -> Result<Credits, PlatformWalletError>
    where
        SendFut:
            Future<Output = Result<(AddressInfos, Credits, ResponseMetadata), PlatformWalletError>>,
    {
        let removed = || PlatformWalletError::WalletRemovedBeforeSend(hex::encode(self.wallet_id));
        if !self.core().is_current_generation().await {
            return Err(removed());
        }
        let signed = sign.await.map_err(PlatformWalletError::before_dispatch)?;
        let lifecycle = self.core().generation_payment_guard().await;
        if !self.core().is_current_generation().await {
            return Err(removed());
        }
        let (address_infos, new_balance, metadata) = send(signed).await?;
        let proof_height = metadata.height;
        let new_balance = self
            .identity
            .record_top_up_balance(identity_id, new_balance, metadata, &lifecycle)
            .await;
        self.platform
            .reconcile_address_infos(&address_infos, proof_height, "identity top-up")
            .await;
        Ok(new_balance)
    }

    /// Register a new identity funded by platform-address balances and reconcile
    /// the spent funding addresses from the proof-attested `AddressInfos`.
    #[allow(clippy::too_many_arguments)]
    pub async fn register_from_addresses<IS, AS>(
        &self,
        identity: &Identity,
        inputs: IdentityFundingInputs,
        output: Option<(PlatformAddress, Credits)>,
        identity_index: u32,
        identity_signer: &IS,
        input_address_signer: &AS,
        settings: Option<PutSettings>,
    ) -> Result<Identity, PlatformWalletError>
    where
        IS: Signer<IdentityPublicKey>,
        AS: Signer<PlatformAddress> + Send + Sync,
    {
        let (registered_identity, address_infos, proof_height) = match inputs {
            IdentityFundingInputs::Explicit(inputs) => {
                self.identity
                    .register_from_addresses(
                        identity,
                        inputs,
                        output,
                        identity_index,
                        identity_signer,
                        input_address_signer,
                        settings,
                    )
                    .await?
            }
            IdentityFundingInputs::Auto {
                account_index,
                amount,
            } => {
                let user_fee_increase = settings.and_then(|s| s.user_fee_increase).unwrap_or(0);
                let network_version =
                    refuse_keys_the_network_refuses_now(&self.sdk, identity.public_keys().values())
                        .await?;
                let fee_for_inputs = identity_funding_fee_for_inputs(
                    identity.public_keys().values(),
                    output.is_some(),
                    user_fee_increase,
                    network_version,
                )?;
                let create_size = identity_create_size_for_inputs(
                    identity.public_keys().values(),
                    output,
                    user_fee_increase,
                );
                let excluded: BTreeMap<PlatformAddress, Credits> = output.into_iter().collect();
                let total = amount
                    .checked_add(output.map_or(0, |(_, credits)| credits))
                    .ok_or(PlatformWalletError::InputSumOverflow)?;
                let inputs = self
                    .platform
                    .auto_select_identity_funding_inputs(
                        account_index,
                        total,
                        &excluded,
                        fee_for_inputs,
                        create_size,
                        input_address_signer,
                    )
                    .await
                    .map_err(PlatformWalletError::before_dispatch)?;
                let address_signer = NoStoredKeyAddressSigner::new(input_address_signer);
                match self
                    .identity
                    .register_from_addresses(
                        identity,
                        inputs,
                        output,
                        identity_index,
                        identity_signer,
                        &address_signer,
                        settings,
                    )
                    .await
                {
                    Ok(registered) => registered,
                    Err(_) if address_signer.refused_a_stored_key() => {
                        return Err(stored_input_key_refusal());
                    }
                    Err(error) => return Err(error),
                }
            }
        };
        self.platform
            .reconcile_address_infos(&address_infos, proof_height, "identity registration")
            .await;
        Ok(registered_identity)
    }

    /// Transfer credits from an identity to platform addresses and reconcile
    /// any wallet-owned recipient addresses from the proof-attested `AddressInfos`.
    pub async fn transfer_credits_to_addresses_with_external_signer<S>(
        &self,
        identity_id: &Identifier,
        recipient_addresses: BTreeMap<PlatformAddress, Credits>,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<Credits, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let (address_infos, new_balance, proof_height) = self
            .identity
            .transfer_credits_to_addresses_with_external_signer(
                identity_id,
                recipient_addresses,
                signer,
                settings,
            )
            .await?;
        self.platform
            .reconcile_address_infos(&address_infos, proof_height, "credit transfer to addresses")
            .await;
        Ok(new_balance)
    }

    /// Whether this wallet's public contact requests wait for its private
    /// payments from an earlier process to be restored.
    pub async fn private_payments_held(&self) -> bool {
        self.persister.private_payments_unrestored()
            || self
                .identity
                .dashpay()
                .any_private_payments_unrestored()
                .await
    }

    // -----------------------------------------------------------------
    // Persistence & changeset application
    // -----------------------------------------------------------------

    // TODO: What these methods for? can we remove? Don't deelete this todo
    /// Queue a changeset for later persistence.
    pub fn queue_persist(&self, changeset: PlatformWalletChangeSet) {
        if let Err(e) = self.persister.store(changeset) {
            tracing::error!(
                error = %e,
                wallet_id = %hex::encode(self.wallet_id),
                "Failed to queue changeset for persistence"
            );
        }
    }

    /// Flush all queued changesets to the storage backend.
    pub fn flush_persist(&self) -> Result<(), PersistenceError> {
        self.persister.flush()
    }

    /// Load persisted state for this wallet inline (without `spawn_blocking`).
    pub fn load_persisted(&self) -> Result<ClientStartState, PersistenceError> {
        self.persister.load()
    }

    /// Apply a [`PlatformWalletChangeSet`] to this wallet's in-memory state.
    pub async fn apply(&self, changeset: PlatformWalletChangeSet) -> Result<(), ApplyError> {
        let pa_sync_state = changeset.platform_addresses.as_ref().map(|pa| {
            (
                pa.sync_height,
                pa.sync_timestamp,
                pa.last_known_recent_block,
            )
        });
        let p2pqkh_addresses = changeset
            .platform_addresses
            .as_ref()
            .map(|pa| pa.p2pqkh_addresses.clone())
            .unwrap_or_default();

        {
            let mut wm = self.wallet_manager.write().await;
            if !self.platform.is_registered(&wm) {
                return Err(ApplyError::WalletNotFound(self.wallet_id));
            }
            let (wallet, info) = wm
                .get_wallet_mut_and_info_mut(&self.wallet_id)
                .ok_or(ApplyError::WalletNotFound(self.wallet_id))?;
            info.apply_changeset(wallet, changeset)?;
        }

        self.platform.apply_p2pqkh_entries(&p2pqkh_addresses);
        if let Some((height, timestamp, recent_block)) = pa_sync_state {
            self.platform
                .apply_sync_state(height, timestamp, recent_block)
                .await;
        }
        Ok(())
    }

    /// Load persisted platform-address state and replace the wallet's in-memory copy.
    pub async fn load_and_apply_persisted(
        &self,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let provider = self
            .platform
            .try_lock_for_reload()
            .map_err(|e| Box::new(e) as Box<dyn std::error::Error + Send + Sync>)?;
        let ClientStartState {
            mut platform_addresses,
            wallets: _,
            #[cfg(feature = "shielded")]
                shielded: _,
            retained_private_contact_scan_states: _,
        } = self.load_persisted()?;

        if let Some(persisted) = platform_addresses.remove(&self.wallet_id) {
            self.platform
                .take_persisted(provider, persisted)
                .await
                .map_err(|e| Box::new(e) as Box<dyn std::error::Error + Send + Sync>)?;
        }

        Ok(())
    }

    // -----------------------------------------------------------------
    // DashPay profile publication (enforces shielded-address policy)
    // -----------------------------------------------------------------

    /// Create (`create = true`) or update `identity_id`'s DashPay profile,
    /// enforcing shielded-address preparation and generation liveness checks.
    pub async fn write_dashpay_profile<S>(
        &self,
        identity_id: &Identifier,
        input: ProfileUpdate,
        signer: &S,
        create: bool,
    ) -> Result<DashPayProfile, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let _lifecycle = self.core().generation_payment_guard().await;
        if !self.core().is_current_generation().await {
            return Err(PlatformWalletError::WalletNotFound(hex::encode(
                self.wallet_id(),
            )));
        }
        #[cfg(not(feature = "shielded"))]
        if matches!(input.shielded_address, PaymentAddressUpdate::Set(_)) {
            return Err(PlatformWalletError::InvalidIdentityData(
                "Shielded address publication requires shielded support".to_string(),
            ));
        }
        #[cfg(feature = "shielded")]
        let prepared_coordinator = match &input.shielded_address {
            PaymentAddressUpdate::Set(_) => self.prepared_tip_coordinator(identity_id),
            PaymentAddressUpdate::Keep | PaymentAddressUpdate::Remove => None,
        };
        #[cfg(feature = "shielded")]
        let _coordinator_operation = match prepared_coordinator.as_ref() {
            Some(coordinator) => Some(coordinator.operation_guard().await),
            None => None,
        };
        #[cfg(all(test, feature = "shielded"))]
        before_publication_check(self).await;
        #[cfg(feature = "shielded")]
        if let PaymentAddressUpdate::Set(bytes) = &input.shielded_address {
            if let Some(address) = validated_shielded_address(bytes) {
                self.check_shielded_address_publication(identity_id, &address)
                    .await?;
            }
            let held = prepared_coordinator.as_ref().map(Arc::as_ptr);
            let recorded = self.prepared_tip_coordinator(identity_id);
            if held != recorded.as_ref().map(Arc::as_ptr) {
                return Err(PlatformWalletError::InvalidIdentityData(
                    "The identity's shielded account was prepared while this profile write \
                     was starting; write the profile again"
                        .to_string(),
                ));
            }
        }
        #[cfg(all(test, feature = "shielded"))]
        after_publication_check(self).await;
        let dashpay = self.identity.dashpay();
        if create {
            dashpay
                .create_profile_with_external_signer(identity_id, input, signer)
                .await
        } else {
            dashpay
                .update_profile_with_external_signer(identity_id, input, signer)
                .await
        }
    }
}

impl std::fmt::Debug for PlatformWallet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PlatformWallet")
            .field("wallet_id", &hex::encode(self.wallet_id))
            .finish()
    }
}

// ---------------------------------------------------------------------------
// Wallet state guard types — lock WalletManager, deref to PlatformWalletInfo
// ---------------------------------------------------------------------------

/// Read guard that locks `WalletManager` and derefs to `PlatformWalletInfo`.
pub struct WalletStateReadGuard<'a> {
    guard: RwLockReadGuard<'a, WalletManager<PlatformWalletInfo>>,
    wallet_id: WalletId,
}

impl<'a> WalletStateReadGuard<'a> {
    /// Access the immutable `Wallet` (key material).
    pub fn wallet(&self) -> &Wallet {
        self.guard
            .get_wallet(&self.wallet_id)
            .expect("wallet exists in guard")
    }

    /// Fallible form of [`Self::wallet`] for concurrent removal / FFI boundaries.
    pub fn try_wallet(&self) -> Option<&Wallet> {
        self.guard.get_wallet(&self.wallet_id)
    }
}

impl Deref for WalletStateReadGuard<'_> {
    type Target = PlatformWalletInfo;
    fn deref(&self) -> &PlatformWalletInfo {
        self.guard
            .get_wallet_info(&self.wallet_id)
            .expect("wallet exists in guard")
    }
}

/// Write guard that locks `WalletManager` and derefs mutably to `PlatformWalletInfo`.
pub struct WalletStateWriteGuard<'a> {
    guard: RwLockWriteGuard<'a, WalletManager<PlatformWalletInfo>>,
    wallet_id: WalletId,
}

impl<'a> WalletStateWriteGuard<'a> {
    /// Access the immutable `Wallet` (key material).
    pub fn wallet(&self) -> &Wallet {
        self.guard
            .get_wallet(&self.wallet_id)
            .expect("wallet exists in guard")
    }
}

impl Deref for WalletStateWriteGuard<'_> {
    type Target = PlatformWalletInfo;
    fn deref(&self) -> &PlatformWalletInfo {
        self.guard
            .get_wallet_info(&self.wallet_id)
            .expect("wallet exists in guard")
    }
}

impl DerefMut for WalletStateWriteGuard<'_> {
    fn deref_mut(&mut self) -> &mut PlatformWalletInfo {
        self.guard
            .get_wallet_info_mut(&self.wallet_id)
            .expect("wallet exists in guard")
    }
}

#[cfg(test)]
mod profile_write_tests {
    use dashcore::Network;
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;
    use simple_signer::signer::SimpleSigner;

    use super::*;
    use crate::test_support::doubles::NoopEventHandler;
    use crate::wallet::persister::NoPlatformPersistence;
    #[cfg(feature = "shielded")]
    use crate::wallet::shielded::OrchardKeySet;
    use crate::PlatformWalletManager;

    async fn testnet_wallet(
        manager: &PlatformWalletManager<NoPlatformPersistence>,
    ) -> Arc<PlatformWallet> {
        manager
            .create_wallet_from_seed_bytes(
                Network::Testnet,
                &[42; 64],
                WalletAccountCreationOptions::None,
                Some(0),
            )
            .await
            .unwrap()
    }

    fn manager() -> PlatformWalletManager<NoPlatformPersistence> {
        PlatformWalletManager::new(
            Arc::new(Sdk::new_mock()),
            Arc::new(NoPlatformPersistence),
            Arc::new(NoopEventHandler),
        )
    }

    #[cfg(not(feature = "shielded"))]
    #[tokio::test]
    async fn should_reject_shielded_profile_addresses_without_shielded_support() {
        let manager = manager();
        let wallet = testnet_wallet(&manager).await;
        let result = wallet
            .write_dashpay_profile(
                &Identifier::from([7; 32]),
                ProfileUpdate {
                    shielded_address: PaymentAddressUpdate::Set(vec![0; 43]),
                    ..Default::default()
                },
                &SimpleSigner::default(),
                false,
            )
            .await;
        assert!(matches!(
            result,
            Err(PlatformWalletError::InvalidIdentityData(message))
                if message.contains("requires shielded support")
        ));
    }

    #[cfg(feature = "shielded")]
    #[tokio::test]
    async fn should_refuse_a_shielded_profile_address_before_shielded_is_bound() {
        let manager = manager();
        let wallet = testnet_wallet(&manager).await;
        let own = OrchardKeySet::from_seed(&[42; 64], Network::Testnet, 0)
            .unwrap()
            .default_address
            .to_raw_address_bytes();
        for create in [true, false] {
            let result = wallet
                .write_dashpay_profile(
                    &Identifier::from([7; 32]),
                    ProfileUpdate {
                        shielded_address: PaymentAddressUpdate::Set(own.to_vec()),
                        ..Default::default()
                    },
                    &SimpleSigner::default(),
                    create,
                )
                .await;
            assert!(
                matches!(result, Err(PlatformWalletError::ShieldedNotBound)),
                "{result:?}"
            );
        }
    }

    #[tokio::test]
    async fn should_refuse_a_profile_write_from_a_removed_or_replaced_wallet() {
        async fn assert_profile_write_refused(wallet: &PlatformWallet) {
            for create in [true, false] {
                assert!(matches!(
                    wallet
                        .write_dashpay_profile(
                            &Identifier::default(),
                            ProfileUpdate::default(),
                            &SimpleSigner::default(),
                            create,
                        )
                        .await,
                    Err(PlatformWalletError::WalletNotFound(_))
                ));
            }
        }

        let manager = manager();
        let old = testnet_wallet(&manager).await;
        let id = old.wallet_id();
        manager.remove_wallet(&id).await.unwrap();
        assert_profile_write_refused(&old).await;

        let current = testnet_wallet(&manager).await;
        assert_eq!(current.wallet_id(), id);
        assert_profile_write_refused(&old).await;
    }
}
