//! Identity discovery via gap-limit HD scan.

use crate::WalletResult;
use std::collections::BTreeMap;

use dpp::identity::accessors::{IdentityGettersV0, IdentitySettersV0};
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::identity_public_key::methods::hash::IdentityPublicKeyHashMethodsV0;
use dpp::identity::{Identity, KeyID};
use key_wallet::account::AccountType;
use key_wallet::bip32::{ChildIndex, ExtendedPubKey};
use zeroize::Zeroizing;

use crate::changeset::KeyWithBreadcrumb;
use crate::error::PlatformWalletError;
use crate::wallet::identity::crypto::signs_with_derived_identity_key;
use crate::wallet::identity::network::contact_requests::budget_spent;
use crate::BlockTime;

use super::identity_handle::{derive_identity_private_key_from_seed, master_key_from_seed};
use super::master_key_lookup::{
    identity_for_index, look_up_by_seed, warn_of_identities_left_out, IdentityForIndex,
    ResidentMasterKeys,
};
use super::*;

/// Where the MASTER key hashes each identity index of the discovery scan is looked up by, and the
/// candidates that decide each found key's breadcrumb, come from. The two discovery entry points
/// differ *only* in this: everything else (gap-limit bookkeeping, Platform lookup, identity
/// folding, DPNS enrichment) is shared in [`IdentityWallet::discover_inner`].
enum KeyHashSource<'a> {
    /// Derive each index's hashes from the in-memory wallet, whose key material is read under a
    /// per-index read lock on the shared `WalletManager`.
    ResidentWallet,
    /// Derive each index's hashes from this BIP39 seed (pure, no lock).
    Seed(&'a [u8; 64]),
}

fn breadcrumb_decisions(
    identity: &Identity,
    identity_index: u32,
    wallet_id: [u8; 32],
    network: key_wallet::Network,
    candidate_private_keys: &BTreeMap<KeyID, Zeroizing<Vec<u8>>>,
) -> Vec<KeyWithBreadcrumb> {
    identity
        .public_keys()
        .iter()
        .map(|(key_id, on_chain_key)| {
            let reproduces = candidate_private_keys
                .get(key_id)
                .is_some_and(|private_key| {
                    on_chain_key
                        .validate_private_key_slice(private_key, network)
                        .unwrap_or(false)
                });
            let breadcrumb = if reproduces {
                Some((wallet_id, identity_index, *key_id))
            } else {
                if signs_with_derived_identity_key(on_chain_key.key_type()) {
                    tracing::warn!(
                        identity = %identity.id(),
                        key_id = *key_id,
                        key_type = %on_chain_key.key_type(),
                        "discovered identity key did not verify at its key_id \
                         derivation candidate; left watch-only (cannot sign with this key)"
                    );
                }
                None
            };
            KeyWithBreadcrumb {
                key: on_chain_key.clone(),
                breadcrumb,
            }
        })
        .collect()
}

/// Configuration knobs for [`IdentityWallet::discover`].
#[derive(Debug, Clone, Copy)]
pub struct IdentityDiscoveryOptions {
    /// Identity index to start scanning from. `None` means "resume one past the wallet's highest
    /// already-registered identity index" (default).
    pub start_index: Option<u32>,
    /// How many consecutive empty identity indices to tolerate before
    /// stopping. Defaults to [`IDENTITY_GAP_LIMIT`].
    pub gap_limit: u32,
}

impl Default for IdentityDiscoveryOptions {
    fn default() -> Self {
        Self {
            start_index: None,
            gap_limit: IDENTITY_GAP_LIMIT,
        }
    }
}

impl IdentityWallet {
    /// Discover identities owned by this wallet via gap-limit scanning.
    ///
    /// For each identity index starting at `opts.start_index` (or one past the wallet's highest
    /// already-registered identity index when `None`), derives the MASTER authentication key at key
    /// index 0 in each type an identity registered there may carry (see
    /// [`IdentityDiscoveryOptions`]) and queries Platform for a registered identity bound to each
    /// key's hash (the unique-key lookup), all at once. Stops after `opts.gap_limit` consecutive
    /// indices at which none of them found an identity.
    ///
    /// A wallet holds one identity at an index. When identities were registered at one index with
    /// MASTER keys of different types, the wallet keeps the one it already holds there, or takes
    /// the first found (`master_key_lookup::identity_for_index`), and logs that there are others.
    /// An identity found is taken whether or not the other lookups of its index were answered.
    ///
    /// The scan works for the wallet this handle was taken for. Once that wallet is removed, or
    /// re-created under its id, the scan stops as `WalletNotFound` and writes nothing to the
    /// replacement: no identity, no key, no scan verdict, no username.
    ///
    /// For every discovered identity this method also:
    /// - queries DPNS for associated usernames,
    /// - emits an `IdentityKeysChangeSet` upsert with the
    ///   `(wallet_id, identity_index, key_index)` derivation breadcrumb
    ///   so the client (iOS Keychain) can re-derive the private key,
    /// - records the wallet id on the managed identity, and
    /// - sets the identity status to `Active`.
    ///
    /// Newly-discovered identities are added to the local identity manager and returned. Resume
    /// position is derived from [`IdentityManager::highest_registration_index`] — no separate
    /// watermark to maintain.
    pub async fn discover(&self, opts: IdentityDiscoveryOptions) -> WalletResult<Vec<Identity>> {
        self.discover_inner(opts, KeyHashSource::ResidentWallet, None)
            .await
    }

    pub(crate) async fn discover_until(
        &self,
        opts: IdentityDiscoveryOptions,
        enrichment_deadline: Option<std::time::Instant>,
    ) -> WalletResult<Vec<Identity>> {
        self.discover_inner(opts, KeyHashSource::ResidentWallet, enrichment_deadline)
            .await
    }

    /// Seed variant of [`Self::discover`]: run the identical gap-limit scan / identity-folding /
    /// DPNS-enrichment logic, but derive each probe's MASTER auth pubkey hash, and each found key's
    /// breadcrumb candidate, from the supplied BIP39 seed instead of from the in-memory wallet.
    ///
    /// This is the path the iOS Keychain-backed `WalletType::ExternalSignable` wallets must take:
    /// their seed lives outside the in-process wallet manager, so [`Self::discover`]'s
    /// resident-wallet derive fails with `External signable wallet has no private key`. The caller
    /// resolves the wallet's mnemonic into `seed` on demand (see the FFI resolver path) and hands
    /// it in here; the hashes are the ones a key-resident wallet with the same seed is looked up by
    /// (`master_key_lookup::look_up_by_seed`), so a rescan finds the same identities. A
    /// found key of the hardened tree or the P-384 tree gets its breadcrumb here too: both trees
    /// start from the seed.
    pub async fn discover_from_seed(
        &self,
        opts: IdentityDiscoveryOptions,
        seed: &[u8; 64],
    ) -> WalletResult<Vec<Identity>> {
        self.discover_inner(opts, KeyHashSource::Seed(seed), None)
            .await
    }

    pub(crate) async fn discover_from_seed_until(
        &self,
        opts: IdentityDiscoveryOptions,
        seed: &[u8; 64],
        enrichment_deadline: Option<std::time::Instant>,
    ) -> WalletResult<Vec<Identity>> {
        self.discover_inner(opts, KeyHashSource::Seed(seed), enrichment_deadline)
            .await
    }

    /// The keys to store for `identity`, fetched for this wallet's slot `identity_index`, each with
    /// a breadcrumb when the wallet derives it there. They are the ones
    /// [`IdentityManager::keys_to_store_with`] gives.
    pub(crate) async fn derive_key_breadcrumbs(
        &self,
        identity: &Identity,
        identity_index: u32,
        network: key_wallet::Network,
        seed: Option<&[u8; 64]>,
    ) -> WalletResult<Vec<KeyWithBreadcrumb>> {
        let keys = {
            let state = self.core.ledger().read().await?;
            state.identity_manager.keys_to_store_with(identity)
        };
        let mut identity = identity.clone();
        identity.set_public_keys(keys);
        let identity = &identity;
        let mut candidate_private_keys: BTreeMap<KeyID, Zeroizing<Vec<u8>>> = BTreeMap::new();
        let resident_seed: Option<Zeroizing<[u8; 64]>> = match seed {
            Some(_) => None,
            None => {
                let state = self.core.ledger().read().await.map_err(|_| {
                    PlatformWalletError::WalletNotFound(
                        "Wallet not found in wallet manager".to_string(),
                    )
                })?;
                let wallet = state.wallet();
                let resident_seed = wallet.wallet_seed_bytes();
                if resident_seed.is_none() {
                    for (key_id, key) in identity.public_keys() {
                        if let Ok(private_key) =
                            Self::derive_identity_key_bytes(wallet, network, identity_index, key)
                        {
                            candidate_private_keys
                                .insert(*key_id, Zeroizing::new(private_key.to_vec()));
                        }
                    }
                }
                resident_seed
            }
        };
        if let Some(seed) = seed.or(resident_seed.as_deref()) {
            for (key_id, key) in identity.public_keys() {
                if let Ok(private_key) = derive_identity_private_key_from_seed(
                    seed,
                    network,
                    key.key_type(),
                    identity_index,
                    *key_id,
                ) {
                    candidate_private_keys.insert(*key_id, private_key);
                }
            }
        }

        Ok(breadcrumb_decisions(
            identity,
            identity_index,
            self.core.wallet_id,
            network,
            &candidate_private_keys,
        ))
    }

    /// Registers the top-up account of the identity found at `identity_index` unless the wallet
    /// holds it, so the Core scan finds the top-ups made before this wallet was restored: their
    /// addresses are then not handed out again, and one that never finished can be resumed. `seed`
    /// derives the account's key for a wallet that holds none.
    ///
    /// Adding the account rewinds the scan to the wallet's birth, once per identity. The identity's
    /// first top-up would do the same, but only after it took an address the scan had not checked.
    ///
    /// Best-effort: the identity is found either way, and finding it again retries this.
    pub(super) async fn watch_earlier_top_ups(&self, identity_index: u32, seed: Option<&[u8; 64]>) {
        let registered = async {
            let registration_index =
                ChildIndex::new(identity_index).map_err(PlatformWalletError::identity_failure(
                    "Invalid identity index for a top-up account",
                ))?;
            let account_type = AccountType::IdentityTopUp { registration_index };
            let mut durable_cursors = self.asset_locks.durable_cursors.lock().await;
            let mut state = self.core.ledger().write().await?;
            let (wallet, info) = state.wallet_mut_and_info_mut();
            if info
                .core_wallet
                .accounts
                .identity_topup
                .contains_key(&registration_index)
            {
                return Ok(());
            }
            let account_xpub = seed
                .map(|seed| {
                    let path = account_type.derivation_path(wallet.network);
                    master_key_from_seed(wallet.network, seed)?
                        .derive_priv(&path)
                        .map(|key| ExtendedPubKey::from_priv(&key))
                        .map_err(PlatformWalletError::identity_failure(
                            "Failed to derive the top-up account key",
                        ))
                })
                .transpose()?;
            self.asset_locks.register_identity_topup_account(
                wallet,
                info,
                registration_index,
                account_xpub,
                &mut durable_cursors,
            )
        }
        .await;
        if let Err::<(), PlatformWalletError>(error) = registered {
            tracing::warn!(
                identity_index,
                %error,
                "the found identity's top-up account was not registered; its earlier top-ups \
                 are not seen until its next one"
            );
        }
    }

    /// Binds the shielded accounts of the identities found, so the shielded scan finds the payments
    /// made to them before this wallet was restored: what a username's address or a contact's was
    /// paid. Without it they would stay unseen until the next bind, at the app's next start. The
    /// keys are derived from `seed`, or from the wallet's own where it holds one. Nothing for a
    /// wallet with no shielded side, whose first bind binds them all.
    ///
    /// Best-effort: the identities are found either way, and the next bind retries this.
    pub(super) async fn watch_earlier_private_payments(&self, seed: Option<&[u8; 64]>) {
        #[cfg(not(feature = "shielded"))]
        let _ = seed;
        #[cfg(feature = "shielded")]
        {
            let bound = async {
                let Some(wallet) = self.operations.contact_shielded_addresses.wallet() else {
                    return Ok(());
                };
                let resident_seed = match seed {
                    Some(_) => None,
                    None => self
                        .core
                        .ledger()
                        .read()
                        .await?
                        .wallet()
                        .wallet_seed_bytes(),
                };
                let Some(seed) = seed.or(resident_seed.as_deref()) else {
                    return Ok(());
                };
                Box::pin(wallet.bind_found_identities(seed)).await
            }
            .await;
            if let Err::<(), PlatformWalletError>(error) = bound {
                tracing::warn!(
                    %error,
                    "the shielded accounts of the found identities were not bound; private \
                     payments to them are not seen until the next bind"
                );
            }
        }
    }

    async fn discover_inner(
        &self,
        opts: IdentityDiscoveryOptions,
        source: KeyHashSource<'_>,
        enrichment_deadline: Option<std::time::Instant>,
    ) -> WalletResult<Vec<Identity>> {
        use crate::wallet::identity::state::managed_identity::key_storage::IdentityStatus;

        let (network, cached_start_index, wallet_id) = {
            let state = self.core.ledger().read().await?;
            let (wallet, info) = state.wallet_and_info();
            let resume_from = info
                .identity_manager
                .highest_registration_index(&self.core.wallet_id)
                .map_or(0, |i| i + 1);
            (wallet.network, resume_from, self.core.wallet_id)
        };

        let start_index = opts.start_index.unwrap_or(cached_start_index);
        let gap_limit = opts.gap_limit.max(1);

        let mut identity_index = start_index;
        let mut discovered: Vec<Identity> = Vec::new();
        let mut tally = ScanTally::default();

        // The scan runs inside its own block so its early returns cannot skip
        // the verdict below. Every read and write of the wallet in it goes
        // through this handle's generation check (its `WalletLedger`): the
        // lookups run without the manager's
        // lock, and a wallet re-created under the same id meanwhile must not
        // receive what a scan of the removed one found. Every `?` in here is a
        // LOCAL fault — a wallet that
        // left the manager, a persistence write that failed — not a probe that
        // went unanswered, and each of them abandons the scan part-way through
        // the index space. Returning straight out would leave no verdict at
        // all, and "unknown" is what keeps the warm-launch shortcut: the next
        // launch sees the identities this scan already folded in, takes the
        // shortcut, and never looks at the indices it never reached. That is
        // the missed-identity shape on the local-fault path, so the error is
        // carried out to the publish below rather than thrown from the middle
        // of the walk.
        let scan_outcome: WalletResult<()> = async {
            while tally.should_continue(gap_limit) {
                // Derive the MASTER key hashes this identity index is looked
                // up by from whichever source the caller picked. The read lock
                // is only held to read the resident key material; the hashes
                // are derived without it (an SLH-DSA key pair takes some
                // ten milliseconds).
                let lookup = match source {
                    KeyHashSource::ResidentWallet => {
                        let resident = {
                            let state = self.core.ledger().read().await?;
                            ResidentMasterKeys::of(state.wallet(), network, identity_index)?
                        };
                        resident
                            .look_up(&self.core.sdk, network, identity_index)
                            .await?
                    }
                    KeyHashSource::Seed(seed) => {
                        look_up_by_seed(&self.core.sdk, seed, network, identity_index).await?
                    }
                };

                if lookup.found.is_empty() {
                    match lookup.unanswered.into_iter().next() {
                        // Asking again would read no further, so that is no failed probe
                        None if lookup.too_many_holders || !lookup.unverified.is_empty() => {
                            tally.record_used_by_another()
                        }
                        None => tally.record_miss(),
                        Some((_, e)) => tally.record_failure(identity_index, e),
                    }
                } else {
                    let holder = {
                        let info = self.core.ledger().read().await?;
                        info.identity_manager
                            .identity_id_at_index(&wallet_id, identity_index)
                    };
                    let (for_index, left_out) = identity_for_index(lookup.found, holder);
                    warn_of_identities_left_out(&wallet_id, identity_index, &left_out);

                    let found = match for_index {
                        IdentityForIndex::Taken(found) => Some(*found),
                        IdentityForIndex::HolderNotFound => None,
                    };
                    if let Some(found) = found {
                        let identity = found.identity;
                        let block_time = BlockTime::from(found.metadata);
                        let identity_id = identity.id();

                        let key_decisions = self
                            .derive_key_breadcrumbs(
                                &identity,
                                identity_index,
                                network,
                                match source {
                                    KeyHashSource::Seed(seed) => Some(seed),
                                    KeyHashSource::ResidentWallet => None,
                                },
                            )
                            .await?;

                        tokio::task::yield_now().await;

                        let mut info_guard = self.core.ledger().write().await?;
                        // One the wallet only observed is new to it as its own.
                        let is_new = info_guard
                            .identity_manager
                            .wallet_identity(&wallet_id, &identity_id)
                            .is_none();
                        let index_taken = info_guard
                            .identity_manager
                            .identity_id_at_index(&wallet_id, identity_index)
                            .is_some_and(|holder| holder != identity_id);
                        if index_taken {
                            warn_of_identities_left_out(
                                &wallet_id,
                                identity_index,
                                &[found.key_type],
                            );
                        } else {
                            if is_new {
                                info_guard.identity_manager.take_into_wallet(
                                    &identity,
                                    identity_index,
                                    wallet_id,
                                )?;
                            }

                            if let Some(managed) = info_guard
                                .identity_manager
                                .managed_identity_mut(&identity_id)
                            {
                                managed.status = IdentityStatus::Active;
                                // Breadcrumbs for every re-derivable key (not just the
                                // MASTER key) so the client (iOS Keychain) can
                                // re-derive each signing key's private key — without
                                // this only the master key is materialized and the
                                // imported identity cannot sign with its HIGH /
                                // CRITICAL authentication keys. A failed persist here
                                // would silently leave the identity watch-only after
                                // restart, so surface it. A known identity is folded
                                // as loading and refresh fold it (a fetch older than
                                // the cache keeps the cache's revision, keys and
                                // disables; the balance follows the proof's block).
                                managed
                                    .store_fetched_identity_keys(
                                        &identity,
                                        key_decisions,
                                        block_time,
                                        &self.persister,
                                    )
                                    .map_err(PlatformWalletError::persistence_failure(
                                        "identity keys not persisted during discovery",
                                    ))?;
                            }
                        }
                        drop(info_guard);
                        self.read_nonces_again(&identity_id).await;

                        if !index_taken {
                            self.watch_earlier_top_ups(
                                identity_index,
                                match source {
                                    KeyHashSource::Seed(seed) => Some(seed),
                                    KeyHashSource::ResidentWallet => None,
                                },
                            )
                            .await;
                        }
                        if is_new && !index_taken {
                            discovered.push(identity);
                        }
                    }
                    tally.record_sighting();
                }

                identity_index += 1;
            }
            Ok(())
        }
        .await;

        // A local fault stopped the walk at `identity_index`, so that index and
        // everything above it went unanswered. Record the index it died on
        // before the verdict is built: without it `verdict` sees an empty
        // failed-index list and would publish this abandoned scan as COMPLETE —
        // strictly worse than the missing verdict this fixes, since a complete
        // verdict actively re-arms the shortcut.
        let probed_through = match &scan_outcome {
            Ok(()) => identity_index,
            Err(e) => {
                tracing::warn!(
                    wallet_id = %hex::encode(wallet_id),
                    index = identity_index,
                    error = %e,
                    "identity discovery hit a local fault mid-scan; recording the index it \
                     stopped at as unanswered so a later launch rescans instead of trusting \
                     a walk that never finished"
                );
                tally.record_local_fault(identity_index);
                identity_index.saturating_add(1)
            }
        };

        let published = self
            .publish_scan_verdict(tally.verdict(start_index, probed_through))
            .await;

        // Before the scan's own error is returned: it can have found identities first
        if published {
            self.watch_earlier_private_payments(match source {
                KeyHashSource::Seed(seed) => Some(seed),
                KeyHashSource::ResidentWallet => None,
            })
            .await;
        }

        scan_outcome?;
        if !published {
            return Err(PlatformWalletError::WalletNotFound(hex::encode(wallet_id)));
        }

        if tally.is_trustworthy() {
            if tally.failed_probes > 0 {
                tracing::warn!(
                    "Identity discovery completed with {} unanswered probe(s); an identity at \
                     a failed index may be missing until the next scan",
                    tally.failed_probes
                );
            }
        } else {
            return Err(tally.into_incomplete_error(start_index, identity_index));
        }

        for (enriched, identity) in discovered.iter().enumerate() {
            if budget_spent(enrichment_deadline) {
                tracing::info!(
                    enriched,
                    total = discovered.len(),
                    "identity discovery: budget spent; leaving DPNS enrichment for a later pass"
                );
                break;
            }
            let identity_id = identity.id();
            match self.fetch_owned_dpns_names(identity_id, None).await {
                Ok((names, fetch)) => {
                    let mut info_guard = self.core.ledger().write().await?;
                    if let Some(managed) = info_guard
                        .identity_manager
                        .managed_identity_mut(&identity_id)
                    {
                        managed.apply_fetched_dpns_names(names, fetch, &self.persister);
                    }
                }
                Err(e) => {
                    tracing::warn!(
                        "Failed to fetch DPNS names for identity {}: {}",
                        identity_id,
                        e
                    );
                    self.ensure_current_generation().await?;
                }
            }
        }

        let _ = cached_start_index;
        let _ = identity_index;

        Ok(discovered)
    }

    pub(crate) async fn publish_scan_verdict(
        &self,
        verdict: crate::changeset::IdentityScanStateEntry,
    ) -> bool {
        let wallet_id = self.core.wallet_id;
        let Ok(mut info) = self.core.ledger().write().await else {
            tracing::warn!(
                wallet_id = %hex::encode(wallet_id),
                "identity scan finished for a wallet that is no longer managed; \
                 dropping its verdict"
            );
            return false;
        };
        let recorded = info
            .identity_manager
            .record_identity_scan(wallet_id, verdict);

        let changeset = crate::changeset::PlatformWalletChangeSet {
            identity_scan_state: Some(recorded),
            ..Default::default()
        };
        if let Err(e) = self.persister.store_or_owe(changeset) {
            tracing::warn!(
                wallet_id = %hex::encode(wallet_id),
                transient = e.is_transient(),
                error = %e,
                "identity-scan verdict could not be persisted; a partial scan will not be \
                 retried after a restart, so an identity at an unanswered index stays hidden \
                 until a later scan publishes a verdict that lands"
            );
        }
        true
    }
}

/// Running bookkeeping for one gap-limit scan, and the verdict it produces.
#[derive(Default)]
struct ScanTally {
    consecutive_misses: u32,
    /// Probes that never reached Platform.
    failed_probes: u32,
    failed_indices: Vec<u32>,
    /// Every index Platform answered with an identity — including ones the manager already tracked,
    /// which never reach the returned `discovered` list. A rescan from index 0 (what the app's
    /// "Find identities" command does) re-confirms known identities without adding to `discovered`,
    /// so judging by that list reports a plainly reachable scan as incomplete the moment any later
    /// index fails.
    identities_seen: usize,
    last_probe_error: Option<dash_sdk::Error>,
    aborted_at_index: Option<u32>,
}

impl ScanTally {
    fn should_continue(&self, gap_limit: u32) -> bool {
        self.consecutive_misses < gap_limit
    }

    fn record_sighting(&mut self) {
        self.identities_seen += 1;
        self.consecutive_misses = 0;
    }

    /// An identity names the wallet's key at the index without being the wallet's. The index is
    /// used, so it ends no search, but no identity of the wallet was seen.
    fn record_used_by_another(&mut self) {
        self.consecutive_misses = 0;
    }

    fn record_miss(&mut self) {
        self.consecutive_misses += 1;
    }

    /// The probe never got an answer. It still advances the miss counter — the
    /// scan has to terminate when the network is down — but it is remembered
    /// separately, because the verdict depends on telling the two apart.
    fn record_failure(&mut self, index: u32, error: dash_sdk::Error) {
        self.last_probe_error = Some(error);
        self.failed_probes += 1;
        self.failed_indices.push(index);
        self.consecutive_misses += 1;
    }

    fn record_local_fault(&mut self, index: u32) {
        self.aborted_at_index = Some(index);
    }

    fn unanswered_indices(&self) -> Vec<u32> {
        let mut indices = self.failed_indices.clone();
        if let Some(index) = self.aborted_at_index {
            if !indices.contains(&index) {
                indices.push(index);
                indices.sort_unstable();
            }
        }
        indices
    }

    fn verdict(
        &self,
        probed_from: u32,
        probed_through: u32,
    ) -> crate::changeset::IdentityScanStateEntry {
        let unanswered = self.unanswered_indices();
        if unanswered.is_empty() {
            crate::changeset::IdentityScanStateEntry::completed(probed_from, probed_through)
        } else {
            crate::changeset::IdentityScanStateEntry::incomplete(
                probed_from,
                probed_through,
                unanswered,
            )
        }
    }

    fn is_trustworthy(&self) -> bool {
        self.identities_seen > 0 || self.failed_probes == 0
    }

    fn into_incomplete_error(self, start_index: u32, next_index: u32) -> PlatformWalletError {
        PlatformWalletError::IdentityDiscoveryIncomplete {
            start_index,
            probed: next_index.saturating_sub(start_index),
            failed_probes: self.failed_probes,
            source: Box::new(self.last_probe_error.unwrap_or_else(|| {
                dash_sdk::Error::Generic(
                    "identity discovery reported a failed probe with no recorded error".to_string(),
                )
            })),
        }
    }
}

#[cfg(test)]
mod tests;
