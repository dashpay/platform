use super::*;
use crate::WalletResult;
use tokio::sync::MutexGuard;

impl PlatformWallet {
    pub(in crate::wallet) async fn begin_shielded_bind(
        &self,
    ) -> WalletResult<(MutexGuard<'_, ()>, RwLockReadGuard<'_, ()>)> {
        let funding = self.shielded().funding.lock().await;
        let lifecycle = self.core().generation_payment_guard().await;
        self.ensure_shielded_attached()?;
        if !self.core().is_current_generation().await {
            return Err(PlatformWalletError::WalletNotFound(hex::encode(
                self.wallet_id(),
            )));
        }
        Ok((funding, lifecycle))
    }

    /// Bind Orchard accounts and queue their 96-byte full viewing keys for
    /// [`Self::bind_shielded_from_persisted`]. Supply this wallet's 32–252 byte BIP-39 seed and
    /// zeroize it on return. The wallet checks the root public key against the wallet ID before
    /// storing anything and retains only viewing material, not the seed or spending authority. Each
    /// spend requires fresh authorization.
    ///
    /// Provide a nonempty list of ordinary accounts (`&[0]` for the default), not the previously
    /// bound set. Indexed identities and persisted identity viewing keys add scanning accounts
    /// automatically, including those of removed identities. Do not pass reserved identity indices.
    /// Rebinding replaces the view on the same coordinator. A different network or a different
    /// coordinator while the original is alive is refused.
    ///
    /// Do not hold the lifecycle gate or coordinator admission when calling. Binding waits for
    /// funding without either, then checks the registration and holds both through installation.
    /// Removal can cancel funding while a bind is queued. Once admitted, removal waits and a
    /// concurrent clear is refused. A bind that waited for a clear skips the old snapshot.
    pub async fn bind_shielded(
        &self,
        seed: &[u8],
        accounts: &[u32],
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
    ) -> WalletResult<()> {
        ensure_ordinary_shielded_accounts(accounts)?;
        coordinator.ensure_network(self.sdk().network)?;
        let snapshot_generation = coordinator.clear_generation();
        let _binding = self.begin_shielded_bind().await?;
        let _operation = coordinator.admit_operation().await?;
        let _config = self.shielded().config.lock().await;
        self.ensure_no_other_shielded_coordinator(coordinator)?;
        self.bind_shielded_locked_unfenced(seed, accounts, coordinator, snapshot_generation)
            .await
    }

    pub(crate) async fn bind_shielded_locked_unfenced(
        &self,
        seed: &[u8],
        accounts: &[u32],
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
        snapshot_generation: u64,
    ) -> WalletResult<()> {
        use super::super::shielded::{AccountViewingKeys, OrchardKeySet, SubwalletId};
        let required = crate::changeset::PersistenceCapabilities::SHIELDED_FVK_RESTART;
        let capabilities = self.persister().persistence_capabilities();
        if !capabilities.contains(required) {
            let missing = capabilities.missing(required);
            return Err(PlatformWalletError::Persistence(format!(
                "shielded seedless restart requires persistence capabilities {:?} \
                 (missing mask 0x{:x})",
                missing.names(),
                missing.bits(),
            )));
        }
        if accounts.is_empty() {
            return Err(PlatformWalletError::ShieldedKeyDerivation(
                "shielded wallet requires at least one account".to_string(),
            ));
        }
        self.ensure_seed_of_this_wallet(seed)?;
        let network = self.sdk().network;
        let mut accounts: std::collections::BTreeSet<u32> = accounts.iter().copied().collect();
        accounts.extend(self.discovered_tip_accounts().await?);
        let start = self
            .persister()
            .load()
            .map_err(PlatformWalletError::from_load_failure)?;
        accounts.extend(
            start
                .shielded
                .viewing_keys
                .keys()
                .filter(|id| {
                    id.wallet_id == self.wallet_id()
                        && super::super::shielded::is_shielded_identity_account(id.account_index)
                })
                .map(|id| id.account_index),
        );
        // A Clear wipes those rows; the coordinator's store keeps their account numbers through it.
        accounts.extend(coordinator.kept_identity_accounts(self.wallet_id()).await);
        let mut account_views: std::collections::BTreeMap<u32, AccountViewingKeys> =
            std::collections::BTreeMap::new();
        for &account in &accounts {
            let ks = OrchardKeySet::from_seed(seed, network, account)?;
            account_views.insert(account, ks.viewing_keys());
        }

        for (account, views) in &account_views {
            let id = SubwalletId::new(self.wallet_id(), *account);
            if let Some(persisted) = start.shielded.viewing_keys.get(&id) {
                if persisted.as_slice() != views.to_fvk_bytes().as_slice() {
                    return Err(PlatformWalletError::ShieldedKeyDerivation(format!(
                        "persisted shielded viewing key for account {account} differs from the \
                         one derived from this seed; clear shielded state before binding a \
                         re-keyed account"
                    )));
                }
            }
        }

        // Persist the viewing keys while the seed is legitimately present, so
        // every later launch can rebind seedlessly. Do not install the in-memory
        // keys when persistence rejects the write: that would advertise a
        // working shielded bind that cannot survive restart.
        let mut cs = crate::changeset::ShieldedChangeSet::default();
        for (account, views) in &account_views {
            cs.record_viewing_key(
                SubwalletId::new(self.wallet_id(), *account),
                views.to_fvk_bytes(),
            );
        }
        self.persister()
            .store(crate::changeset::PlatformWalletChangeSet {
                shielded: Some(cs),
                ..Default::default()
            })
            .map_err(PlatformWalletError::persistence_failure(
                "failed to persist shielded viewing keys before bind",
            ))?;

        self.install_shielded_views(account_views, coordinator, start, snapshot_generation)
            .await
    }

    /// Bind the shielded sub-wallet from viewing keys persisted by a prior seed-backed
    /// [`bind_shielded`](Self::bind_shielded), without touching the wallet seed.
    ///
    /// `accounts` are the ordinary accounts, as for [`bind_shielded`](Self::bind_shielded): the
    /// same identity accounts are added to them, so the bound set can be larger than the request.
    /// One of those without a persisted viewing key (an identity found since the last seed-backed
    /// bind) also returns `Ok(false)`. A `coordinator` of another network than this wallet's and an
    /// account number of the identity range are refused the same way, and the wallet generation's
    /// lifecycle gate and the coordinator's operation admission are held the same way: a caller
    /// must not hold either.
    pub async fn bind_shielded_from_persisted(
        &self,
        accounts: &[u32],
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
    ) -> WalletResult<bool> {
        use super::super::shielded::{AccountViewingKeys, SubwalletId};
        ensure_ordinary_shielded_accounts(accounts)?;
        coordinator.ensure_network(self.sdk().network)?;
        let snapshot_generation = coordinator.clear_generation();
        let _binding = self.begin_shielded_bind().await?;
        let _operation = coordinator.admit_operation().await?;
        let _config = self.shielded().config.lock().await;
        self.ensure_no_other_shielded_coordinator(coordinator)?;
        let required = crate::changeset::PersistenceCapabilities::SHIELDED_FVK_RESTART;
        let capabilities = self.persister().persistence_capabilities();
        if !capabilities.contains(required) {
            let missing = capabilities.missing(required);
            return Err(PlatformWalletError::Persistence(format!(
                "shielded seedless restart requires persistence capabilities {:?} \
                 (missing mask 0x{:x})",
                missing.names(),
                missing.bits(),
            )));
        }
        if accounts.is_empty() {
            return Err(PlatformWalletError::ShieldedKeyDerivation(
                "shielded wallet requires at least one account".to_string(),
            ));
        }
        let start = self
            .persister()
            .load()
            .map_err(PlatformWalletError::from_load_failure)?;
        let mut accounts: std::collections::BTreeSet<u32> = accounts.iter().copied().collect();
        accounts.extend(self.discovered_tip_accounts().await?);
        accounts.extend(
            start
                .shielded
                .viewing_keys
                .keys()
                .filter(|id| {
                    id.wallet_id == self.wallet_id()
                        && super::super::shielded::is_shielded_identity_account(id.account_index)
                })
                .map(|id| id.account_index),
        );
        // A Clear wipes those rows; the coordinator's store keeps their account numbers through it.
        accounts.extend(coordinator.kept_identity_accounts(self.wallet_id()).await);
        let mut account_views: std::collections::BTreeMap<u32, AccountViewingKeys> =
            std::collections::BTreeMap::new();
        for &account in &accounts {
            let id = SubwalletId::new(self.wallet_id(), account);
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

    /// Shared tail of the two bind paths: store the viewing-grade map on this handle, replace this
    /// wallet's registration on the coordinator, and rehydrate persisted notes / watermarks from
    /// `start` — the snapshot both callers have already loaded (one to reconstruct the viewing
    /// keys, the other to check them against the seed), so the restore never pays a second load.
    pub(super) async fn install_shielded_views(
        &self,
        account_views: std::collections::BTreeMap<u32, super::super::shielded::AccountViewingKeys>,
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
        start: crate::changeset::ClientStartState,
        snapshot_generation: u64,
    ) -> WalletResult<()> {
        self.install_shielded_views_in_one_transaction(
            account_views,
            coordinator,
            start,
            snapshot_generation,
        )
        .await?;
        // Before this wallet's SDK hands out an identity-contract nonce it reads the batches
        // the store keeps, without waiting for the store here.
        self.sdk()
            .register_persisted_batch_source(coordinator.batch_nonce_source());
        // After the install transaction: the restore takes the store and
        // wallet locks on its own.
        self.restore_private_payments_or_defer(coordinator).await;
        Ok(())
    }

    /// Restore this wallet's private contact request payments from `coordinator`'s store at once,
    /// or, while the store is busy, on a task once it frees. It never waits for the store, which a
    /// running scan may hold for minutes while a host binds on its UI thread.
    pub(crate) async fn restore_private_payments_or_defer(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
    ) -> Option<tokio::task::JoinHandle<()>> {
        let restore = self.private_payment_restore(coordinator);
        match restore.restore_and_release(false).await {
            Ok(Some(_)) => None,
            Ok(None) => {
                if restore.restored_from_this_store() || !restore.queue_deferred() {
                    return None;
                }
                tracing::debug!(
                    wallet_id = %hex::encode(self.wallet_id()),
                    "the shielded store is busy; private contact request payments are \
                     restored once it frees"
                );
                let restore = DeferredFinish(restore);
                Some(tokio::spawn(async move {
                    if let Err(error) = restore.0.restore_and_release(true).await {
                        tracing::warn!(
                            wallet_id = %hex::encode(restore.0.wallet_id),
                            %error,
                            "private contact request payments not restored; the wallet's \
                             contact requests stay held"
                        );
                    }
                }))
            }
            Err(error) => {
                tracing::warn!(
                    wallet_id = %hex::encode(self.wallet_id()),
                    %error,
                    "private contact request payments not restored at bind; the wallet's \
                     contact requests stay held until a restoration succeeds"
                );
                None
            }
        }
    }

    pub(super) async fn install_shielded_views_in_one_transaction(
        &self,
        account_views: std::collections::BTreeMap<u32, super::super::shielded::AccountViewingKeys>,
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
        start: crate::changeset::ClientStartState,
        snapshot_generation: u64,
    ) -> WalletResult<()> {
        let install = coordinator.begin_install(self.wallet_id()).await;

        // A wallet the manager has already removed must not be able to
        // re-register itself. Callers reach a bind through an
        // `Arc<PlatformWallet>` they resolved earlier and keep across
        // the (possibly seed-resolving, so arbitrarily long) bind, so
        // the removal can land in between; re-registering here would
        // resurrect the wallet on the coordinator, and the next sync
        // pass would re-fetch and re-persist shielded history the host
        // believes it deleted. Checked inside the transaction, which
        // `remove_wallet`'s unregister also has to take, so the two
        // cannot interleave.
        self.ensure_shielded_attached()?;

        if let Some(account) = install.conflicting_account(&account_views).await {
            return Err(PlatformWalletError::ShieldedKeyDerivation(format!(
                "account {account} is already bound to a different shielded viewing key; \
                 clear shielded state before binding a re-keyed account"
            )));
        }

        let identical = install.registration_matches(&account_views).await;

        install
            .register(account_views.clone(), self.persister().clone())
            .await?;
        *self
            .shielded()
            .binding
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(ShieldedBinding {
            coordinator: Arc::downgrade(coordinator),
            clear_generation: coordinator.clear_generation(),
        });
        *self.shielded().keys.write().await = Some(account_views);

        if identical && install.is_hydrated().await {
            return Ok(());
        }

        // Restore notes and watermarks additively: a rebind must not overwrite a live subwallet
        // with an older persisted snapshot.
        if install.snapshot_predates_clear(snapshot_generation) {
            install.mark_hydrated(false).await;
            tracing::info!(
                wallet_id = %hex::encode(self.wallet_id()),
                "Skipped shielded snapshot restore: shielded state was cleared while binding"
            );
            return Ok(());
        }

        match install.restore(&start.shielded).await {
            Ok(()) => install.mark_hydrated(true).await,
            Err(e) => {
                install.mark_hydrated(false).await;
                tracing::warn!(
                    wallet_id = %hex::encode(self.wallet_id()),
                    error = %e,
                    "Failed to restore shielded snapshot at bind time"
                );
                return Err(e);
            }
        }
        Ok(())
    }

    /// Add another ZIP-32 account to the already-bound shielded sub-wallet. Returns
    /// `ShieldedNotBound` if `bind_shielded` hasn't run yet. `seed` must be the wallet's own, as
    /// for [`bind_shielded`](Self::bind_shielded), and is refused with the same error otherwise.
    ///
    /// Holds the wallet generation's lifecycle gate as [`bind_shielded`](Self::bind_shielded) does:
    /// a caller must not hold it.
    ///
    /// Holds the operation admission of the coordinator the keys were installed on as well, so a
    /// Clear is refused while an add is in flight. Once a Clear has run since that bind this
    /// returns `ShieldedNotBound` and stores nothing: the Clear dropped the wallet's registration,
    /// so the wallet is bound again first. A caller must not hold the admission.
    pub async fn shielded_add_account(&self, seed: &[u8], account: u32) -> WalletResult<()> {
        use super::super::shielded::{OrchardKeySet, SubwalletId};
        ensure_ordinary_shielded_accounts(&[account])?;
        self.ensure_seed_of_this_wallet(seed)?;
        let required = crate::changeset::PersistenceCapabilities::SHIELDED_FVK_RESTART;
        let capabilities = self.persister().persistence_capabilities();
        if !capabilities.contains(required) {
            let missing = capabilities.missing(required);
            return Err(PlatformWalletError::Persistence(format!(
                "shielded account persistence requires capabilities {:?} \
                 (missing mask 0x{:x})",
                missing.names(),
                missing.bits(),
            )));
        }
        let _lifecycle = self.core().generation_payment_guard().await;
        let coordinator = self
            .shielded_binding()
            .and_then(|binding| binding.coordinator.upgrade());
        let _operation = match coordinator.as_ref() {
            Some(coordinator) => Some(coordinator.admit_operation().await?),
            None => None,
        };
        let _config = self.shielded().config.lock().await;
        self.ensure_shielded_attached()?;
        self.ensure_shielded_binding_stands(coordinator.as_ref())?;
        // Everything that calls into the host — the snapshot read below
        // and the viewing-key write further down — stays OUTSIDE the key
        // slot's lock. A host callback invoked while this write guard is
        // held would deadlock against a concurrent bind, which takes the
        // coordinator's lifecycle mutex and then this same slot: the
        // callback re-enters the FFI, waits on the lifecycle mutex, and
        // the bind holding it waits on the slot the callback's caller
        // never released. It also keeps the slot free for the address /
        // balance reads that run constantly while this does host I/O.
        {
            let slot = self.shielded().keys.read().await;
            let keys = slot.as_ref().ok_or(PlatformWalletError::ShieldedNotBound)?;
            if keys.contains_key(&account) {
                return Ok(());
            }
        }
        let views = OrchardKeySet::from_seed(seed, self.sdk().network, account)?.viewing_keys();
        let start = self
            .persister()
            .load()
            .map_err(PlatformWalletError::from_load_failure)?;
        let id = SubwalletId::new(self.wallet_id(), account);
        if let Some(persisted) = start.shielded.viewing_keys.get(&id) {
            if persisted.as_slice() != views.to_fvk_bytes().as_slice() {
                return Err(PlatformWalletError::ShieldedKeyDerivation(format!(
                    "persisted shielded viewing key for account {account} differs from the one \
                     derived from this seed; clear shielded state before binding a re-keyed \
                     account"
                )));
            }
        }
        let mut cs = crate::changeset::ShieldedChangeSet::default();
        cs.record_viewing_key(
            SubwalletId::new(self.wallet_id(), account),
            views.to_fvk_bytes(),
        );
        self.persister()
            .store(crate::changeset::PlatformWalletChangeSet {
                shielded: Some(cs),
                ..Default::default()
            })
            .map_err(|e| {
                PlatformWalletError::Persistence(format!(
                    "failed to persist shielded viewing key for account {account}: {e}"
                ))
            })?;
        // Re-check detachment before mutating the handle: the host I/O
        // above can take arbitrarily long, and a removal completing in
        // that window means this account must not be installed.
        self.ensure_shielded_attached()?;
        let mut slot = self.shielded().keys.write().await;
        let keys = slot.as_mut().ok_or(PlatformWalletError::ShieldedNotBound)?;
        keys.insert(account, views);
        Ok(())
    }

    /// Whether the shielded sub-wallet has been bound via
    /// [`bind_shielded`](Self::bind_shielded).
    pub async fn is_shielded_bound(&self) -> bool {
        self.shielded().keys.read().await.is_some()
    }

    pub(super) fn shielded_binding(&self) -> Option<ShieldedBinding> {
        self.shielded()
            .binding
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub(super) fn ensure_shielded_binding_stands(
        &self,
        admitted: Option<&Arc<NetworkShieldedCoordinator>>,
    ) -> WalletResult<()> {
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

    fn ensure_no_other_shielded_coordinator(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
    ) -> WalletResult<()> {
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

    pub(crate) fn ensure_shielded_bound_on(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
    ) -> WalletResult<()> {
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

    pub(crate) fn ensure_shielded_attached(&self) -> WalletResult<()> {
        if self
            .shielded()
            .detached
            .load(std::sync::atomic::Ordering::Acquire)
        {
            return Err(PlatformWalletError::WalletNotFound(format!(
                "{} was removed from the manager; the shielded call was refused",
                hex::encode(self.wallet_id())
            )));
        }
        Ok(())
    }

    pub(crate) fn mark_shielded_detached(&self) {
        self.shielded()
            .detached
            .store(true, std::sync::atomic::Ordering::Release);
        self.shielded()
            .prepared_tips
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }

    /// Bound ZIP-32 account indices on the shielded sub-wallet,
    /// in ascending order. Empty if not bound.
    pub async fn shielded_account_indices(&self) -> Vec<u32> {
        self.shielded()
            .keys
            .read()
            .await
            .as_ref()
            .map(|keys| keys.keys().copied().collect())
            .unwrap_or_default()
    }

    /// The ordinary (non-identity) ZIP-32 account indices bound on the shielded sub-wallet, in
    /// ascending order: the accounts a host passes to bind this wallet again.
    ///
    /// They survive a Clear, which drops the coordinator's registration but not the keys this
    /// handle holds, so a host reads them here after a Clear instead of falling back to the default
    /// accounts. Empty for a wallet never bound on this handle.
    pub async fn shielded_ordinary_account_indices(&self) -> Vec<u32> {
        self.shielded_account_indices()
            .await
            .into_iter()
            .filter(|account| !is_shielded_identity_account(*account))
            .collect()
    }

    /// The default Orchard payment address for `account` on this wallet, as the raw 43-byte
    /// representation. Returns `None` if the shielded sub-wallet hasn't been bound or `account`
    /// isn't bound on it. Hosts apply their own bech32m encoding (HRP + 0x10 type byte) on top.
    pub async fn shielded_default_address(&self, account: u32) -> Option<[u8; 43]> {
        let guard = self.shielded().keys.read().await;
        guard
            .as_ref()
            .and_then(|keys| keys.get(&account))
            .map(|ks| ks.default_address.to_raw_address_bytes())
    }

    /// A fresh Orchard payment address for `account` at a random
    /// diversifier index, as the raw 43-byte representation
    /// ([`AccountViewingKeys::fresh_address`](super::super::shielded::AccountViewingKeys::fresh_address)).
    /// `Ok(None)` if the shielded sub-wallet hasn't been bound or
    /// `account` isn't bound on it. Writes no state.
    ///
    /// # Errors
    ///
    /// Returns an error when the OS CSPRNG fails.
    pub async fn shielded_fresh_address(&self, account: u32) -> WalletResult<Option<[u8; 43]>> {
        let guard = self.shielded().keys.read().await;
        let Some(views) = guard.as_ref().and_then(|keys| keys.get(&account)) else {
            return Ok(None);
        };
        Ok(Some(views.fresh_address()?.to_raw_address_bytes()))
    }

    /// Whether the raw `recipient` bytes are one of `account`'s own Orchard addresses, at any
    /// diversifier index — the same test the scan classifies sends by.
    pub async fn is_own_shielded_address(&self, account: u32, recipient: &[u8]) -> Option<bool> {
        let guard = self.shielded().keys.read().await;
        guard
            .as_ref()
            .and_then(|keys| keys.get(&account))
            .map(|views| views.is_own_recipient(recipient))
    }

    /// Per-account default Orchard payment addresses (raw 43 bytes).
    pub async fn shielded_default_addresses(&self) -> std::collections::BTreeMap<u32, [u8; 43]> {
        let guard = self.shielded().keys.read().await;
        let Some(keys) = guard.as_ref() else {
            return std::collections::BTreeMap::new();
        };
        keys.iter()
            .map(|(account, ks)| (*account, ks.default_address.to_raw_address_bytes()))
            .collect()
    }

    /// Per-account unspent shielded balance.
    pub async fn shielded_balances(
        &self,
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
    ) -> WalletResult<std::collections::BTreeMap<u32, u64>> {
        use super::super::shielded::{AccountViewingKeys, SubwalletId};
        coordinator.ensure_host_wiped()?;
        let guard = self.shielded().keys.read().await;
        let Some(keys) = guard.as_ref() else {
            return Ok(std::collections::BTreeMap::new());
        };
        let subwallets: Vec<(SubwalletId, AccountViewingKeys)> = keys
            .iter()
            .map(|(account, views)| (SubwalletId::new(self.wallet_id(), *account), views.clone()))
            .collect();
        let per_sub =
            super::super::shielded::sync::balances_across(coordinator.store(), &subwallets).await?;
        Ok(per_sub
            .into_iter()
            .filter(|(id, _)| id.wallet_id == self.wallet_id())
            .map(|(id, v)| (id.account_index, v))
            .collect())
    }

    pub(crate) async fn derive_spend_keyset(
        &self,
        seed: &[u8],
        account: u32,
    ) -> WalletResult<super::super::shielded::OrchardKeySet> {
        use super::super::shielded::OrchardKeySet;
        let bound_fvk = {
            let guard = self.shielded().keys.read().await;
            let keys = guard
                .as_ref()
                .ok_or(PlatformWalletError::ShieldedNotBound)?;
            let views = keys.get(&account).ok_or_else(|| {
                PlatformWalletError::ShieldedKeyDerivation(format!(
                    "shielded account {account} not bound"
                ))
            })?;
            views.full_viewing_key.to_bytes()
        };
        let keyset = OrchardKeySet::from_seed(seed, self.sdk().network, account)?;
        if keyset.full_viewing_key.to_bytes() != bound_fvk {
            return Err(PlatformWalletError::ShieldedKeyDerivation(format!(
                "seed does not derive the bound viewing key for shielded account {account}"
            )));
        }
        Ok(keyset)
    }
}
