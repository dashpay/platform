use super::*;

impl PlatformWallet {
    /// Bind a shielded (Orchard) sub-wallet to this `PlatformWallet`.
    ///
    /// Derives ZIP-32 Orchard keys for every entry of `accounts`
    /// from `seed` (a 32-252 byte BIP-39 seed; see
    /// [`SpendingKey::from_zip32_seed`]), which must be the seed this
    /// wallet was created from: one whose root public key gives this
    /// wallet's id. Another seed is refused with
    /// `ShieldedKeyDerivation("The supplied seed does not belong to this
    /// wallet")` before anything is stored, as its keys would give out
    /// addresses a restore from the wallet's own seed never finds. It
    /// installs the
    /// viewing-grade half (FVK / IVK / OVK / default address) on
    /// this handle and the coordinator's registry. The caller is
    /// responsible for sourcing the seed (e.g. via the host
    /// `MnemonicResolverHandle`) and for zeroizing it once this
    /// call returns. The seed is not retained, and neither is any
    /// `SpendAuthorizingKey` — spend operations re-derive it from
    /// a caller-supplied seed per call.
    ///
    /// The derived per-account viewing keys are queued to the host
    /// persister (as raw 96-byte FVK encodings) so later launches
    /// can rebind via [`bind_shielded_from_persisted`] without
    /// resolving the mnemonic at all.
    ///
    /// Idempotent on the coordinator the wallet is bound on: a second call
    /// there replaces the previously-bound shielded wallet. A different
    /// coordinator is refused while the one the wallet is bound on exists.
    ///
    /// `accounts` must be non-empty; pass `&[0]` for the
    /// single-account default. They are the ordinary accounts to bind,
    /// not the whole bound set. The bind adds to them:
    ///
    /// - the identity account (`shielded_identity_account_index`) of
    ///   every identity this wallet holds with a recorded index;
    /// - every identity account with a persisted viewing key, so the
    ///   account of an identity removed since keeps scanning.
    ///
    /// The bound set can therefore be larger than the request, and each
    /// added account is one more to scan. Pass the ordinary accounts
    /// again on the next bind, never the bound set: it can hold more
    /// accounts than the host bindings accept in one request.
    ///
    /// Fails, before anything is derived, stored or registered, for a
    /// `coordinator` of another network than this wallet's, for a
    /// `coordinator` other than the one the wallet is already bound on while
    /// that one exists, and for an
    /// account number of the range reserved for identity accounts
    /// (`is_shielded_identity_account`): such an account is bound from its
    /// identity or its persisted viewing key, never by its number, so an
    /// ordinary account cannot be the account of an identity.
    ///
    /// Holds the wallet generation's lifecycle gate from the attachment
    /// check until the keys are stored and installed, so a removal of the
    /// wallet waits for a bind in flight, and a bind admitted after a
    /// removal stores nothing. A caller must not hold the gate.
    ///
    /// Holds the coordinator's operation admission the same way, so a
    /// Clear is refused while a bind is in flight
    /// ([`PlatformWalletError::ShieldedOperationInProgress`]): the host,
    /// which wipes its own rows once a Clear returns, cannot wipe them and
    /// then have the bind store its viewing keys after the wipe.
    /// A bind that waited for a Clear registers the wallet and restores
    /// nothing: the rows it reads may be the ones the host is about to
    /// wipe. A caller must not hold the admission either.
    ///
    /// [`bind_shielded_from_persisted`]: Self::bind_shielded_from_persisted
    /// [`SpendingKey::from_zip32_seed`]: grovedb_commitment_tree::SpendingKey::from_zip32_seed

    pub async fn bind_shielded(
        &self,
        seed: &[u8],
        accounts: &[u32],
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
    ) -> Result<(), PlatformWalletError> {
        ensure_ordinary_shielded_accounts(accounts)?;
        coordinator.ensure_network(self.sdk().network)?;
        let snapshot_generation = coordinator.clear_generation();
        let _lifecycle = self.core().generation_payment_guard().await;
        let _operation = coordinator.operation_guard().await;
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
    ) -> Result<(), PlatformWalletError> {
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
        // Before anything is read or written: a wallet the manager has
        // dropped must not persist viewing keys the host can no longer
        // delete (see `ensure_shielded_attached`).
        self.ensure_shielded_attached()?;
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
            .map_err(|e| {
                PlatformWalletError::Persistence(format!(
                    "failed to persist shielded viewing keys before bind: {e}"
                ))
            })?;

        self.install_shielded_views(account_views, coordinator, start, snapshot_generation)
            .await
    }

    /// Bind the shielded sub-wallet from viewing keys persisted by a
    /// prior seed-backed [`bind_shielded`](Self::bind_shielded),
    /// without touching the wallet seed.
    ///
    /// `accounts` are the ordinary accounts, as for
    /// [`bind_shielded`](Self::bind_shielded): the same identity accounts
    /// are added to them, so the bound set can be larger than the
    /// request. One of those without a persisted viewing key (an identity
    /// found since the last seed-backed bind) also returns `Ok(false)`.
    /// A `coordinator` of another network than this wallet's and an
    /// account number of the identity range are refused the same way, and
    /// the wallet generation's lifecycle gate and the
    /// coordinator's operation admission are held the same way: a caller
    /// must not hold either.

    pub async fn bind_shielded_from_persisted(
        &self,
        accounts: &[u32],
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
    ) -> Result<bool, PlatformWalletError> {
        use super::super::shielded::{AccountViewingKeys, SubwalletId};
        ensure_ordinary_shielded_accounts(accounts)?;
        coordinator.ensure_network(self.sdk().network)?;
        let snapshot_generation = coordinator.clear_generation();
        let _lifecycle = self.core().generation_payment_guard().await;
        let _operation = coordinator.operation_guard().await;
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
        self.ensure_shielded_attached()?;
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

    /// Shared tail of the two bind paths: store the viewing-grade
    /// map on this handle, replace this wallet's registration on
    /// the coordinator, and rehydrate persisted notes / watermarks
    /// from `start` — the snapshot both callers have already loaded
    /// (one to reconstruct the viewing keys, the other to check them
    /// against the seed), so the restore never pays a second load.

    pub(super) async fn install_shielded_views(
        &self,
        account_views: std::collections::BTreeMap<u32, super::super::shielded::AccountViewingKeys>,
        coordinator: &Arc<crate::wallet::shielded::NetworkShieldedCoordinator>,
        start: crate::changeset::ClientStartState,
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

    /// Restore this wallet's private contact request payments from
    /// `coordinator`'s store at once, or, while the store is busy, on a task
    /// once it frees. It never waits for the store, which a running scan may
    /// hold for minutes while a host binds on its UI thread.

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
    ) -> Result<(), PlatformWalletError> {
        let _shield_guard = self.shielded().funding.lock().await;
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

        // Rehydrate per-subwallet notes / sync watermarks from
        // the persister's start state if any are present for
        // this wallet. The restore is additive and monotonic
        // (`restore_for_wallet` never rewinds a watermark or
        // overwrites a known note), so applying a snapshot on top
        // of retained live state is safe. Surface restore failures to
        // the host and leave hydration unset: an empty first-launch
        // snapshot succeeds, while an unreadable ledger must not look
        // like a successfully bound zero balance. A subsequent bind
        // retries rather than fast-pathing over an unhydrated store.
        // A Clear that completed after `start` was read wiped both the
        // store and (once it returned) the host's own rows, so this
        // snapshot describes state the user asked to be deleted.
        // Restoring it would put the notes back and re-arm the pre-Clear
        // watermark, which reports caught-up and suppresses the cold
        // rebuild Clear promises. Register (done above) but restore
        // nothing, and leave hydration unset so the next bind hydrates
        // from the host's post-Clear rows.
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

    /// Add another ZIP-32 account to the already-bound shielded
    /// sub-wallet. Returns `ShieldedNotBound` if `bind_shielded`
    /// hasn't run yet. `seed` must be the wallet's own, as for
    /// [`bind_shielded`](Self::bind_shielded), and is refused with the
    /// same error otherwise.
    ///
    /// Holds the wallet generation's lifecycle gate as
    /// [`bind_shielded`](Self::bind_shielded) does: a caller must not
    /// hold it.
    ///
    /// Holds the operation admission of the coordinator the keys were
    /// installed on as well, so a Clear is refused while an add is in
    /// flight. Once a Clear has run since that bind this returns
    /// `ShieldedNotBound` and stores nothing: the Clear dropped the wallet's
    /// registration, so the wallet is bound again first. A caller must not
    /// hold the admission.

    pub async fn shielded_add_account(
        &self,
        seed: &[u8],
        account: u32,
    ) -> Result<(), PlatformWalletError> {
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
            Some(coordinator) => Some(coordinator.operation_guard().await),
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

    pub(crate) fn ensure_shielded_attached(&self) -> Result<(), PlatformWalletError> {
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

    /// The ordinary (non-identity) ZIP-32 account indices bound on the
    /// shielded sub-wallet, in ascending order: the accounts a host passes
    /// to bind this wallet again.
    ///
    /// They survive a Clear, which drops the coordinator's registration but
    /// not the keys this handle holds, so a host reads them here after a
    /// Clear instead of falling back to the default accounts. Empty for a
    /// wallet never bound on this handle.

    pub async fn shielded_ordinary_account_indices(&self) -> Vec<u32> {
        self.shielded_account_indices()
            .await
            .into_iter()
            .filter(|account| !is_shielded_identity_account(*account))
            .collect()
    }

    /// The default Orchard payment address for `account` on this
    /// wallet, as the raw 43-byte representation. Returns `None`
    /// if the shielded sub-wallet hasn't been bound or `account`
    /// isn't bound on it. Hosts apply their own bech32m encoding
    /// (HRP + 0x10 type byte) on top.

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

    pub async fn shielded_fresh_address(
        &self,
        account: u32,
    ) -> Result<Option<[u8; 43]>, PlatformWalletError> {
        let guard = self.shielded().keys.read().await;
        let Some(views) = guard.as_ref().and_then(|keys| keys.get(&account)) else {
            return Ok(None);
        };
        Ok(Some(views.fresh_address()?.to_raw_address_bytes()))
    }

    /// Whether the raw `recipient` bytes are one of `account`'s own
    /// Orchard addresses, at any diversifier index — the same test the
    /// scan classifies sends by.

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
    ) -> Result<std::collections::BTreeMap<u32, u64>, PlatformWalletError> {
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
    ) -> Result<super::super::shielded::OrchardKeySet, PlatformWalletError> {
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
