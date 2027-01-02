use super::*;
use crate::WalletResult;
use tokio::sync::MutexGuard;

impl PlatformWallet {
    /// Tells the wallet that a bind of its shielded side has begun, and that it runs until the
    /// returned value is dropped. The wallet has a shielded side from then on: a contact request
    /// waits for the bind, and one that finds no bound account after it is refused
    /// ([`PlatformWalletError::ShieldedNotBound`]) and does not go out without a shielded address.
    ///
    /// Each bind does this itself. A host that binds in steps, first from the stored keys and then
    /// with a seed it asks for, holds one over all of them. It blocks no bind.
    pub fn shielded_bind_begun(&self) -> RunningShieldedBind {
        self.shielded().binds.begin()
    }

    /// Whether a bind of the wallet's shielded side runs ([`Self::shielded_bind_begun`]), or
    /// anything else that installs accounts, as a contact request or
    /// [`Self::prepare_shielded_identity_address`] does for a new identity.
    pub fn is_shielded_bind_running(&self) -> bool {
        self.shielded().binds.is_running()
    }

    pub(in crate::wallet) async fn begin_shielded_bind(
        &self,
    ) -> WalletResult<(
        RunningShieldedBind,
        MutexGuard<'_, ()>,
        RwLockReadGuard<'_, ()>,
    )> {
        let running = self.shielded().binds.run();
        let funding = self.shielded().funding.lock().await;
        let lifecycle = self.core().generation_payment_guard().await;
        self.ensure_shielded_attached()?;
        if !self.core().is_current_generation().await {
            return Err(PlatformWalletError::WalletNotFound(hex::encode(
                self.wallet_id(),
            )));
        }
        Ok((running, funding, lifecycle))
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
    /// A wallet of a manager binds on that manager's coordinator, after
    /// `PlatformWalletManager::configure_shielded`: the wallet keeps its batches in the store
    /// configured there, so a bind on any other coordinator is refused once that configuration
    /// has begun, and the configuration is refused while a wallet of the manager is bound on
    /// another coordinator that still exists.
    ///
    /// Do not hold the lifecycle gate when calling. Binding waits for funding without it, then
    /// checks the registration and holds the gate through installation. Removal can cancel funding
    /// while a bind is queued. Once admitted, removal waits.
    pub async fn bind_shielded(
        &self,
        seed: &[u8],
        accounts: &[u32],
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
    ) -> WalletResult<()> {
        ensure_ordinary_shielded_accounts(accounts)?;
        coordinator.ensure_network(self.sdk().network)?;
        let _running = self.shielded_bind_begun();
        let _binding = self.begin_shielded_bind().await?;
        let _config = self.shielded().config.lock().await;
        self.ensure_no_other_shielded_coordinator(coordinator)?;
        self.bind_shielded_locked_unfenced(seed, accounts, coordinator)
            .await
    }

    pub(crate) async fn bind_shielded_locked_unfenced(
        &self,
        seed: &[u8],
        accounts: &[u32],
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
    ) -> WalletResult<()> {
        self.ensure_accounts_can_be_bound(accounts)?;
        self.ensure_seed_of_this_wallet(seed)?;
        let network = self.sdk().network;
        let (accounts, start) = self.accounts_to_bind(accounts).await?;
        let mut account_views = BTreeMap::new();
        for account in accounts {
            let ks = OrchardKeySet::from_seed(seed, network, account)?;
            account_views.insert(account, ks.viewing_keys());
        }
        self.store_and_install_views(account_views, coordinator, start)
            .await
    }

    /// Bind the shielded account `account` of an identity registered or found since the last bind,
    /// and with it those of every other such identity, beside those bound: before that, the identity
    /// has no address to give a contact. As for every bind, [`Self::accounts_to_bind`] names the
    /// accounts. Their viewing keys come from `crypto`, so a caller without the seed can bind them
    /// too, and stay with the wallet for its next start.
    ///
    /// Where `account` is bound already, what is bound is bound again, which finishes a bind whose
    /// restore failed. `crypto` is not asked then: one identity's address needs no other's key.
    ///
    /// `crypto` is refused ([`PlatformWalletError::SeedMismatch`]) when it derives another key for
    /// an account that is bound: the keys of another seed are never stored. The first bind is the
    /// host's to make: one that runs is waited for, and a wallet that is not bound after it is
    /// [`PlatformWalletError::ShieldedNotBound`].
    ///
    /// `crypto` can wait on the host's key store, so it is asked with nothing held. An identity
    /// found after that is left for the next bind. A caller must hold neither the funding lock, nor
    /// the lifecycle gate, nor the configuration lock ([`Self::begin_shielded_bind`]).
    pub(crate) async fn bind_identity_account<C>(
        &self,
        account: u32,
        crypto: &C,
    ) -> WalletResult<()>
    where
        C: ContactCryptoProvider + Sync,
    {
        if !self.is_shielded_bound().await {
            self.shielded().binds.none_running().await;
        }
        let coordinator = self
            .settled_coordinator()
            .await
            .ok_or(PlatformWalletError::ShieldedNotBound)?;
        let mut derived = if self.shielded_account_indices().await.contains(&account) {
            BTreeMap::new()
        } else {
            self.viewing_keys_of_new_identities(crypto).await?
        };

        let _binding = self.begin_shielded_bind().await?;
        let _config = self.shielded().config.lock().await;
        self.ensure_shielded_bound_on(&coordinator)?;
        let mut account_views = self.bound_views().await?;
        // Another bind can have bound them since they were derived
        derived.retain(|account, _| !account_views.contains_key(account));
        if derived.is_empty() && coordinator.is_hydrated(self.wallet_id()).await {
            return Ok(());
        }
        let bound: Vec<u32> = account_views.keys().copied().collect();
        self.ensure_accounts_can_be_bound(&bound)?;
        let (accounts, start) = self.accounts_to_bind(&bound).await?;
        // Or their identity can be removed
        derived.retain(|account, _| accounts.contains(account));
        account_views.append(&mut derived);
        self.store_and_install_views(account_views, &coordinator, start)
            .await
    }

    /// Bind the shielded accounts of the identities found since the last bind beside those bound, so
    /// that the scan finds what was paid to them. `seed` must be the wallet's own.
    ///
    /// Nothing where every identity's account is bound, and where the wallet is not bound yet: each
    /// bind reads the wallet's identities under the locks taken here, so one that has begun binds
    /// them. It is not waited for, as its host can be asking its user for the seed
    /// ([`Self::shielded_bind_begun`]). The locks are those of [`Self::bind_identity_account`], and a
    /// caller must hold none of them.
    pub(crate) async fn bind_found_identities(&self, seed: &[u8]) -> WalletResult<()> {
        if !self.shielded().binds.has_begun() || self.new_identity_accounts().await?.is_empty() {
            return Ok(());
        }
        let _binding = self.begin_shielded_bind().await?;
        let _config = self.shielded().config.lock().await;
        let Some(coordinator) = self.bound_coordinator() else {
            return Ok(());
        };
        // Another bind can have bound them since
        if !self.is_shielded_bound().await || self.new_identity_accounts().await?.is_empty() {
            return Ok(());
        }
        let bound = self.shielded_account_indices().await;
        self.bind_shielded_locked_unfenced(seed, &bound, &coordinator)
            .await
    }

    /// The accounts of the wallet's identities that are not bound.
    async fn new_identity_accounts(&self) -> WalletResult<BTreeSet<u32>> {
        let bound = self.shielded_account_indices().await;
        Ok(self
            .discovered_tip_accounts()
            .await?
            .into_iter()
            .filter(|account| !bound.contains(account))
            .collect())
    }

    /// Whether an address of `account` may be given: its key is bound, and the coordinator watches the
    /// account
    /// ([`NetworkShieldedCoordinator::watches`]). A bound key alone does not tell: it stays when the
    /// restore after it failed, when the wallet was unregistered, and when the coordinator is gone.
    pub(crate) async fn is_shielded_account_watched(&self, account: u32) -> bool {
        if !self.shielded_account_indices().await.contains(&account) {
            return false;
        }
        let id = super::super::shielded::SubwalletId::new(self.wallet_id(), account);
        match self.bound_coordinator() {
            Some(coordinator) => coordinator.watches(id).await,
            None => false,
        }
    }

    /// The viewing keys `crypto` derives for the identity accounts that are not bound.
    async fn viewing_keys_of_new_identities<C>(
        &self,
        crypto: &C,
    ) -> WalletResult<BTreeMap<u32, AccountViewingKeys>>
    where
        C: ContactCryptoProvider + Sync,
    {
        let bound = self.bound_views().await?;
        let (known_account, known_views) = bound
            .first_key_value()
            .ok_or(PlatformWalletError::ShieldedNotBound)?;
        let new = self.new_identity_accounts().await?;
        if new.is_empty() {
            return Ok(BTreeMap::new());
        }
        // With a bound account's key asked for too, which tells the wallet's seed from another
        let asked: Vec<u32> = std::iter::once(*known_account).chain(new).collect();
        let keys = crypto
            .shielded_viewing_keys(self.sdk().network, &asked)
            .await?;
        if keys.len() != asked.len() {
            return Err(PlatformWalletError::ShieldedKeyDerivation(format!(
                "the crypto provider gave {} shielded viewing keys for {} accounts",
                keys.len(),
                asked.len()
            )));
        }
        if keys[0] != known_views.to_fvk_bytes() {
            return Err(PlatformWalletError::SeedMismatch {
                wallet_id: hex::encode(self.wallet_id()),
            });
        }
        asked
            .into_iter()
            .zip(&keys)
            .skip(1)
            .map(|(account, key)| Ok((account, AccountViewingKeys::from_fvk_bytes(key)?)))
            .collect()
    }

    async fn bound_views(&self) -> WalletResult<BTreeMap<u32, AccountViewingKeys>> {
        let keys = self.shielded().keys.read().await;
        keys.clone().ok_or(PlatformWalletError::ShieldedNotBound)
    }

    fn ensure_accounts_can_be_bound(&self, accounts: &[u32]) -> WalletResult<()> {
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
        Ok(())
    }

    /// Every account a bind that was asked for `accounts` binds, and the stored state it was read
    /// from: `accounts`, those of the identities the wallet holds, and the identity accounts with
    /// a stored viewing key, whose identity may be removed since.
    async fn accounts_to_bind(
        &self,
        accounts: &[u32],
    ) -> WalletResult<(BTreeSet<u32>, ClientStartState)> {
        let mut accounts: BTreeSet<u32> = accounts.iter().copied().collect();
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
        Ok((accounts, start))
    }

    /// Store the viewing keys of `account_views`, refused where one differs from the key stored for
    /// its account, then install them.
    async fn store_and_install_views(
        &self,
        account_views: BTreeMap<u32, AccountViewingKeys>,
        coordinator: &Arc<NetworkShieldedCoordinator>,
        start: ClientStartState,
    ) -> WalletResult<()> {
        use super::super::shielded::SubwalletId;
        for (account, views) in &account_views {
            let id = SubwalletId::new(self.wallet_id(), *account);
            if let Some(persisted) = start.shielded.viewing_keys.get(&id) {
                if persisted.as_slice() != views.to_fvk_bytes().as_slice() {
                    return Err(PlatformWalletError::ShieldedKeyDerivation(format!(
                        "persisted shielded viewing key for account {account} differs from the \
                         one derived from this seed; remove the wallet and import it again"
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

        self.install_shielded_views(account_views, coordinator, start)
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
    /// lifecycle gate is held the same way: a caller must not hold it.
    pub async fn bind_shielded_from_persisted(
        &self,
        accounts: &[u32],
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
    ) -> WalletResult<bool> {
        use super::super::shielded::{AccountViewingKeys, SubwalletId};
        ensure_ordinary_shielded_accounts(accounts)?;
        coordinator.ensure_network(self.sdk().network)?;
        let _running = self.shielded_bind_begun();
        let _binding = self.begin_shielded_bind().await?;
        let _config = self.shielded().config.lock().await;
        self.ensure_no_other_shielded_coordinator(coordinator)?;
        self.ensure_accounts_can_be_bound(accounts)?;
        let (accounts, start) = self.accounts_to_bind(accounts).await?;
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
        self.install_shielded_views(account_views, coordinator, start)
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
    ) -> WalletResult<()> {
        self.install_shielded_views_in_one_transaction(account_views, coordinator, start)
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
                // One that ran before may have left something held, such as an identity added since
                let restored =
                    restore.restored_from_this_store() && !self.private_payments_held().await;
                if restored || !restore.queue_deferred() {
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
                 remove the wallet and import it again"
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
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Arc::downgrade(coordinator);
        *self.shielded().keys.write().await = Some(account_views);

        if identical && install.is_hydrated().await {
            return Ok(());
        }

        // Restore notes and watermarks additively: a rebind must not overwrite a live subwallet
        // with an older persisted snapshot.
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
        let _config = self.shielded().config.lock().await;
        self.ensure_shielded_attached()?;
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
                     derived from this seed; remove the wallet and import it again"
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

    /// The coordinator this handle's shielded keys were installed on, while it exists.
    pub(super) fn bound_coordinator(&self) -> Option<Arc<NetworkShieldedCoordinator>> {
        self.shielded()
            .binding
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .upgrade()
    }

    /// Refuses a coordinator other than the one this wallet is bound on.
    pub(crate) fn ensure_not_bound_elsewhere(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
    ) -> WalletResult<()> {
        let bound_elsewhere = self
            .bound_coordinator()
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

    fn ensure_no_other_shielded_coordinator(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
    ) -> WalletResult<()> {
        self.ensure_not_bound_elsewhere(coordinator)?;
        // The wallet keeps its batches in the store its manager configured from before any bind.
        // Bound on a coordinator over another store, it would read that one from then on and
        // lose sight of the batches it left unresolved in the first.
        let store = Arc::as_ptr(coordinator.store()) as *const dyn PendingBatchStore;
        self.shielded().configured_batch_store.admit_bind_on(store)
    }

    /// The coordinator this wallet is bound on, read once no bind of the wallet is running: a
    /// bind holds the configuration lock from its check of the coordinator until it has
    /// installed it or failed.
    pub(crate) async fn settled_coordinator(&self) -> Option<Arc<NetworkShieldedCoordinator>> {
        let _config = self.shielded().config.lock().await;
        self.bound_coordinator()
    }

    pub(crate) fn ensure_shielded_bound_on(
        &self,
        coordinator: &Arc<NetworkShieldedCoordinator>,
    ) -> WalletResult<()> {
        let stands = self
            .bound_coordinator()
            .is_some_and(|bound| Arc::ptr_eq(&bound, coordinator));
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
        let bound_fvk = self.bound_full_viewing_key(account).await?;
        let keyset = OrchardKeySet::from_seed(seed, self.sdk().network, account)?;
        if keyset.full_viewing_key.to_bytes() != bound_fvk {
            return Err(PlatformWalletError::ShieldedKeyDerivation(format!(
                "seed does not derive the bound viewing key for shielded account {account}"
            )));
        }
        Ok(keyset)
    }

    /// The raw full viewing key bound for `account`: [`PlatformWalletError::ShieldedNotBound`]
    /// with no shielded sub-wallet, "account not bound" without `account`.
    async fn bound_full_viewing_key(&self, account: u32) -> WalletResult<[u8; 96]> {
        let guard = self.shielded().keys.read().await;
        let keys = guard
            .as_ref()
            .ok_or(PlatformWalletError::ShieldedNotBound)?;
        let views = keys.get(&account).ok_or_else(|| {
            PlatformWalletError::ShieldedKeyDerivation(format!(
                "shielded account {account} not bound"
            ))
        })?;
        Ok(views.full_viewing_key.to_bytes())
    }

    /// Refuse a caller-held `keyset` that isn't `account`'s spend authority.
    ///
    /// `account` must be bound (the errors of [`Self::derive_spend_keyset`]), and the keyset's full
    /// viewing key must equal the bound one. Every other field the spend reads must be the one that
    /// key determines ([`OrchardKeySet::is_consistent`]). Any mismatch is
    /// [`PlatformWalletError::ShieldedKeysetMismatch`].
    pub(super) async fn check_spend_keyset(
        &self,
        keyset: &OrchardKeySet,
        account: u32,
    ) -> WalletResult<()> {
        let bound_fvk = self.bound_full_viewing_key(account).await?;
        if keyset.full_viewing_key.to_bytes() == bound_fvk && keyset.is_consistent() {
            Ok(())
        } else {
            Err(PlatformWalletError::ShieldedKeysetMismatch { account })
        }
    }
}
