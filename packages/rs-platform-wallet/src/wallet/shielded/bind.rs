//! Shielded binding, account registration, and per-wallet shielded state on [`PlatformWallet`].

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};

use dpp::prelude::Identifier;
use tokio::sync::Mutex as AsyncMutex;

use super::private_payment_restore::PrivatePaymentRestores;
use super::tips::PreparedTipAccount;
use super::{
    is_shielded_identity_account, AccountViewingKeys, NetworkShieldedCoordinator, OrchardKeySet,
    SubwalletId,
};
use crate::changeset::{
    ClientStartState, PersistenceCapabilities, PlatformWalletChangeSet, ShieldedChangeSet,
};
use crate::error::PlatformWalletError;
use crate::util::lock_unpoisoned;
use crate::wallet::platform_wallet::{PlatformWallet, WalletId};

/// A coordinator a wallet handle's shielded keys were installed on, paired
/// with its clear generation at install time so a later Clear is detectable.
#[derive(Clone)]
pub(crate) struct ShieldedBinding {
    pub(crate) coordinator: Weak<NetworkShieldedCoordinator>,
    pub(crate) clear_generation: u64,
}

/// Consolidated per-wallet shielded runtime state held on [`PlatformWallet`].
///
/// `shielded_keys`, `shield_guard`, and `shielded_config_lock` remain directly
/// on `PlatformWallet` for existing crate-internal callers; all remaining
/// shielded synchronization and session state lives here.
#[derive(Clone, Default)]
pub(crate) struct ShieldedWalletState {
    /// Arrival-order turn lock for shield-class operations waiting for `shield_guard`.
    pub(crate) shield_turn: Arc<AsyncMutex<()>>,
    /// Tip account each identity's address was last prepared for in this session.
    pub(crate) prepared_tip_accounts: Arc<Mutex<BTreeMap<Identifier, PreparedTipAccount>>>,
    /// Non-blocking single-flight guard for shielded tip sends.
    pub(crate) tip_send_in_progress: Arc<AsyncMutex<()>>,
    /// Set once the wallet has been removed from the manager to prevent late binds.
    pub(crate) shielded_detached: Arc<AtomicBool>,
    /// Coordinator and clear generation this handle's viewing keys were installed on.
    pub(crate) shielded_binding: Arc<Mutex<Option<ShieldedBinding>>>,
    /// Per-generation private contact payment restoration tracking.
    pub(crate) private_payment_restores: Arc<Mutex<PrivatePaymentRestores>>,
    /// Test seam: when set, fund-from-asset-lock proof construction fails immediately.
    #[cfg(test)]
    pub(crate) fail_shield_from_asset_lock_proof: Arc<AtomicBool>,
}

/// Refuse any account index reserved for identity accounts in a caller's ordinary account list.
pub(crate) fn ensure_ordinary_shielded_accounts(
    accounts: &[u32],
) -> Result<(), PlatformWalletError> {
    match accounts
        .iter()
        .find(|account| is_shielded_identity_account(**account))
    {
        Some(account) => Err(PlatformWalletError::InvalidParameter(format!(
            "shielded account {account} is in the range reserved for identity accounts; an \
             identity's account is bound from the identity, not by its number"
        ))),
        None => Ok(()),
    }
}

fn ensure_persisted_fvk_matches(
    wallet_id: WalletId,
    account: u32,
    views: &AccountViewingKeys,
    start: &ClientStartState,
) -> Result<(), PlatformWalletError> {
    let id = SubwalletId::new(wallet_id, account);
    if let Some(persisted) = start.shielded.viewing_keys.get(&id) {
        if persisted.as_slice() != views.to_fvk_bytes().as_slice() {
            return Err(PlatformWalletError::ShieldedKeyDerivation(format!(
                "persisted shielded viewing key for account {account} differs from the one \
                 derived from this seed; clear shielded state before binding a re-keyed account"
            )));
        }
    }
    Ok(())
}

impl PlatformWallet {
    /// Require `SHIELDED_FVK_RESTART` persistence capability.
    fn require_fvk_restart_capability(&self, context: &str) -> Result<(), PlatformWalletError> {
        let required = PersistenceCapabilities::SHIELDED_FVK_RESTART;
        let capabilities = self.persister.persistence_capabilities();
        if !capabilities.contains(required) {
            let missing = capabilities.missing(required);
            return Err(PlatformWalletError::Persistence(format!(
                "{context} requires persistence capabilities {:?} (missing mask 0x{:x})",
                missing.names(),
                missing.bits(),
            )));
        }
        Ok(())
    }

    /// Persist one or more `(account, fvk_bytes)` viewing-key rows to the host persister.
    fn persist_viewing_keys(
        &self,
        entries: impl IntoIterator<Item = (u32, [u8; 96])>,
        context: &str,
    ) -> Result<(), PlatformWalletError> {
        let mut cs = ShieldedChangeSet::default();
        for (account, fvk) in entries {
            cs.record_viewing_key(SubwalletId::new(self.wallet_id, account), fvk);
        }
        self.persister
            .store(PlatformWalletChangeSet {
                shielded: Some(cs),
                ..Default::default()
            })
            .map_err(|e| PlatformWalletError::Persistence(format!("{context}: {e}")))
    }

    /// Shared pre-bind validation and account-set expansion for both seed-backed
    /// and persisted-FVK bind paths.
    async fn prepare_bind_accounts(
        &self,
        accounts: &[u32],
        seed: Option<&[u8]>,
    ) -> Result<(ClientStartState, BTreeSet<u32>), PlatformWalletError> {
        self.require_fvk_restart_capability("shielded seedless restart")?;
        if accounts.is_empty() {
            return Err(PlatformWalletError::ShieldedKeyDerivation(
                "shielded wallet requires at least one account".to_string(),
            ));
        }
        self.ensure_shielded_attached()?;
        if let Some(seed) = seed {
            self.ensure_seed_of_this_wallet(seed)?;
        }
        let mut expanded: BTreeSet<u32> = accounts.iter().copied().collect();
        expanded.extend(self.discovered_tip_accounts().await?);
        let start = self
            .persister
            .load()
            .map_err(PlatformWalletError::from_load_failure)?;
        // Keep retired identity accounts scanning even after the identity is removed locally.
        expanded.extend(
            start
                .shielded
                .viewing_keys
                .keys()
                .filter(|id| {
                    id.wallet_id == self.wallet_id && is_shielded_identity_account(id.account_index)
                })
                .map(|id| id.account_index),
        );
        Ok((start, expanded))
    }

    /// Bind a shielded (Orchard) sub-wallet to this `PlatformWallet` from `seed`.
    ///
    /// Derives ZIP-32 viewing keys for `accounts` plus discovered/retired identity
    /// accounts, persists their 96-byte FVKs for seedless restart, and installs
    /// them on this handle and `coordinator`. Never retains `seed` or any ASK.
    pub async fn bind_shielded(
        &self,
        seed: &[u8],
        accounts: &[u32],
        coordinator: &Arc<NetworkShieldedCoordinator>,
    ) -> Result<(), PlatformWalletError> {
        ensure_ordinary_shielded_accounts(accounts)?;
        coordinator.ensure_network(self.sdk.network)?;
        let snapshot_generation = coordinator.clear_generation();
        let _lifecycle = self.core().generation_payment_guard().await;
        let _operation = coordinator.operation_guard().await;
        let _config = self.shielded_config_lock.lock().await;
        self.ensure_no_other_shielded_coordinator(coordinator)?;
        self.bind_shielded_locked_unfenced(seed, accounts, coordinator, snapshot_generation)
            .await
    }

    /// [`Self::bind_shielded`] for a caller holding the generation lifecycle guard,
    /// coordinator operation guard, and `shielded_config_lock`.
    pub(crate) async fn bind_shielded_locked_unfenced(
        &self,
        seed: &[u8],
        accounts: &[u32],
        coordinator: &Arc<NetworkShieldedCoordinator>,
        snapshot_generation: u64,
    ) -> Result<(), PlatformWalletError> {
        let (start, accounts) = self.prepare_bind_accounts(accounts, Some(seed)).await?;
        let network = self.sdk.network;
        let mut account_views: BTreeMap<u32, AccountViewingKeys> = BTreeMap::new();
        for account in accounts {
            let ks = OrchardKeySet::from_seed(seed, network, account)?;
            let views = ks.viewing_keys();
            ensure_persisted_fvk_matches(self.wallet_id, account, &views, &start)?;
            account_views.insert(account, views);
        }

        self.persist_viewing_keys(
            account_views
                .iter()
                .map(|(&account, views)| (account, views.to_fvk_bytes())),
            "failed to persist shielded viewing keys before bind",
        )?;

        self.install_shielded_views(account_views, coordinator, start, snapshot_generation)
            .await
    }

    /// Bind the shielded sub-wallet from persisted viewing keys without touching
    /// the wallet seed. Returns `Ok(false)` if any required account lacks a
    /// persisted FVK; malformed persisted FVKs return `Err`.
    pub async fn bind_shielded_from_persisted(
        &self,
        accounts: &[u32],
        coordinator: &Arc<NetworkShieldedCoordinator>,
    ) -> Result<bool, PlatformWalletError> {
        ensure_ordinary_shielded_accounts(accounts)?;
        coordinator.ensure_network(self.sdk.network)?;
        let snapshot_generation = coordinator.clear_generation();
        let _lifecycle = self.core().generation_payment_guard().await;
        let _operation = coordinator.operation_guard().await;
        let _config = self.shielded_config_lock.lock().await;
        self.ensure_no_other_shielded_coordinator(coordinator)?;

        let (start, accounts) = self.prepare_bind_accounts(accounts, None).await?;
        let mut account_views: BTreeMap<u32, AccountViewingKeys> = BTreeMap::new();
        for account in accounts {
            let id = SubwalletId::new(self.wallet_id, account);
            let Some(fvk_bytes) = start.shielded.viewing_keys.get(&id) else {
                return Ok(false);
            };
            let fvk_bytes: &[u8; 96] = fvk_bytes.as_slice().try_into().map_err(|_| {
                PlatformWalletError::ShieldedKeyDerivation(format!(
                    "persisted viewing key for account {account} is {} bytes, expected 96",
                    fvk_bytes.len()
                ))
            })?;
            account_views.insert(account, AccountViewingKeys::from_fvk_bytes(fvk_bytes)?);
        }
        self.install_shielded_views(account_views, coordinator, start, snapshot_generation)
            .await?;
        Ok(true)
    }

    /// Shared tail of both bind paths: install views in one coordinator
    /// transaction, then restore (or defer) private contact request payments.
    async fn install_shielded_views(
        &self,
        account_views: BTreeMap<u32, AccountViewingKeys>,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        start: ClientStartState,
        snapshot_generation: u64,
    ) -> Result<(), PlatformWalletError> {
        self.install_shielded_views_in_one_transaction(
            account_views,
            coordinator,
            start,
            snapshot_generation,
        )
        .await?;
        self.restore_private_payments_or_defer(coordinator).await;
        Ok(())
    }

    /// Atomically register viewing keys on `coordinator`, publish them on this
    /// handle, and rehydrate persisted shielded state if not already hydrated.
    async fn install_shielded_views_in_one_transaction(
        &self,
        account_views: BTreeMap<u32, AccountViewingKeys>,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        start: ClientStartState,
        snapshot_generation: u64,
    ) -> Result<(), PlatformWalletError> {
        // Serialize registration with identity-shield proof construction.
        let _shield_guard = self.shield_guard.lock().await;
        let install = coordinator.begin_install(self.wallet_id).await;

        self.ensure_shielded_attached()?;

        if let Some(account) = install.conflicting_account(&account_views).await {
            return Err(PlatformWalletError::ShieldedKeyDerivation(format!(
                "account {account} is already bound to a different shielded viewing key; \
                 clear shielded state before binding a re-keyed account"
            )));
        }

        let identical = install.registration_matches(&account_views).await;
        install
            .register(account_views.clone(), self.persister.clone())
            .await?;
        *lock_unpoisoned(&self.shielded.shielded_binding) = Some(ShieldedBinding {
            coordinator: Arc::downgrade(coordinator),
            clear_generation: coordinator.clear_generation(),
        });
        *self.shielded_keys.write().await = Some(account_views);

        if identical && install.is_hydrated().await {
            return Ok(());
        }

        if install.snapshot_predates_clear(snapshot_generation) {
            install.mark_hydrated(false).await;
            tracing::info!(
                wallet_id = %hex::encode(self.wallet_id),
                "Skipped shielded snapshot restore: shielded state was cleared while binding"
            );
            return Ok(());
        }

        match install.restore(&start.shielded).await {
            Ok(()) => install.mark_hydrated(true).await,
            Err(e) => {
                install.mark_hydrated(false).await;
                tracing::warn!(
                    wallet_id = %hex::encode(self.wallet_id),
                    error = %e,
                    "Failed to restore shielded snapshot at bind time"
                );
                return Err(e);
            }
        }
        Ok(())
    }

    /// Add another ordinary ZIP-32 account to the already-bound shielded
    /// sub-wallet. Returns `ShieldedNotBound` if unbound or cleared since bind.
    pub async fn shielded_add_account(
        &self,
        seed: &[u8],
        account: u32,
    ) -> Result<(), PlatformWalletError> {
        ensure_ordinary_shielded_accounts(&[account])?;
        self.ensure_seed_of_this_wallet(seed)?;
        self.require_fvk_restart_capability("shielded account persistence")?;

        let _lifecycle = self.core().generation_payment_guard().await;
        let coordinator = self
            .shielded_binding()
            .and_then(|binding| binding.coordinator.upgrade());
        let _operation = match coordinator.as_ref() {
            Some(coordinator) => Some(coordinator.operation_guard().await),
            None => None,
        };
        let _config = self.shielded_config_lock.lock().await;
        self.ensure_shielded_attached()?;
        self.ensure_shielded_binding_stands(coordinator.as_ref())?;

        // Keep host I/O outside `shielded_keys` lock to avoid deadlocks with concurrent binds.
        {
            let slot = self.shielded_keys.read().await;
            let keys = slot.as_ref().ok_or(PlatformWalletError::ShieldedNotBound)?;
            if keys.contains_key(&account) {
                return Ok(());
            }
        }
        let views = OrchardKeySet::from_seed(seed, self.sdk.network, account)?.viewing_keys();
        let start = self
            .persister
            .load()
            .map_err(PlatformWalletError::from_load_failure)?;
        ensure_persisted_fvk_matches(self.wallet_id, account, &views, &start)?;
        self.persist_viewing_keys(
            [(account, views.to_fvk_bytes())],
            &format!("failed to persist shielded viewing key for account {account}"),
        )?;

        self.ensure_shielded_attached()?;
        let mut slot = self.shielded_keys.write().await;
        let keys = slot.as_mut().ok_or(PlatformWalletError::ShieldedNotBound)?;
        keys.insert(account, views);
        Ok(())
    }

    /// Whether the shielded sub-wallet has been bound via [`Self::bind_shielded`].
    pub async fn is_shielded_bound(&self) -> bool {
        self.shielded_keys.read().await.is_some()
    }

    /// The coordinator this handle's shielded keys were last installed on.
    pub(crate) fn shielded_binding(&self) -> Option<ShieldedBinding> {
        lock_unpoisoned(&self.shielded.shielded_binding).clone()
    }

    /// `ShieldedNotBound` unless the installed keys match `admitted` with no Clear since.
    fn ensure_shielded_binding_stands(
        &self,
        admitted: Option<&Arc<NetworkShieldedCoordinator>>,
    ) -> Result<(), PlatformWalletError> {
        let Some(binding) = self.shielded_binding() else {
            return Ok(());
        };
        match (binding.coordinator.upgrade(), admitted) {
            (None, _) => Ok(()),
            (Some(bound), Some(admitted))
                if Arc::ptr_eq(&bound, admitted)
                    && bound.clear_generation() == binding.clear_generation =>
            {
                Ok(())
            }
            _ => Err(PlatformWalletError::ShieldedNotBound),
        }
    }

    /// Refuse `coordinator` while this handle is bound on another live coordinator.
    fn ensure_no_other_shielded_coordinator(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
    ) -> Result<(), PlatformWalletError> {
        let bound_elsewhere = self
            .shielded_binding()
            .and_then(|binding| binding.coordinator.upgrade())
            .is_some_and(|bound| !Arc::ptr_eq(&bound, coordinator));
        if bound_elsewhere {
            return Err(PlatformWalletError::InvalidParameter(
                "this wallet is bound on another shielded coordinator, which still exists; \
                 a wallet has one coordinator"
                    .to_string(),
            ));
        }
        Ok(())
    }

    /// `ShieldedNotBound` unless this handle's keys were installed on `coordinator`
    /// with no Clear since. Caller must hold `coordinator`'s operation admission.
    pub(crate) fn ensure_shielded_bound_on(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
    ) -> Result<(), PlatformWalletError> {
        let stands = self.shielded_binding().is_some_and(|binding| {
            binding
                .coordinator
                .upgrade()
                .is_some_and(|bound| Arc::ptr_eq(&bound, coordinator))
                && coordinator.clear_generation() == binding.clear_generation
        });
        if stands {
            Ok(())
        } else {
            Err(PlatformWalletError::ShieldedNotBound)
        }
    }

    /// Refuse calls on a wallet handle that has been removed from the manager.
    pub(crate) fn ensure_shielded_attached(&self) -> Result<(), PlatformWalletError> {
        if self.shielded.shielded_detached.load(Ordering::Acquire) {
            return Err(PlatformWalletError::WalletNotFound(format!(
                "{} was removed from the manager; the shielded call was refused",
                hex::encode(self.wallet_id)
            )));
        }
        Ok(())
    }

    /// Mark this wallet as removed from the manager and drop session-prepared tip
    /// accounts. Must be called before `coordinator.unregister_wallet`.
    pub(crate) fn mark_shielded_detached(&self) {
        self.shielded
            .shielded_detached
            .store(true, Ordering::Release);
        lock_unpoisoned(&self.shielded.prepared_tip_accounts).clear();
    }
}
