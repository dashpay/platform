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
///
/// - [`KeyHashSource::ResidentWallet`] derives from the in-process
///   `Wallet` key material (the historical path). Only valid for wallets
///   that actually hold a private key in memory
///   (`WalletType::Mnemonic` / `Seed` / `ExtendedPrivKey`).
/// - [`KeyHashSource::Master`] derives from a master `ExtendedPrivKey`
///   the caller resolved from the wallet's mnemonic on demand. This is
///   the path the iOS Keychain-backed `WalletType::ExternalSignable`
///   shape uses: its seed lives outside the in-process wallet manager,
///   so the resident-wallet derive would fail with
///   `External signable wallet has no private key`.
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
///
/// Verification uses the canonical
/// [`IdentityPublicKey::validate_private_key_bytes`] — the same primitive
/// the protocol uses to validate key ownership — so the wallet's match is
/// identical to consensus and cannot drift. For ECDSA it recomputes the
/// compressed public key from the candidate scalar and compares; every key
/// the wallet could own is 33-byte compressed, so this matches all of them.
/// A key that is NOT reproducible from this wallet's seed stays watch-only:
/// a foreign key, a BLS/EdDSA key (an ECDSA-derived candidate never
/// reproduces a different-curve key), or an uncompressed externally-
/// registered ECDSA key (Platform's signature checks accept uncompressed
/// keys, but the wallet only ever derives the compressed form, so such a key
/// simply isn't wallet-derivable). So a non-reproducible key is never handed
/// a (wrong) breadcrumb — the load-bearing guard that stops the client from
/// materializing and signing with a key the identity does not authorize
/// on-chain. An ECDSA *authentication* key that fails to verify at its
/// `key_id` candidate is logged at `warn` so a still-unsignable import is
/// diagnosable in the field (no key material is logged).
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

// ---------------------------------------------------------------------------
// Identity discovery (gap-limit scan)
// ---------------------------------------------------------------------------

/// Configuration knobs for [`IdentityWallet::discover`].
///
/// The defaults match `sync()`'s historical behavior: resume one past
/// the wallet's highest already-registered identity index and stop
/// after [`IDENTITY_GAP_LIMIT`] consecutive empty slots. Callers who
/// want a full rescan pass `start_index: Some(0)`; callers who want a
/// deeper gap tolerance bump `gap_limit`.
///
/// The scan only looks at key index 0 within each identity index. That
/// covers every identity this crate registers (see `registration.rs`:
/// `key_index = 0` is always the MASTER authentication key and is
/// always registered with its pubkey hash indexed on Platform, so it's
/// always discoverable via the unique-key query). Identities
/// registered by foreign clients using non-zero key indices are not
/// covered; that's a deliberate simplification since we haven't
/// encountered wallets that need it.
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
    ///
    /// Crate-private on purpose. The deadline is a property of the one caller
    /// that owns a budget — the startup sequence, which gates Core SPV — not
    /// of the discovery options every client passes, so it does not belong on
    /// the public [`IdentityDiscoveryOptions`].
    ///
    /// It bounds the enrichment only, never the scan: enrichment runs *after*
    /// the scan verdict is published, so stopping in it costs a username
    /// lookup and never a verdict. A caller that instead wraps the whole call
    /// in one outer timeout cannot tell "the scan was abandoned mid-walk" from
    /// "the scan finished and its enrichment ran long", and has to assume the
    /// former — recording an abandoned-scan verdict over a scan that answered
    /// every index, which sets a sticky `unlocated_gap` and forces a from-zero
    /// rescan on every launch for as long as DPNS stays slow.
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

    /// [`Self::discover_from_master`], bounding the DPNS enrichment tail.
    ///
    /// Crate-private sibling of [`Self::discover_until`]; see there for why
    /// the deadline is not an option field.
    pub(crate) async fn discover_from_master_until(
        &self,
        opts: IdentityDiscoveryOptions,
        master: &ExtendedPrivKey,
        enrichment_deadline: Option<std::time::Instant>,
    ) -> Result<Vec<Identity>, PlatformWalletError> {
        self.discover_inner(opts, KeyHashSource::Master(master), enrichment_deadline)
            .await
    }

    /// Derive a candidate ECDSA auth scalar for every on-chain key of a
    /// just-found `identity`, verify each reproduces the published key, and
    /// return the per-key derivation-breadcrumb decisions (see
    /// [`breadcrumb_decisions`]). Shared by the discovery scan and the
    /// index-load path so both materialize the identity's *full* signable
    /// key set — not just the MASTER key — letting an imported identity
    /// sign with its HIGH / CRITICAL keys.
    ///
    /// `master == Some(..)` derives lock-free from the resolved master
    /// xpriv (external-signable wallets); `None` derives from the resident
    /// in-memory wallet under a brief read lock that is dropped before the
    /// caller takes the write lock to emit. `key_index == key_id` mirrors
    /// the registration path; the per-key verify makes a wrong assumption
    /// fail safe (watch-only).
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
                // The wallet was present for the master probe one step
                // earlier; its absence here is a genuine error, so fail loud
                // (consistent with every other manager lookup in this file)
                // rather than silently leaving every key watch-only.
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

    /// Shared gap-limit scan body for [`Self::discover`] and
    /// [`Self::discover_from_master`]. The only thing the two callers
    /// vary is `source`, which decides how each probe's MASTER auth
    /// pubkey hash is derived (in-memory wallet under a per-index read
    /// lock, vs. a resolved master xpriv). Everything downstream — the
    /// Platform unique-hash lookup, identity folding, derivation
    /// breadcrumb, and DPNS enrichment — is identical, so it lives here
    /// once.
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

        // `MASTER_KEY_INDEX = 0` pulled in from `identity_handle` —
        // only key_index 0 is ever registered as the MASTER auth
        // key; scanning higher indices is redundant since the same
        // identity would be returned by any of its authentication
        // pubkey hashes.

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
            // Resume one past the highest already-registered slot.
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
        // the verdict below. Every `?` in here is a LOCAL fault — a wallet that
        // left the manager, a persistence write that failed — not a probe that
        // went unanswered, and each of them abandons the scan part-way through
        // the index space. Returning straight out would leave no verdict at
        // all, and "unknown" is what keeps the warm-launch shortcut: the next
        // launch sees the identities this scan already folded in, takes the
        // shortcut, and never looks at the indices it never reached. That is
        // the missed-identity shape on the local-fault path, so the error is
        // carried out to the publish below rather than thrown from the middle
        // of the walk.
        let scan_outcome: Result<(), PlatformWalletError> = async {
            while tally.should_continue(gap_limit) {
                // Derive the MASTER auth pubkey hash for this identity index
                // from whichever source the caller picked. The per-index read
                // lock is only needed for the wallet-internal derive (it reads
                // the resident key material); the master derive is a pure,
                // lock-free secp256k1 pass.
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

                // Query Platform for an identity registered with this key
                // hash. No locks are held during this network call.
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

                        // Derive + verify a candidate for every on-chain key
                        // (shared with the index-load path) BEFORE taking the write
                        // lock — candidate derivation borrows the resident wallet /
                        // master xpriv, while breadcrumb emission needs `&mut info`.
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

                        // Acquire write lock to add/enrich the identity, then emit
                        // every per-key breadcrumb in one batched changeset.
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
                            // Stored below, with its verified keys, as one
                            // changeset.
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

        // Record what this scan could and could not answer, before the verdict
        // on whether its *result* is usable. The two are independent: a scan
        // that found an identity despite an unanswered probe returns `Ok` and
        // is still not a scan anybody may build a "nothing left to find"
        // conclusion on. Published on every ending — an unreachable Platform is
        // the strongest possible reason to scan again, and so is a scan that
        // was cut short by a fault on this device.
        self.publish_scan_verdict(wallet_id, tally.verdict(start_index, probed_through))
            .await;

        // Only now, with the verdict on record either way.
        scan_outcome?;

        if tally.is_trustworthy() {
            // Found something despite a failed probe: the discovered
            // identities are already persisted, so return them rather than
            // discarding the work. The gap is still worth a line — an identity
            // at the failed index would be missed until the next scan.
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

        // --- DPNS lookup for all discovered identities ---
        for (enriched, identity) in discovered.iter().enumerate() {
            // Stopped between identities, the same discipline the contact
            // drains use. This loop is the only unbudgeted network walk inside
            // a call the startup sequence bounds from the outside, and it runs
            // AFTER `publish_scan_verdict` above — so an outer timeout that
            // fires in here cancels a scan whose verdict already landed, and
            // the caller, seeing only a cancelled future, records it as an
            // abandoned scan. Enrichment is best-effort: a username this pass
            // does not fetch is picked up by the next one, while a scan
            // verdict wrongly overwritten with "abandoned" costs a from-zero
            // rescan on every launch until a clean scan gets all the way
            // through.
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

        // No standalone scan watermark to advance — resume position is
        // derived next call from `IdentityManager::highest_registration_index`,
        // which the inserted identities above already bumped.
        let _ = cached_start_index;
        let _ = identity_index;

        Ok(discovered)
    }

    /// Record and persist what a gap-limit scan managed to probe.
    ///
    /// Best-effort by design, and on the persist half only: the in-memory
    /// record always lands, so a second bring-up in this process already sees
    /// an incomplete scan and rescans. A failed persist costs the verdict its
    /// survival across a restart, and it must not be allowed to fail the scan
    /// that just succeeded.
    ///
    /// `store` is attempted once; persistence failures are logged and swallowed.
    async fn publish_scan_verdict(
        &self,
        wallet_id: crate::wallet::platform_wallet::WalletId,
        verdict: crate::changeset::IdentityScanStateEntry,
    ) {
        // What lands in memory is the verdict folded over the one already on
        // record, so that is what gets persisted too — persisting this scan's
        // own verdict instead would drop the gaps the fold carried forward.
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
///
/// A scan answers "which identities does this seed own", and there are three
/// endings, not two: it found some, it confirmed there are none, or it never
/// got an answer. The third must not be reported as the second: if a failed
/// probe incremented the same miss counter as an empty index, a scan that
/// reached no one at all would return "this seed owns no identity". Callers cannot retry
/// what they were told is a definitive answer, so a few seconds of network
/// trouble after restore-from-seed cost a whole session's DashPay state.
///
/// The counters live here, rather than as locals in `discover_inner`, so tests
/// drive the same bookkeeping production does. Asserting on a bare predicate
/// proved too weak: it kept passing while the scan fed it the wrong number.
#[derive(Default)]
struct ScanTally {
    /// Empty-or-unanswered indices since the last sighting. Terminates the
    /// scan at the gap limit.
    consecutive_misses: u32,
    /// Probes that never reached Platform.
    failed_probes: u32,
    /// The indices behind [`Self::failed_probes`], ascending.
    ///
    /// The count alone says a scan was partial; the indices say *where*, which
    /// is what makes the verdict actionable — a later launch knows exactly
    /// which slots were never answered, and a reader of the persisted verdict
    /// can tell an unanswered probe from a scan that was simply cut short.
    failed_indices: Vec<u32>,
    /// Every index Platform answered with an identity — including ones the
    /// manager already tracked, which never reach the returned `discovered`
    /// list. A rescan from index 0 (what the app's "Find identities" command
    /// does) re-confirms known identities without adding to `discovered`, so
    /// judging by that list reports a plainly reachable scan as incomplete the
    /// moment any later index fails.
    identities_seen: usize,
    /// Last probe failure, kept typed so callers can inspect the variant
    /// rather than parse a rendered string.
    last_probe_error: Option<dash_sdk::Error>,
    /// The index a LOCAL fault stopped the scan at, if one did.
    ///
    /// Held apart from [`Self::failed_indices`] so [`Self::failed_probes`] and
    /// the incomplete-scan error keep meaning exactly "probes Platform never
    /// answered" — a persistence write that failed is not a network condition
    /// and must not be reported as one. [`Self::verdict`] folds the two
    /// together, because to a later launch they are the same fact: an index
    /// nobody answered.
    aborted_at_index: Option<u32>,
}

impl ScanTally {
    /// Whether the scan should probe another index.
    fn should_continue(&self, gap_limit: u32) -> bool {
        self.consecutive_misses < gap_limit
    }

    /// Platform answered with an identity at this index.
    fn record_sighting(&mut self) {
        self.identities_seen += 1;
        self.consecutive_misses = 0;
    }

    /// Platform answered, definitively, that this index holds no identity.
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

    /// A local fault abandoned the scan at `index` — the walk stopped there,
    /// so that index and every one above it went unanswered.
    ///
    /// Recorded so [`Self::verdict`] cannot call an abandoned scan complete.
    /// It does not touch the probe counters: the scan did not fail to REACH
    /// Platform, it failed on this device, and conflating the two would make
    /// the incomplete-scan error claim a network cause it has no evidence for.
    fn record_local_fault(&mut self, index: u32) {
        self.aborted_at_index = Some(index);
    }

    /// Every index this scan did not answer, ascending — unanswered probes
    /// plus the index a local fault abandoned it at.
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

    /// The verdict to persist for this scan, over the index range
    /// `probed_from..probed_through` it walked.
    ///
    /// The range is carried into the verdict because a later scan may only
    /// clear a recorded gap it actually covered — a suffix scan that resumes
    /// past an unanswered index has said nothing about it.
    ///
    /// Separate from [`Self::is_trustworthy`] and not its mirror: a scan that
    /// found an identity despite an unanswered probe IS trustworthy — its
    /// findings are real and worth keeping — and is still not complete. That
    /// gap is precisely where an identity goes missing for the life of an
    /// installation, so the two questions get two methods.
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

    /// Whether the scan's literal result may be reported as-is.
    ///
    /// Emptiness is only trustworthy when every probe was answered. A scan
    /// that saw an identity is trustworthy either way: it reached Platform and
    /// the seed demonstrably owns one, and the caller re-scans later for
    /// anything a failed index hid.
    fn is_trustworthy(&self) -> bool {
        self.identities_seen > 0 || self.failed_probes == 0
    }

    /// The error an untrustworthy scan returns, carrying the last probe
    /// failure as its `source`.
    fn into_incomplete_error(self, start_index: u32, next_index: u32) -> PlatformWalletError {
        PlatformWalletError::IdentityDiscoveryIncomplete {
            start_index,
            probed: next_index.saturating_sub(start_index),
            failed_probes: self.failed_probes,
            // Unreachable by construction: `is_trustworthy` only returns false
            // when `failed_probes > 0`, and every failure records its error.
            // Named rather than papered over with a plausible-looking cause.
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
