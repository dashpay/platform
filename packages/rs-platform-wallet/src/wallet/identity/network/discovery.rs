//! Identity discovery via gap-limit HD scan.

use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::Identity;
use key_wallet::bip32::ExtendedPrivKey;

use crate::error::PlatformWalletError;
use crate::wallet::identity::network::contact_requests::budget_spent;
use crate::BlockTime;

use super::*;

/// Where the per-index MASTER auth pubkey hash for the discovery scan
/// comes from. The two discovery entry points differ *only* in this:
/// everything else (gap-limit bookkeeping, Platform lookup, identity
/// folding, DPNS enrichment) is shared in [`IdentityWallet::discover_inner`].
enum KeyHashSource<'a> {
    /// Derive each probe hash from the in-memory wallet under a per-index
    /// read lock on the shared `WalletManager`.
    ResidentWallet,
    /// Derive each probe hash from this master xpriv (pure, no lock).
    Master(&'a ExtendedPrivKey),
}

/// For each on-chain key of `identity`, decide its derivation breadcrumb:
/// `Some((wallet_id, identity_index, key_id))` when `candidate_scalars`
/// holds a scalar that reproduces the on-chain key — so the client can
/// re-derive that key's private material from the wallet seed — else
/// `None`, a watch-only key the wallet cannot sign with.
fn breadcrumb_decisions(
    identity: &Identity,
    identity_index: u32,
    wallet_id: [u8; 32],
    network: key_wallet::Network,
    candidate_scalars: &std::collections::BTreeMap<
        dpp::identity::KeyID,
        zeroize::Zeroizing<[u8; 32]>,
    >,
) -> Vec<crate::changeset::KeyWithBreadcrumb> {
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
    use dpp::identity::identity_public_key::methods::hash::IdentityPublicKeyHashMethodsV0;
    use dpp::identity::KeyType;

    identity
        .public_keys()
        .iter()
        .map(|(key_id, on_chain_key)| {
            let reproduces = candidate_scalars
                .get(key_id)
                .map(|scalar| {
                    on_chain_key
                        .validate_private_key_bytes(scalar, network)
                        .unwrap_or(false)
                })
                .unwrap_or(false);
            let breadcrumb = if reproduces {
                // The candidate scalar reproduced the on-chain key, so this
                // wallet owns it: emit the DIP-9 coordinates. The scalar is
                // verified here and dropped — never carried out. The client
                // re-derives the key on demand from the Keychain seed at this
                // breadcrumb path when it needs to sign.
                Some((wallet_id, identity_index, *key_id))
            } else {
                if matches!(
                    on_chain_key.key_type(),
                    KeyType::ECDSA_SECP256K1 | KeyType::ECDSA_HASH160
                ) {
                    tracing::warn!(
                        identity = %identity.id(),
                        key_id = *key_id,
                        "discovered identity ECDSA key did not verify at its key_id \
                         derivation candidate; left watch-only (cannot sign with this key)"
                    );
                }
                None
            };
            crate::changeset::KeyWithBreadcrumb {
                key: on_chain_key.clone(),
                breadcrumb,
            }
        })
        .collect()
}

/// Configuration knobs for [`IdentityWallet::discover`].
///
/// The defaults match `sync()`'s historical behavior: resume one past
/// the wallet's highest already-registered identity index and stop
/// after [`IDENTITY_GAP_LIMIT`] consecutive empty slots. Callers who
/// want a full rescan pass `start_index: Some(0)`; callers who want a
/// deeper gap tolerance bump `gap_limit`.
#[derive(Debug, Clone, Copy)]
pub struct IdentityDiscoveryOptions {
    /// Identity index to start scanning from. `None` means "resume one
    /// past the wallet's highest already-registered identity index"
    /// (default).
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
    /// For each identity index starting at `opts.start_index` (or one
    /// past the wallet's highest already-registered identity index
    /// when `None`), derives the ECDSA authentication public key at
    /// key index 0 from the BIP-32 tree and queries Platform for a
    /// registered identity bound to that key hash (the unique-key
    /// lookup). Stops after `opts.gap_limit` consecutive misses.
    ///
    /// For every discovered identity this method also:
    /// - queries DPNS for associated usernames,
    /// - emits an `IdentityKeysChangeSet` upsert with the
    ///   `(wallet_id, identity_index, key_index)` derivation breadcrumb
    ///   so the client (iOS Keychain) can re-derive the private key,
    /// - records the wallet id on the managed identity, and
    /// - sets the identity status to `Active`.
    ///
    /// Newly-discovered identities are added to the local identity
    /// manager and returned. Resume position is derived from
    /// [`IdentityManager::highest_registration_index`] — no separate
    /// watermark to maintain.
    pub async fn discover(
        &self,
        opts: IdentityDiscoveryOptions,
    ) -> Result<Vec<Identity>, PlatformWalletError> {
        self.discover_inner(opts, KeyHashSource::ResidentWallet, None)
            .await
    }

    /// [`Self::discover`], bounding the best-effort DPNS enrichment tail.
    pub(crate) async fn discover_until(
        &self,
        opts: IdentityDiscoveryOptions,
        enrichment_deadline: Option<std::time::Instant>,
    ) -> Result<Vec<Identity>, PlatformWalletError> {
        self.discover_inner(opts, KeyHashSource::ResidentWallet, enrichment_deadline)
            .await
    }

    /// Master-xpriv variant of [`Self::discover`]: run the identical
    /// gap-limit scan / identity-folding / DPNS-enrichment logic, but
    /// derive each probe's MASTER auth pubkey hash from the supplied
    /// master `ExtendedPrivKey` instead of from the in-memory wallet.
    ///
    /// This is the path the iOS Keychain-backed
    /// `WalletType::ExternalSignable` wallets must take: their seed lives
    /// outside the in-process wallet manager, so [`Self::discover`]'s
    /// resident-wallet derive fails with
    /// `External signable wallet has no private key`. The caller resolves
    /// the wallet's mnemonic into `master` on demand (see the FFI
    /// resolver path) and hands it in here; the derivation goes through
    /// the same [`derive_identity_auth_key_hash_from_master`] the
    /// registration path uses, so a rescan derives exactly the key
    /// material a key-resident wallet would.
    ///
    /// `master` must be the BIP-32 master node for this wallet on its
    /// network (`ExtendedPrivKey::new_master(network, mnemonic.to_seed(""))`).
    pub async fn discover_from_master(
        &self,
        opts: IdentityDiscoveryOptions,
        master: &ExtendedPrivKey,
    ) -> Result<Vec<Identity>, PlatformWalletError> {
        self.discover_inner(opts, KeyHashSource::Master(master), None)
            .await
    }

    pub(crate) async fn discover_from_master_until(
        &self,
        opts: IdentityDiscoveryOptions,
        master: &ExtendedPrivKey,
        enrichment_deadline: Option<std::time::Instant>,
    ) -> Result<Vec<Identity>, PlatformWalletError> {
        self.discover_inner(opts, KeyHashSource::Master(master), enrichment_deadline)
            .await
    }

    pub(crate) async fn derive_key_breadcrumbs(
        &self,
        identity: &Identity,
        identity_index: u32,
        network: key_wallet::Network,
        master: Option<&ExtendedPrivKey>,
    ) -> Result<Vec<crate::changeset::KeyWithBreadcrumb>, PlatformWalletError> {
        use super::identity_handle::{
            derive_ecdsa_identity_auth_keypair_from_master, derive_identity_auth_keypair,
        };

        let mut candidate_scalars: std::collections::BTreeMap<
            dpp::identity::KeyID,
            zeroize::Zeroizing<[u8; 32]>,
        > = std::collections::BTreeMap::new();
        match master {
            Some(master) => {
                for key_id in identity.public_keys().keys() {
                    if let Ok(kp) = derive_ecdsa_identity_auth_keypair_from_master(
                        master,
                        network,
                        identity_index,
                        *key_id,
                    ) {
                        candidate_scalars.insert(*key_id, kp.private_key);
                    }
                }
            }
            None => {
                let wm_read = self.core.wallet_manager.read().await;
                let wallet = wm_read.get_wallet(&self.core.wallet_id).ok_or_else(|| {
                    PlatformWalletError::WalletNotFound(
                        "Wallet not found in wallet manager".to_string(),
                    )
                })?;
                for key_id in identity.public_keys().keys() {
                    if let Ok((_, xpriv, _)) =
                        derive_identity_auth_keypair(wallet, network, identity_index, *key_id)
                    {
                        candidate_scalars.insert(*key_id, xpriv.private_key.to_bytes());
                    }
                }
            }
        }

        Ok(breadcrumb_decisions(
            identity,
            identity_index,
            self.core.wallet_id,
            network,
            &candidate_scalars,
        ))
    }

    async fn discover_inner(
        &self,
        opts: IdentityDiscoveryOptions,
        source: KeyHashSource<'_>,
        enrichment_deadline: Option<std::time::Instant>,
    ) -> Result<Vec<Identity>, PlatformWalletError> {
        use super::identity_handle::{derive_identity_auth_key_hash_from_master, MASTER_KEY_INDEX};
        use crate::wallet::identity::state::managed_identity::key_storage::IdentityStatus;
        use dash_sdk::platform::types::identity::PublicKeyHash;
        use dash_sdk::platform::Fetch;

        let (network, cached_start_index, wallet_id) = {
            let wm = self.core.wallet_manager.read().await;
            let wallet = wm.get_wallet(&self.core.wallet_id).ok_or_else(|| {
                PlatformWalletError::WalletNotFound(
                    "Wallet not found in wallet manager".to_string(),
                )
            })?;
            let info = wm.get_wallet_info(&self.core.wallet_id).ok_or_else(|| {
                PlatformWalletError::WalletNotFound(
                    "Wallet info not found in wallet manager".to_string(),
                )
            })?;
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

        let scan_outcome: Result<(), PlatformWalletError> = async {
            while tally.should_continue(gap_limit) {
                let key_hash_array = match source {
                    KeyHashSource::ResidentWallet => {
                        let wm = self.core.wallet_manager.read().await;
                        let wallet = wm.get_wallet(&self.core.wallet_id).ok_or_else(|| {
                            PlatformWalletError::WalletNotFound(
                                "Wallet not found in wallet manager".to_string(),
                            )
                        })?;
                        derive_identity_auth_key_hash(
                            wallet,
                            network,
                            identity_index,
                            MASTER_KEY_INDEX,
                        )?
                    }
                    KeyHashSource::Master(master) => derive_identity_auth_key_hash_from_master(
                        master,
                        network,
                        identity_index,
                        MASTER_KEY_INDEX,
                    )?,
                };

                let fetch_result = Identity::fetch_with_metadata(
                    &self.core.sdk,
                    PublicKeyHash(key_hash_array),
                    None,
                )
                .await;

                match fetch_result {
                    Ok((Some(identity), metadata)) => {
                        let block_time = BlockTime::from(metadata);
                        let identity_id = identity.id();

                        let key_decisions = self
                            .derive_key_breadcrumbs(
                                &identity,
                                identity_index,
                                network,
                                match source {
                                    KeyHashSource::Master(master) => Some(master),
                                    KeyHashSource::ResidentWallet => None,
                                },
                            )
                            .await?;

                        let mut wm_guard = self.core.wallet_manager.write().await;
                        let info_guard = wm_guard
                            .get_wallet_info_mut(&self.core.wallet_id)
                            .ok_or_else(|| {
                                PlatformWalletError::WalletNotFound(
                                    "Wallet info not found in wallet manager".to_string(),
                                )
                            })?;
                        let is_new = info_guard.identity_manager.identity(&identity_id).is_none();
                        if is_new {
                            info_guard.identity_manager.add_identity_unstored(
                                identity.clone(),
                                identity_index,
                                wallet_id,
                            )?;
                        }

                        if let Some(managed) = info_guard
                            .identity_manager
                            .managed_identity_mut(&identity_id)
                        {
                            managed.status = IdentityStatus::Active;
                            managed.wallet_id = Some(wallet_id);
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
                                .map_err(|e| {
                                    PlatformWalletError::Persistence(format!(
                                        "identity keys not persisted during discovery: {e}"
                                    ))
                                })?;
                        }
                        drop(wm_guard);

                        if is_new {
                            discovered.push(identity.clone());
                        }
                        tally.record_sighting();
                    }
                    Ok((None, _)) => {
                        tally.record_miss();
                    }
                    Err(e) => {
                        tracing::warn!(
                            "Failed to query identity at index {}: {}",
                            identity_index,
                            e
                        );
                        tally.record_failure(identity_index, e);
                    }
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

        self.publish_scan_verdict(wallet_id, tally.verdict(start_index, probed_through))
            .await;

        scan_outcome?;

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
                    let mut wm_guard = self.core.wallet_manager.write().await;
                    let info_guard = wm_guard
                        .get_wallet_info_mut(&self.core.wallet_id)
                        .ok_or_else(|| {
                            PlatformWalletError::WalletNotFound(
                                "Wallet info not found in wallet manager".to_string(),
                            )
                        })?;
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
                }
            }
        }

        let _ = cached_start_index;
        let _ = identity_index;

        Ok(discovered)
    }

    /// Record and persist what a gap-limit scan managed to probe.
    async fn publish_scan_verdict(
        &self,
        wallet_id: crate::wallet::platform_wallet::WalletId,
        verdict: crate::changeset::IdentityScanStateEntry,
    ) {
        let recorded = {
            let mut wm = self.core.wallet_manager.write().await;
            match wm.get_wallet_info_mut(&wallet_id) {
                Some(info) => info
                    .identity_manager
                    .record_identity_scan(wallet_id, verdict),
                None => {
                    tracing::warn!(
                        wallet_id = %hex::encode(wallet_id),
                        "identity scan finished for a wallet that is no longer managed; \
                         dropping its verdict"
                    );
                    return;
                }
            }
        };

        let changeset = crate::changeset::PlatformWalletChangeSet {
            identity_scan_state: Some(recorded),
            ..Default::default()
        };
        if let Err(e) = self.persister.store(changeset) {
            tracing::warn!(
                wallet_id = %hex::encode(wallet_id),
                transient = e.is_transient(),
                error = %e,
                "identity-scan verdict could not be persisted; a partial scan will not be \
                 retried after a restart, so an identity at an unanswered index stays hidden \
                 until a later scan publishes a verdict that lands"
            );
        }
    }
}

/// Running bookkeeping for one gap-limit scan, and the verdict it produces.
#[derive(Default)]
struct ScanTally {
    consecutive_misses: u32,
    /// Probes that never reached Platform.
    failed_probes: u32,
    /// The indices behind [`Self::failed_probes`], ascending.
    failed_indices: Vec<u32>,
    /// Every index Platform answered with an identity — including ones the
    /// manager already tracked, which never reach the returned `discovered`
    /// list. A rescan from index 0 (what the app's "Find identities" command
    /// does) re-confirms known identities without adding to `discovered`, so
    /// judging by that list reports a plainly reachable scan as incomplete the
    /// moment any later index fails.
    identities_seen: usize,
    last_probe_error: Option<dash_sdk::Error>,
    /// The index a LOCAL fault stopped the scan at, if one did.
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
