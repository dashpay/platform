//! Identity discovery via gap-limit HD scan.

use std::collections::BTreeMap;

use dash_sdk::platform::identity_keys::look_up_identity_index;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::identity_public_key::methods::hash::IdentityPublicKeyHashMethodsV0;
use dpp::identity::{Identity, KeyID};
use zeroize::Zeroizing;

use crate::changeset::KeyWithBreadcrumb;
use crate::error::PlatformWalletError;
use crate::wallet::identity::crypto::signs_with_derived_identity_key;
use crate::wallet::identity::network::contact_requests::budget_spent;
use crate::BlockTime;

use super::identity_handle::derive_identity_private_key_from_seed;
use super::master_key_lookup::{
    identity_for_index, seed_master_key_hashes, warn_of_identities_left_out, IdentityForIndex,
    ResidentMasterKeys,
};
use super::*;

/// Where the MASTER key hashes each identity index of the discovery scan is
/// looked up by, and the candidates that decide each found key's breadcrumb,
/// come from. The two
/// discovery entry points differ *only* in this: everything else (gap-limit
/// bookkeeping, Platform lookup, identity folding, DPNS enrichment) is shared
/// in [`IdentityWallet::discover_inner`].
///
/// - [`KeyHashSource::ResidentWallet`] derives from the in-process
///   `Wallet` key material (the historical path). Only valid for wallets
///   that actually hold a private key in memory
///   (`WalletType::Mnemonic` / `Seed` / `ExtendedPrivKey`). One made from an
///   extended private key has no seed, so it is looked up by its secp256k1
///   MASTER key alone and finds no identity registered with a post-quantum
///   MASTER key (`ResidentMasterKeys`).
/// - [`KeyHashSource::Seed`] derives from the wallet's BIP39 seed, which the
///   caller resolved from the wallet's mnemonic on demand. This is the path
///   the iOS Keychain-backed `WalletType::ExternalSignable` shape uses: its
///   seed lives outside the in-process wallet manager, so the resident-wallet
///   derive would fail with `External signable wallet has no private key`.
///   The seed, not a master key, because the post-quantum, ML-KEM and
///   composite keys are derived in the hardened tree, and ECDSA_P384 keys in
///   the P-384 tree, both of which start from the seed.
enum KeyHashSource<'a> {
    /// Derive each index's hashes from the in-memory wallet, whose key
    /// material is read under a per-index read lock on the shared
    /// `WalletManager`.
    ResidentWallet,
    /// Derive each index's hashes from this BIP39 seed (pure, no lock).
    Seed(&'a [u8; 64]),
}

/// For each on-chain key of `identity`, decide its derivation breadcrumb:
/// `Some((wallet_id, identity_index, key_id))` when `candidate_private_keys`
/// holds, for the key's id, the private key of the key of its type the wallet
/// derives at `(identity_index, key_id)`, and that private key is the key's,
/// so the client can re-derive that key's private material from the wallet
/// seed; else `None`, a watch-only key the wallet cannot sign with.
///
/// The candidates are derived by key type with the one derivation rule
/// (`identity_key_derivation`): an ECDSA key's on the DIP-9 ECDSA path, a
/// post-quantum, ML-KEM or composite key's in the hardened tree, an
/// ECDSA_P384 key's in the P-384 tree. Whether a candidate is the key is
/// dpp's decision (`IdentityPublicKey::validate_private_key_slice`), the rule
/// the hosts' derive export checks with too, so a change to it reaches both.
/// A key that is NOT reproducible from this wallet's seed stays watch-only: a
/// foreign key, a BLS key (the wallet derives none), or an uncompressed
/// externally-registered ECDSA key (Platform's signature checks accept
/// uncompressed keys, but the wallet only ever derives the compressed form).
/// So a non-reproducible key is never handed a (wrong) breadcrumb, the
/// load-bearing guard that stops the client from materializing and signing
/// with a key the identity does not authorize on-chain. A key of a type the
/// wallet signs for with a derived key that fails to verify at its `key_id`
/// candidate is logged at `warn` so a still-unsignable import is diagnosable
/// in the field (no key material is logged).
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
                // The key the wallet derives at this slot is the on-chain key,
                // so this wallet owns it: emit the coordinates. The candidate
                // was verified here and is wiped with the map, never carried
                // out. The client re-derives the key on demand from the
                // Keychain seed at this breadcrumb when it needs to sign.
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
/// The scan only looks at key index 0 within each identity index, the
/// MASTER authentication key of an identity a wallet registers, and looks
/// the index up by that key in each type the SDK finds an identity by
/// (`dash_sdk::platform::identity_keys::master_key_types`): a post-quantum
/// type the seed derives and Platform indexes by the key's hash, the kind
/// of MASTER key an identity registered from protocol version 16 carries,
/// and the secp256k1 key of DIP-9's BIP32 path, which every identity a
/// wallet registered before that carries. An index is empty only when
/// every one of those lookups answered and none found an identity that
/// carries the key as its MASTER key. Not covered: an identity registered by another
/// client with its MASTER key at a non-zero key index, one whose MASTER
/// key is an `ML_DSA_65_HASH256` key (not a unique key, so Platform does
/// not index the identity by it), and, for a wallet made from an extended
/// private key, which has no seed, every identity with a post-quantum
/// MASTER key.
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
    /// when `None`), derives the MASTER authentication key at key index 0
    /// in each type an identity registered there may carry (see
    /// [`IdentityDiscoveryOptions`]) and queries Platform for a registered
    /// identity bound to each key's hash (the unique-key lookup), all at
    /// once. Stops after `opts.gap_limit` consecutive indices at which none
    /// of them found an identity.
    ///
    /// A wallet holds one identity at an index. When identities were
    /// registered at one index with MASTER keys of different types, the
    /// wallet keeps the one it already holds there, or takes the first
    /// found (`master_key_lookup::identity_for_index`), and logs that there
    /// are others. A free index takes its identity only once every lookup
    /// asked before the one that found it was answered; until then the index
    /// is recorded as unanswered and a later scan looks it up again.
    ///
    /// The scan works for the wallet this handle was taken for. Once that
    /// wallet is removed, or re-created under its id, the scan stops as
    /// `WalletNotFound` and writes nothing to the replacement: no identity,
    /// no key, no scan verdict, no username.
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

    /// Seed variant of [`Self::discover`]: run the identical gap-limit scan /
    /// identity-folding / DPNS-enrichment logic, but derive each probe's
    /// MASTER auth pubkey hash, and each found key's breadcrumb candidate,
    /// from the supplied BIP39 seed instead of from the in-memory wallet.
    ///
    /// This is the path the iOS Keychain-backed
    /// `WalletType::ExternalSignable` wallets must take: their seed lives
    /// outside the in-process wallet manager, so [`Self::discover`]'s
    /// resident-wallet derive fails with
    /// `External signable wallet has no private key`. The caller resolves
    /// the wallet's mnemonic into `seed` on demand (see the FFI resolver
    /// path) and hands it in here; the hashes are the ones a key-resident
    /// wallet with the same seed is looked up by
    /// (`master_key_lookup::seed_master_key_hashes`), so a rescan finds the
    /// same identities. A found key of the hardened tree or the P-384 tree
    /// gets its breadcrumb here too: both trees start from the seed.
    ///
    /// `seed` is the wallet's BIP39 seed (`mnemonic.to_seed("")`).
    pub async fn discover_from_seed(
        &self,
        opts: IdentityDiscoveryOptions,
        seed: &[u8; 64],
    ) -> Result<Vec<Identity>, PlatformWalletError> {
        self.discover_inner(opts, KeyHashSource::Seed(seed), None)
            .await
    }

    /// [`Self::discover_from_seed`], bounding the DPNS enrichment tail.
    ///
    /// Crate-private sibling of [`Self::discover_until`]; see there for why
    /// the deadline is not an option field.
    pub(crate) async fn discover_from_seed_until(
        &self,
        opts: IdentityDiscoveryOptions,
        seed: &[u8; 64],
        enrichment_deadline: Option<std::time::Instant>,
    ) -> Result<Vec<Identity>, PlatformWalletError> {
        self.discover_inner(opts, KeyHashSource::Seed(seed), enrichment_deadline)
            .await
    }

    /// Derive, for every on-chain key of a just-found `identity`, the private
    /// key of the key of its type the wallet derives at
    /// `(identity_index, key_id)`, and return the per-key
    /// derivation-breadcrumb decisions (see [`breadcrumb_decisions`]). Shared
    /// by the discovery scan and the index-load path so both materialize the
    /// identity's *full* signable key set, post-quantum keys included, not
    /// just the MASTER key, letting an imported identity sign with its HIGH /
    /// CRITICAL keys.
    ///
    /// `seed == Some(..)` derives from the resolved seed (external-signable
    /// wallets). `None` derives from the resident in-memory wallet: its seed
    /// is read once under a brief read lock that is released before any key
    /// is derived, so the key generation (an SLH-DSA key pair takes
    /// milliseconds) never holds the wallet manager. A resident wallet made
    /// from an extended private key has no seed: its ECDSA keys are derived
    /// under the lock (cheap), and its keys of the hardened tree and the P-384
    /// tree, which derive from the seed only, stay watch-only. A key of a type the
    /// wallet does not derive gets no candidate. `key_index == key_id` mirrors
    /// the registration path; the per-key verify makes a wrong assumption fail
    /// safe (watch-only).
    pub(crate) async fn derive_key_breadcrumbs(
        &self,
        identity: &Identity,
        identity_index: u32,
        network: key_wallet::Network,
        seed: Option<&[u8; 64]>,
    ) -> Result<Vec<KeyWithBreadcrumb>, PlatformWalletError> {
        let mut candidate_private_keys: BTreeMap<KeyID, Zeroizing<Vec<u8>>> = BTreeMap::new();
        let resident_seed: Option<Zeroizing<[u8; 64]>> = match seed {
            Some(_) => None,
            None => {
                let wm_read = self.wallet_manager.read().await;
                // The wallet was present for the master probe one step
                // earlier; its absence here is a genuine error, so fail loud
                // (consistent with every other manager lookup in this file)
                // rather than silently leaving every key watch-only.
                let wallet = wm_read.get_wallet(&self.wallet_id).ok_or_else(|| {
                    PlatformWalletError::WalletNotFound(
                        "Wallet not found in wallet manager".to_string(),
                    )
                })?;
                let resident_seed = wallet.wallet_seed_bytes();
                if resident_seed.is_none() {
                    // No seed: the ECDSA keys from the extended private key,
                    // under the lock; `derive_identity_key_bytes` refuses the
                    // keys of the seed trees.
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
        // The lock above is released here; the seed derivation runs without it.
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
            self.wallet_id,
            network,
            &candidate_private_keys,
        ))
    }

    /// Shared gap-limit scan body for [`Self::discover`] and
    /// [`Self::discover_from_seed`]. The only thing the two callers
    /// vary is `source`, which decides how each index's MASTER key
    /// hashes and each found key's breadcrumb candidate are derived
    /// (in-memory wallet, vs. a resolved seed). Everything downstream — the
    /// Platform unique-hash lookups, identity folding, derivation
    /// breadcrumb, and DPNS enrichment — is identical, so it lives here
    /// once.
    async fn discover_inner(
        &self,
        opts: IdentityDiscoveryOptions,
        source: KeyHashSource<'_>,
        enrichment_deadline: Option<std::time::Instant>,
    ) -> Result<Vec<Identity>, PlatformWalletError> {
        use crate::wallet::identity::state::managed_identity::key_storage::IdentityStatus;

        // Only key index 0 (`MASTER_KEY_INDEX`) is ever registered as the
        // MASTER auth key; scanning higher indices is redundant since the
        // same identity would be returned by any of its authentication
        // pubkey hashes.

        let (network, cached_start_index, wallet_id) = {
            let wm = self.wallet_manager.read().await;
            let (wallet, info) = self
                .current_wallet_and_info(&wm)
                .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?;
            // Resume one past the highest already-registered slot.
            let resume_from = info
                .identity_manager
                .highest_registration_index(&self.wallet_id)
                .map_or(0, |i| i + 1);
            (wallet.network, resume_from, self.wallet_id)
        };

        let start_index = opts.start_index.unwrap_or(cached_start_index);
        let gap_limit = opts.gap_limit.max(1);

        let mut identity_index = start_index;
        let mut discovered: Vec<Identity> = Vec::new();
        let mut tally = ScanTally::default();

        // The scan runs inside its own block so its early returns cannot skip
        // the verdict below. Every read and write of the wallet in it goes
        // through this handle's generation check (`current_wallet_and_info`,
        // `current_wallet_info_mut`): the lookups run without the manager's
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
        let scan_outcome: Result<(), PlatformWalletError> = async {
            while tally.should_continue(gap_limit) {
                // Derive the MASTER key hashes this identity index is looked
                // up by from whichever source the caller picked. The read lock
                // is only held to read the resident key material; the hashes
                // are derived without it (an SLH-DSA key pair takes some
                // ten milliseconds).
                let hashes = match source {
                    KeyHashSource::ResidentWallet => {
                        let resident = {
                            let wm = self.wallet_manager.read().await;
                            let (wallet, _) =
                                self.current_wallet_and_info(&wm).ok_or_else(|| {
                                    PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id))
                                })?;
                            ResidentMasterKeys::of(wallet, network, identity_index)?
                        };
                        resident.into_hashes(network, identity_index)?
                    }
                    KeyHashSource::Seed(seed) => {
                        seed_master_key_hashes(seed, network, identity_index)?
                    }
                };

                // Query Platform for an identity registered with each key
                // hash. No locks are held during these network calls.
                let mut lookup = look_up_identity_index(&self.sdk, &hashes).await;
                for (key_type, e) in &lookup.unanswered {
                    tracing::warn!(
                        "Failed to query identity at index {} by its {} master key: {}",
                        identity_index,
                        key_type,
                        e
                    );
                }

                if lookup.found.is_empty() {
                    // Empty only when every hash was answered: one that went
                    // unanswered may be the one the identity carries.
                    match lookup.unanswered.into_iter().next() {
                        None => tally.record_miss(),
                        Some((_, e)) => tally.record_failure(identity_index, e),
                    }
                } else {
                    // The index holds an identity. Which one the wallet holds
                    // there is decided against the one it holds already.
                    let holder = {
                        let wm = self.wallet_manager.read().await;
                        self.current_wallet_info(&wm)?
                            .identity_manager
                            .identity_id_at_index(&wallet_id, identity_index)
                    };
                    // Kept for the tally: an index left unsettled is recorded
                    // with the failure that left it so.
                    let unsettling_failure = if holder.is_none() && !lookup.first_found_is_settled()
                    {
                        lookup.unanswered.pop().map(|(_, e)| e)
                    } else {
                        None
                    };
                    let (for_index, left_out) = identity_for_index(lookup, holder);
                    warn_of_identities_left_out(&wallet_id, identity_index, &left_out);

                    let found = match for_index {
                        IdentityForIndex::Taken(found) => Some(*found),
                        // The wallet's own identity was not found; no other
                        // one replaces it, and the index is still a used one.
                        IdentityForIndex::HolderNotFound => None,
                        // A lookup asked before the one that found an identity
                        // went unanswered, so which identity the index takes is
                        // not known yet. Nothing is taken, and the index is on
                        // record as unanswered for a later scan.
                        IdentityForIndex::Unsettled => None,
                    };
                    if let Some(found) = found {
                        let identity = found.identity;
                        let block_time = BlockTime::from(found.metadata);
                        let identity_id = identity.id();

                        // Derive + verify a candidate for every on-chain key
                        // (shared with the index-load path) BEFORE taking the write
                        // lock — candidate derivation borrows the resident wallet /
                        // seed, while breadcrumb emission needs `&mut info`.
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

                        // The candidates above are derived synchronously (an
                        // SLH-DSA key pair takes milliseconds per key), and the
                        // write lock below may be taken without yielding. Yield
                        // here, so a timeout around the scan (the startup budget)
                        // can stop it before the store begins rather than after.
                        tokio::task::yield_now().await;

                        // Acquire write lock to add/enrich the identity, then emit
                        // every per-key breadcrumb in one batched changeset.
                        let mut wm_guard = self.wallet_manager.write().await;
                        let info_guard = self.current_wallet_info_mut(&mut wm_guard)?;
                        let is_new = info_guard.identity_manager.identity(&identity_id).is_none();
                        // Checked again under the write lock: a registration or
                        // another scan may have put another identity at this
                        // index while this one's keys were derived. This one is
                        // then not the index's, whether the manager is new to it
                        // or already holds it elsewhere (an identity it watches):
                        // adding it would replace the holder, and storing its
                        // keys would give them the breadcrumbs of an index it
                        // does not hold.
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
                        }
                        drop(wm_guard);

                        if is_new && !index_taken {
                            discovered.push(identity);
                        }
                    }
                    match unsettling_failure {
                        None => tally.record_sighting(),
                        Some(e) => tally.record_unsettled(identity_index, e),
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
        let published = self
            .publish_scan_verdict(wallet_id, tally.verdict(start_index, probed_through))
            .await;

        // Only now, with the verdict on record either way.
        scan_outcome?;
        // The wallet was removed, or re-created under its id, after the last
        // index was looked up: there is no wallet left this scan's result is
        // about, and the replacement received nothing of it.
        if !published {
            return Err(PlatformWalletError::WalletNotFound(hex::encode(wallet_id)));
        }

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
                    let mut wm_guard = self.wallet_manager.write().await;
                    let info_guard = self.current_wallet_info_mut(&mut wm_guard)?;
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

    /// Record and persist what a gap-limit scan managed to probe, for the
    /// wallet the scan ran for. Returns whether that wallet is still the one
    /// the manager holds: `false` when it was removed, or re-created under
    /// its id, in which case nothing is recorded or stored. A verdict about
    /// a removed wallet says nothing about its replacement.
    ///
    /// Best-effort by design, and on the persist half only: the in-memory
    /// record always lands, so a second bring-up in this process already sees
    /// an incomplete scan and rescans. A failed persist costs the verdict its
    /// survival across a restart, and it must not be allowed to fail the scan
    /// that just succeeded.
    ///
    /// `store` is attempted once; persistence failures are logged and swallowed.
    /// It runs under the manager's write lock, with the generation check: the
    /// store is keyed by wallet id, and released first, a wallet re-created
    /// under the id in between would have the removed one's verdict stored
    /// for it.
    async fn publish_scan_verdict(
        &self,
        wallet_id: crate::wallet::platform_wallet::WalletId,
        verdict: crate::changeset::IdentityScanStateEntry,
    ) -> bool {
        let mut wm = self.wallet_manager.write().await;
        let Ok(info) = self.current_wallet_info_mut(&mut wm) else {
            tracing::warn!(
                wallet_id = %hex::encode(wallet_id),
                "identity scan finished for a wallet that is no longer managed; \
                 dropping its verdict"
            );
            return false;
        };
        // What lands in memory is the verdict folded over the one already on
        // record, so that is what gets persisted too — persisting this scan's
        // own verdict instead would drop the gaps the fold carried forward.
        let recorded = info
            .identity_manager
            .record_identity_scan(wallet_id, verdict);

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
        true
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
    /// Every index Platform answered with an identity the wallet holds
    /// there — including ones the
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

    /// Platform answered with an identity at this index, and a lookup asked
    /// before the one that found it went unanswered, so the index's identity
    /// is not settled and nothing was taken. The index is a used one, so it
    /// ends the run of misses as a sighting does, and it is unanswered, so a
    /// later scan looks it up again.
    ///
    /// It is not counted among [`Self::identities_seen`]: the wallet holds no
    /// identity for it, so a scan whose only finds were left unsettled has
    /// nothing to report and is not trustworthy. It ends as
    /// `IdentityDiscoveryIncomplete`, which a caller retries, and never as an
    /// empty result, which a caller reads as "this seed owns no identity".
    fn record_unsettled(&mut self, index: u32, error: dash_sdk::Error) {
        self.consecutive_misses = 0;
        self.last_probe_error = Some(error);
        self.failed_probes += 1;
        self.failed_indices.push(index);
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
mod tests {
    use super::super::identity_handle::{
        derive_identity_key_from_seed, derive_identity_private_key_from_seed,
    };
    use super::super::master_key_lookup::test_support::{
        bip32_identity, expect_index_lookups, expect_one_index_lookup, post_quantum_identity,
        restored_wallet,
    };
    use super::{breadcrumb_decisions, IdentityDiscoveryOptions, PlatformWalletError, ScanTally};
    use crate::changeset::{IdentityKeyDerivationIndices, KeyWithBreadcrumb};
    use dpp::identity::accessors::IdentityGettersV0;
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::v0::IdentityV0;
    use dpp::identity::{Identity, IdentityPublicKey, KeyID, KeyType, Purpose, SecurityLevel};
    use dpp::prelude::Identifier;
    use key_wallet::mnemonic::Mnemonic;
    use key_wallet::Network;
    use std::collections::BTreeMap;
    use zeroize::Zeroizing;

    const TEST_MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon \
         abandon abandon abandon abandon abandon about";

    fn test_seed() -> Zeroizing<[u8; 64]> {
        Mnemonic::from_phrase(TEST_MNEMONIC)
            .expect("mnemonic")
            .to_seed("")
    }

    /// The public key data of the `key_type` key the test wallet derives at
    /// `(identity_index, key_index)` on testnet.
    fn derived_key_data(key_type: KeyType, identity_index: u32, key_index: u32) -> Vec<u8> {
        derive_identity_key_from_seed(
            &test_seed(),
            Network::Testnet,
            key_type,
            identity_index,
            key_index,
        )
        .expect("the wallet derives the key")
        .public_key_data
    }

    fn auth_key(id: KeyID, key_type: KeyType, data: Vec<u8>) -> IdentityPublicKey {
        IdentityPublicKey::V0(IdentityPublicKeyV0 {
            id,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::HIGH,
            contract_bounds: None,
            key_type,
            read_only: false,
            data: dpp::platform_value::BinaryData::new(data),
            disabled_at: None,
        })
    }

    fn identity_with_keys(keys: Vec<IdentityPublicKey>) -> Identity {
        let mut map = BTreeMap::new();
        for k in keys {
            map.insert(k.id(), k);
        }
        Identity::V0(IdentityV0 {
            id: Identifier::from([0x42; 32]),
            public_keys: map,
            balance: 0,
            revision: 0,
        })
    }

    /// The candidates `derive_key_breadcrumbs` builds from a seed: for each
    /// key, the private key the wallet derives for a key of its type at
    /// `(identity_index, key_id)`.
    fn seed_candidates(
        identity: &Identity,
        identity_index: u32,
    ) -> BTreeMap<KeyID, Zeroizing<Vec<u8>>> {
        identity
            .public_keys()
            .iter()
            .filter_map(|(key_id, key)| {
                derive_identity_private_key_from_seed(
                    &test_seed(),
                    Network::Testnet,
                    key.key_type(),
                    identity_index,
                    *key_id,
                )
                .ok()
                .map(|private_key| (*key_id, private_key))
            })
            .collect()
    }

    fn by_id(decisions: &[KeyWithBreadcrumb]) -> BTreeMap<KeyID, &KeyWithBreadcrumb> {
        decisions.iter().map(|d| (d.key.id(), d)).collect()
    }

    /// Every on-chain key re-derivable at `(identity_index, key_id)` earns a
    /// breadcrumb. This is the fix for "imported identity cannot sign":
    /// before, only the MASTER key was breadcrumbed, so the non-master
    /// signing keys had no private material and signing failed.
    #[test]
    fn breadcrumb_decisions_emits_for_every_reproducible_key() {
        let wallet_id = [0xAB; 32];
        let identity_index = 0u32;

        let keys = (0u32..5)
            .map(|key_id| {
                auth_key(
                    key_id,
                    KeyType::ECDSA_SECP256K1,
                    derived_key_data(KeyType::ECDSA_SECP256K1, identity_index, key_id),
                )
            })
            .collect();
        let identity = identity_with_keys(keys);

        let decisions = breadcrumb_decisions(
            &identity,
            identity_index,
            wallet_id,
            Network::Testnet,
            &seed_candidates(&identity, identity_index),
        );
        assert_eq!(decisions.len(), 5);
        for decision in &decisions {
            assert_eq!(
                decision.breadcrumb,
                Some((wallet_id, identity_index, decision.key.id())),
                "key {} must be breadcrumbed",
                decision.key.id()
            );
        }
    }

    /// A post-quantum key the wallet derives at its slot in the hardened tree
    /// earns its breadcrumb, for each of the four post-quantum signature
    /// types, alongside an ECDSA key; one of those types at a slot whose key
    /// is another stays watch-only.
    #[test]
    fn should_breadcrumb_a_post_quantum_key_the_wallet_derives_at_its_slot() {
        let wallet_id = [0xAB; 32];
        let identity_index = 1u32;
        let identity = identity_with_keys(vec![
            auth_key(
                0,
                KeyType::ECDSA_SECP256K1,
                derived_key_data(KeyType::ECDSA_SECP256K1, identity_index, 0),
            ),
            auth_key(
                1,
                KeyType::ML_DSA_65,
                derived_key_data(KeyType::ML_DSA_65, identity_index, 1),
            ),
            auth_key(
                2,
                KeyType::SLH_DSA_SHA2_128S,
                derived_key_data(KeyType::SLH_DSA_SHA2_128S, identity_index, 2),
            ),
            auth_key(
                3,
                KeyType::ML_DSA_65_HASH256,
                derived_key_data(KeyType::ML_DSA_65_HASH256, identity_index, 3),
            ),
            auth_key(
                4,
                KeyType::ML_DSA_44,
                derived_key_data(KeyType::ML_DSA_44, identity_index, 4),
            ),
            // The ML_DSA_65 key of another slot under key id 5.
            auth_key(
                5,
                KeyType::ML_DSA_65,
                derived_key_data(KeyType::ML_DSA_65, identity_index, 9),
            ),
        ]);

        let decisions = breadcrumb_decisions(
            &identity,
            identity_index,
            wallet_id,
            Network::Testnet,
            &seed_candidates(&identity, identity_index),
        );
        let by_id = by_id(&decisions);
        for key_id in 0..5 {
            assert_eq!(
                by_id[&key_id].breadcrumb,
                Some((wallet_id, identity_index, key_id)),
                "key {key_id}"
            );
        }
        assert_eq!(by_id[&5].breadcrumb, None, "another slot's key");
    }

    /// The keys the wallet derives in the hardened tree that sign nothing or
    /// sign with two halves (ML-KEM, the ML-DSA-65 + P-384 composite), and the
    /// ECDSA_P384 key it derives in the P-384 tree, earn their breadcrumb once
    /// derived at their slot and compared, like a signing key; one of those
    /// types at a slot whose key is another stays watch-only.
    #[test]
    fn should_breadcrumb_ml_kem_p384_and_composite_keys_the_wallet_derives_at_their_slot() {
        let wallet_id = [0xAB; 32];
        let identity_index = 1u32;
        let key_of = |id: KeyID, purpose: Purpose, key_type: KeyType, slot: u32| {
            IdentityPublicKey::V0(IdentityPublicKeyV0 {
                id,
                purpose,
                security_level: SecurityLevel::MEDIUM,
                contract_bounds: None,
                key_type,
                read_only: false,
                data: derived_key_data(key_type, identity_index, slot).into(),
                disabled_at: None,
            })
        };
        let identity = identity_with_keys(vec![
            key_of(0, Purpose::ENCRYPTION, KeyType::ML_KEM_768, 0),
            key_of(1, Purpose::DECRYPTION, KeyType::ML_KEM_1024, 1),
            key_of(2, Purpose::AUTHENTICATION, KeyType::ECDSA_P384, 2),
            key_of(3, Purpose::TRANSFER, KeyType::ML_DSA_65_ECDSA_P384, 3),
            // The ECDSA_P384 key of another slot under key id 4.
            key_of(4, Purpose::AUTHENTICATION, KeyType::ECDSA_P384, 9),
        ]);

        let decisions = breadcrumb_decisions(
            &identity,
            identity_index,
            wallet_id,
            Network::Testnet,
            &seed_candidates(&identity, identity_index),
        );
        let by_id = by_id(&decisions);
        for key_id in 0..4 {
            assert_eq!(
                by_id[&key_id].breadcrumb,
                Some((wallet_id, identity_index, key_id)),
                "key {key_id}"
            );
        }
        assert_eq!(by_id[&4].breadcrumb, None, "another slot's key");
    }

    /// A BLS key takes no breadcrumb whatever its data: the wallet derives no
    /// BLS key, so no candidate is made for it, not even the ECDSA scalar of
    /// its slot.
    #[test]
    fn should_leave_a_bls_key_watch_only() {
        let wallet_id = [0xAB; 32];
        let identity = identity_with_keys(vec![auth_key(
            0,
            KeyType::BLS12_381,
            derived_key_data(KeyType::ECDSA_SECP256K1, 0, 0),
        )]);
        let candidates = seed_candidates(&identity, 0);
        assert!(candidates.is_empty());
        let decisions =
            breadcrumb_decisions(&identity, 0, wallet_id, Network::Testnet, &candidates);
        assert_eq!(decisions[0].breadcrumb, None);
    }

    /// A published key whose bytes do NOT match the candidate at its `key_id`
    /// (a foreign / non-wallet key) stays watch-only — verify-before-emit
    /// never hands a wrong breadcrumb that would store an unauthorized key.
    #[test]
    fn breadcrumb_decisions_leaves_non_reproducible_key_watch_only() {
        let wallet_id = [0xAB; 32];
        // A foreign pubkey for key_id 1 (derived at an unrelated slot) — the
        // seed candidate at (0, 1) won't reproduce it.
        let identity = identity_with_keys(vec![
            auth_key(
                0,
                KeyType::ECDSA_SECP256K1,
                derived_key_data(KeyType::ECDSA_SECP256K1, 0, 0),
            ),
            auth_key(
                1,
                KeyType::ECDSA_SECP256K1,
                derived_key_data(KeyType::ECDSA_SECP256K1, 9, 9),
            ),
        ]);
        let decisions = breadcrumb_decisions(
            &identity,
            0,
            wallet_id,
            Network::Testnet,
            &seed_candidates(&identity, 0),
        );
        let by_id = by_id(&decisions);
        assert_eq!(
            by_id[&0].breadcrumb,
            Some((wallet_id, 0, 0)),
            "reproducible key breadcrumbed"
        );
        assert_eq!(by_id[&1].breadcrumb, None, "foreign key left watch-only");
    }

    /// An on-chain key typed `ECDSA_HASH160` (data = the 20-byte hash of
    /// the pubkey) is matched by its hash: the candidate is the data the
    /// wallet derives for a key of that type. (Uncompressed 65-byte ECDSA
    /// keys are deliberately NOT tested: the wallet only ever derives the
    /// compressed pubkey form, so an uncompressed externally-registered key
    /// is simply not wallet-derivable and stays watch-only by graceful
    /// non-match — not because the protocol forbids such keys.)
    #[test]
    fn breadcrumb_decisions_matches_hash160_key() {
        use dpp::util::hash::ripemd160_sha256;

        let wallet_id = [0xAB; 32];
        let hash = ripemd160_sha256(&derived_key_data(KeyType::ECDSA_SECP256K1, 0, 0)).to_vec();
        let identity = identity_with_keys(vec![auth_key(0, KeyType::ECDSA_HASH160, hash)]);

        let decisions = breadcrumb_decisions(
            &identity,
            0,
            wallet_id,
            Network::Testnet,
            &seed_candidates(&identity, 0),
        );
        assert_eq!(
            decisions[0].breadcrumb,
            Some((wallet_id, 0, 0)),
            "HASH160 key must verify by hash"
        );
    }

    /// The ownership decision made from the derived PUBLIC key data is the
    /// one `validate_private_key_bytes` makes from the private key, for a
    /// matching `ECDSA_SECP256K1` key, a matching `ECDSA_HASH160` key, a
    /// matching post-quantum key and a foreign (non-reproducible) key. This
    /// pins the equivalence that lets discovery verify ownership by comparing
    /// key data.
    #[test]
    fn pubkey_verify_matches_scalar_verify_for_every_key() {
        use dpp::identity::identity_public_key::methods::hash::IdentityPublicKeyHashMethodsV0;
        use dpp::util::hash::ripemd160_sha256;

        let network = Network::Testnet;
        let identity_index = 0u32;

        // (on-chain key, expected). The key at id 3 is the key of the unrelated
        // slot (9, 9), standing in for a FOREIGN key the wallet can't own.
        let cases: Vec<(IdentityPublicKey, bool)> = vec![
            (
                auth_key(
                    0,
                    KeyType::ECDSA_SECP256K1,
                    derived_key_data(KeyType::ECDSA_SECP256K1, 0, 0),
                ),
                true,
            ),
            (
                auth_key(
                    1,
                    KeyType::ECDSA_HASH160,
                    ripemd160_sha256(&derived_key_data(KeyType::ECDSA_SECP256K1, 0, 1)).to_vec(),
                ),
                true,
            ),
            (
                auth_key(
                    2,
                    KeyType::ML_DSA_65,
                    derived_key_data(KeyType::ML_DSA_65, 0, 2),
                ),
                true,
            ),
            (
                auth_key(
                    3,
                    KeyType::ECDSA_SECP256K1,
                    derived_key_data(KeyType::ECDSA_SECP256K1, 9, 9),
                ),
                false,
            ),
        ];

        for (on_chain_key, expected) in &cases {
            let candidate = derive_identity_key_from_seed(
                &test_seed(),
                network,
                on_chain_key.key_type(),
                identity_index,
                on_chain_key.id(),
            )
            .expect("derive candidate");

            let scalar_decision = on_chain_key
                .validate_private_key_slice(&candidate.private_key, network)
                .unwrap_or(false);
            let pubkey_decision =
                candidate.public_key_data.as_slice() == on_chain_key.data().as_slice();

            assert_eq!(
                scalar_decision,
                pubkey_decision,
                "pubkey-verify diverged from scalar-verify for key {}",
                on_chain_key.id()
            );
            assert_eq!(
                pubkey_decision,
                *expected,
                "unexpected ownership decision for key {}",
                on_chain_key.id()
            );
        }
    }

    fn probe_failure() -> dash_sdk::Error {
        dash_sdk::Error::Generic("dapi unreachable".to_string())
    }

    /// Drive a whole scan through the same `ScanTally` production uses, one
    /// probe outcome per element, stopping at the gap limit exactly as
    /// `discover_inner`'s loop does. `Some(())` is a sighting, `None` a
    /// confirmed miss, `Err` an unanswered probe.
    fn run_scan(
        gap_limit: u32,
        outcomes: impl IntoIterator<Item = Result<Option<()>, ()>>,
    ) -> ScanTally {
        let mut tally = ScanTally::default();
        // Index-carrying like the production loop, which probes from
        // `start_index` upward — the harness scans from 0, so the element
        // position IS the index.
        for (index, outcome) in outcomes.into_iter().enumerate() {
            if !tally.should_continue(gap_limit) {
                break;
            }
            let index = index as u32;
            match outcome {
                Ok(Some(())) => tally.record_sighting(),
                Ok(None) => tally.record_miss(),
                Err(()) => tally.record_failure(index, probe_failure()),
            }
        }
        tally
    }

    /// The regression this whole distinction exists for: a scan that found
    /// nothing because it could not reach Platform must not be reported as a
    /// scan that found nothing because there is nothing.
    #[test]
    fn scan_that_never_reached_platform_is_not_trustworthy() {
        let tally = run_scan(5, [Err(()), Err(()), Err(()), Err(()), Err(())]);
        assert_eq!(tally.failed_probes, 5);
        assert_eq!(tally.identities_seen, 0);
        assert!(!tally.is_trustworthy());
    }

    /// The missed-identity shape: an identity at index 0, no answer at index
    /// 1. The scan is trustworthy — its findings are real — and it is NOT
    /// complete, and those are different questions. Reporting only the first
    /// lets an identity at the unanswered index stay hidden for the life of an
    /// installation.
    #[test]
    fn a_scan_that_found_something_despite_a_failed_probe_is_trustworthy_but_incomplete() {
        let tally = run_scan(5, [Ok(Some(())), Err(()), Ok(None), Ok(None), Ok(None)]);

        assert!(
            tally.is_trustworthy(),
            "the identity it found is real and must not be discarded"
        );
        let verdict = tally.verdict(0, 5);
        assert!(
            !verdict.complete,
            "an unanswered index means the identity set is not settled"
        );
        assert_eq!(
            verdict.failed_indices,
            vec![1],
            "the verdict names which index went unanswered"
        );
        assert_eq!(verdict.probed_through, 5);
    }

    /// A scan that answered everything is the only one that may let a later
    /// launch skip discovery.
    #[test]
    fn a_fully_answered_scan_produces_a_complete_verdict() {
        let tally = run_scan(
            5,
            [
                Ok(Some(())),
                Ok(None),
                Ok(None),
                Ok(None),
                Ok(None),
                Ok(None),
            ],
        );

        let verdict = tally.verdict(0, 6);
        assert!(verdict.complete);
        assert!(verdict.failed_indices.is_empty());
    }

    /// Every probe unanswered: the verdict records all of them, so a rescan
    /// knows the whole range is open.
    #[test]
    fn a_scan_that_reached_nobody_records_every_failed_index() {
        let tally = run_scan(3, [Err(()), Err(()), Err(())]);

        let verdict = tally.verdict(0, 3);
        assert!(!verdict.complete);
        assert_eq!(verdict.failed_indices, vec![0, 1, 2]);
    }

    /// The genuinely-empty wallet: every probe answered, all of them "none".
    #[test]
    fn scan_with_every_probe_answered_empty_is_trustworthy() {
        let tally = run_scan(5, [Ok(None), Ok(None), Ok(None), Ok(None), Ok(None)]);
        assert_eq!(tally.failed_probes, 0);
        assert!(tally.is_trustworthy());
    }

    /// Discovered identities are already persisted, so a partial failure does
    /// not discard them — it only means a later scan may find more.
    #[test]
    fn scan_that_found_something_is_trustworthy_despite_failures() {
        let tally = run_scan(
            5,
            [Ok(Some(())), Err(()), Ok(None), Err(()), Ok(None), Ok(None)],
        );
        assert_eq!(tally.identities_seen, 1);
        assert_eq!(tally.failed_probes, 2);
        assert!(tally.is_trustworthy());
    }

    /// A rescan re-confirms identities the manager already holds, which never
    /// reach the returned `discovered` list. Judging by that list called a
    /// scan that plainly reached Platform "incomplete" as soon as a later
    /// index failed — turning the app's "Find identities" command into an
    /// error for a wallet whose identity was found successfully.
    ///
    /// `discovered` stays empty for the whole scan here, which is exactly the
    /// value the fixed wiring must NOT be judging by.
    #[test]
    fn rescan_of_a_known_identity_is_trustworthy_despite_a_later_failure() {
        let tally = run_scan(
            5,
            [Ok(Some(())), Err(()), Err(()), Err(()), Err(()), Err(())],
        );
        assert_eq!(tally.identities_seen, 1, "the known identity was seen");
        assert!(tally.failed_probes > 0);
        assert!(tally.is_trustworthy());
    }

    /// A sighting resets the gap, so an identity past a run of empties is
    /// still reachable — and the scan does not stop early.
    #[test]
    fn a_sighting_resets_the_consecutive_miss_run() {
        let tally = run_scan(3, [Ok(None), Ok(None), Ok(Some(())), Ok(None), Ok(None)]);
        assert_eq!(tally.identities_seen, 1);
        assert_eq!(tally.consecutive_misses, 2);
        assert!(tally.should_continue(3));
    }

    /// An unanswered probe still has to stop the scan, or an offline device
    /// would walk indices forever.
    #[test]
    fn unanswered_probes_still_terminate_the_scan() {
        let tally = run_scan(3, [Err(()), Err(()), Err(()), Err(()), Err(())]);
        assert!(!tally.should_continue(3));
        assert_eq!(
            tally.failed_probes, 3,
            "stopped at the gap limit, not after 5"
        );
    }

    /// The failure reaches the caller typed, not flattened to a string.
    #[test]
    fn incomplete_error_carries_the_probe_failure_as_its_source() {
        use std::error::Error as _;

        let tally = run_scan(2, [Err(()), Err(())]);
        let error = tally.into_incomplete_error(0, 2);
        match &error {
            PlatformWalletError::IdentityDiscoveryIncomplete {
                start_index,
                probed,
                failed_probes,
                source,
            } => {
                assert_eq!(*start_index, 0);
                assert_eq!(*probed, 2);
                assert_eq!(*failed_probes, 2);
                assert!(matches!(**source, dash_sdk::Error::Generic(_)));
            }
            other => panic!("expected IdentityDiscoveryIncomplete, got {other:?}"),
        }
        assert!(error.source().is_some(), "source must survive for callers");
        assert!(error.to_string().contains("dapi unreachable"));
    }

    // -----------------------------------------------------------------------
    // Local faults: the scan aborted by something on THIS device rather than
    // by an unanswered probe.
    // -----------------------------------------------------------------------

    /// A scan abandoned part-way through must never be published as complete.
    ///
    /// This is the trap in the fix: a local fault records no failed *probe*,
    /// so a verdict built from the probe bookkeeping alone sees an empty
    /// failed-index list and calls the abandoned walk clean. That is worse
    /// than the missing verdict it replaces — a complete verdict actively
    /// re-arms the warm-launch shortcut over an index space nobody finished.
    #[test]
    fn a_locally_aborted_scan_is_never_complete() {
        let mut tally = run_scan(5, [Ok(Some(())), Ok(None)]);
        // Fault on the index the walk stopped at, exactly as `discover_inner`
        // records it.
        tally.record_local_fault(2);

        let verdict = tally.verdict(0, 3);
        assert!(
            !verdict.complete,
            "a scan that stopped early cannot claim it answered everything"
        );
        assert_eq!(
            verdict.failed_indices,
            vec![2],
            "the verdict names the index the walk died on"
        );
        assert_eq!(verdict.probed_through, 3);
    }

    /// The two kinds of gap are merged, ascending, for the reader: to a later
    /// launch an unanswered probe and an abandoned index are the same fact.
    #[test]
    fn an_abort_is_merged_with_the_unanswered_probes() {
        let mut tally = run_scan(5, [Ok(Some(())), Err(()), Ok(None)]);
        tally.record_local_fault(3);

        let verdict = tally.verdict(0, 4);
        assert!(!verdict.complete);
        assert_eq!(verdict.failed_indices, vec![1, 3]);
        assert_eq!(
            tally.failed_probes, 1,
            "a device-side fault is not a probe Platform failed to answer"
        );
    }

    /// A local fault at an index that ALSO went unanswered is recorded once.
    #[test]
    fn an_abort_at_an_already_unanswered_index_is_not_duplicated() {
        let mut tally = run_scan(5, [Err(())]);
        tally.record_local_fault(0);

        assert_eq!(tally.verdict(0, 1).failed_indices, vec![0]);
    }

    /// End to end, with a real local fault injected mid-scan: a stale
    /// **complete** verdict must not survive it.
    ///
    /// The fault is genuine rather than mocked — `discover()` derives each
    /// probe hash from resident key material, and this wallet is
    /// external-signable (its seed lives outside the manager), so the derive
    /// fails on the first index. That is one of the `?` early returns above
    /// `publish_scan_verdict`; if any of them returned without publishing
    /// anything at all, the previous verdict would stand, and a verdict that
    /// says "complete" is exactly what keeps the warm-launch shortcut armed.
    /// The wallet would then trust an index space this scan abandoned — the
    /// missed-identity shape reached from the local-fault side.
    #[tokio::test]
    async fn a_local_fault_mid_scan_replaces_a_stale_complete_verdict() {
        use crate::changeset::IdentityScanStateEntry;
        let (manager, wallet_id) = crate::test_support::test_platform_wallet_manager().await;
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");

        assert!(
            !wallet.state().await.wallet().has_seed(),
            "precondition: the resident derive must be the thing that faults"
        );

        // The state the defect preserves: a wallet whose last scan answered
        // everything, so the next launch takes the shortcut.
        {
            let mut wm = manager.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("wallet info");
            info.identity_manager
                .record_identity_scan(wallet_id, IdentityScanStateEntry::completed(0, 9));
        }
        {
            let wm = manager.wallet_manager.read().await;
            assert!(
                !wm.get_wallet_info(&wallet_id)
                    .expect("wallet info")
                    .identity_manager
                    .identity_scan_is_incomplete(&wallet_id),
                "precondition: the warm shortcut is armed"
            );
        }

        let err = wallet
            .identity()
            .discover(IdentityDiscoveryOptions {
                start_index: Some(0),
                gap_limit: 5,
            })
            .await
            .expect_err("the resident derive cannot work for a seedless wallet");
        assert!(
            !matches!(err, PlatformWalletError::IdentityDiscoveryIncomplete { .. }),
            "precondition: this must be a LOCAL fault, not an unanswered probe: {err:?}"
        );

        let wm = manager.wallet_manager.read().await;
        let info = wm.get_wallet_info(&wallet_id).expect("wallet info");
        let verdict = info
            .identity_manager
            .identity_scan_state(&wallet_id)
            .expect("a verdict must have been published on the fault path");
        assert!(
            !verdict.complete,
            "the stale complete verdict must not have survived an abandoned scan"
        );
        assert_eq!(
            verdict.failed_indices,
            vec![0],
            "the index the walk died on is on record as unanswered"
        );
        assert!(
            info.identity_manager
                .identity_scan_is_incomplete(&wallet_id),
            "the next launch must re-scan instead of taking the warm shortcut"
        );
    }

    /// The enrichment deadline bounds the DPNS tail and nothing else.
    ///
    /// This is the guard for the split itself. The defect it exists to remove
    /// is a scan whose identity probes all answered being reported as
    /// abandoned because its enrichment ran past the caller's budget — so the
    /// one way this fix could go wrong is the deadline reaching the scan. A
    /// scan run with an already-spent enrichment deadline must still walk its
    /// window and still leave its own verdict on record; if it ever stops
    /// short, the caller sees a cancelled call and overwrites that verdict
    /// with an abandoned-scan one, which is where the sticky `unlocated_gap`
    /// and the per-launch from-zero rescan come from.
    #[tokio::test]
    async fn a_spent_enrichment_deadline_does_not_cut_the_scan() {
        let (manager, wallet_id) = crate::test_support::test_platform_wallet_manager().await;
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");

        // Already in the past, so every enrichment iteration would stop on its
        // first check. The scan must be untouched by it.
        let spent = std::time::Instant::now() - std::time::Duration::from_secs(1);

        // The result itself is the mock's business — what matters is what the
        // scan recorded on its way through.
        let _ = wallet
            .identity()
            .discover_until(
                IdentityDiscoveryOptions {
                    start_index: Some(0),
                    gap_limit: 2,
                },
                Some(spent),
            )
            .await;

        let wm = manager.wallet_manager.read().await;
        let verdict = wm
            .get_wallet_info(&wallet_id)
            .expect("wallet info")
            .identity_manager
            .identity_scan_state(&wallet_id)
            .expect("the scan published a verdict despite the spent enrichment deadline")
            .clone();
        assert_eq!(
            verdict.probed_from, 0,
            "the scan started where it was told to, not where the deadline was"
        );
        assert!(
            verdict.probed_through > 0,
            "the scan walked its window; only the enrichment tail is bounded"
        );
    }

    /// A wallet restored from its seed discovers the identity registered at protocol
    /// version 16, with the four ML_DSA_65 keys a wallet registers there, and the one
    /// registered before it with a secp256k1 MASTER key. Every post-quantum key gets the
    /// breadcrumb the wallet signs with, and the scan is complete: it stopped on indices
    /// every lookup answered as empty. Before, an index was looked up by a secp256k1 key
    /// alone, and the post-quantum identity's index was reported empty.
    #[tokio::test]
    async fn should_discover_identities_registered_with_post_quantum_and_secp256k1_master_keys() {
        const SEED: [u8; 64] = [7; 64];
        let network = Network::Testnet;
        let post_quantum = post_quantum_identity(&SEED, network, 0, 0x65);
        let bip32 = bip32_identity(&SEED, network, 1, 0x01);
        let mut sdk = dash_sdk::SdkBuilder::new_mock().build().unwrap();
        expect_index_lookups(
            &mut sdk,
            &SEED,
            network,
            0,
            &[(KeyType::ML_DSA_65, post_quantum.clone())],
        )
        .await;
        expect_index_lookups(
            &mut sdk,
            &SEED,
            network,
            1,
            &[(KeyType::ECDSA_SECP256K1, bip32.clone())],
        )
        .await;
        for empty_index in [2, 3] {
            expect_index_lookups(&mut sdk, &SEED, network, empty_index, &[]).await;
        }
        let (wallet, store) = restored_wallet(sdk, &SEED, network).await;
        let wallet_id = wallet.wallet_id();

        let discovered = wallet
            .identity()
            .discover_from_seed(
                IdentityDiscoveryOptions {
                    start_index: None,
                    gap_limit: 2,
                },
                &SEED,
            )
            .await
            .expect("every lookup was answered");
        assert_eq!(
            discovered
                .iter()
                .map(|identity| identity.id())
                .collect::<Vec<_>>(),
            vec![post_quantum.id(), bip32.id()]
        );

        let wm = wallet.identity().wallet_manager.read().await;
        let manager = &wm.get_wallet_info(&wallet_id).unwrap().identity_manager;
        assert_eq!(
            manager.identity_id_at_index(&wallet_id, 0),
            Some(post_quantum.id())
        );
        assert_eq!(
            manager.identity_id_at_index(&wallet_id, 1),
            Some(bip32.id())
        );
        let verdict = manager.identity_scan_state(&wallet_id).expect("a verdict");
        assert!(verdict.complete, "{verdict:?}");
        assert_eq!((verdict.probed_from, verdict.probed_through), (0, 4));
        drop(wm);

        let stored = store.take();
        let upserts: BTreeMap<_, _> = stored
            .iter()
            .filter_map(|changeset| changeset.identity_keys.as_ref())
            .flat_map(|keys| keys.upserts.iter())
            .collect();
        for key_id in 0..4 {
            let row = upserts[&(post_quantum.id(), key_id)];
            assert_eq!(row.public_key.key_type(), KeyType::ML_DSA_65);
            assert_eq!(
                row.derivation_indices,
                Some(IdentityKeyDerivationIndices {
                    identity_index: 0,
                    key_index: key_id,
                }),
                "key {key_id} carries its breadcrumb"
            );
        }
        assert_eq!(
            upserts[&(bip32.id(), 0)].derivation_indices,
            Some(IdentityKeyDerivationIndices {
                identity_index: 1,
                key_index: 0,
            })
        );
    }

    /// An index counts as empty only when every lookup found no identity. With the
    /// secp256k1 lookup answered "no identity" and the post-quantum ones unanswered, the
    /// index is recorded as unanswered, the scan is not complete, and it does not report
    /// "this seed owns no identity".
    #[tokio::test]
    async fn should_not_count_an_index_as_empty_while_a_lookup_went_unanswered() {
        const SEED: [u8; 64] = [7; 64];
        let network = Network::Testnet;
        let mut sdk = dash_sdk::SdkBuilder::new_mock().build().unwrap();
        expect_one_index_lookup(&mut sdk, &SEED, network, 0, KeyType::ECDSA_SECP256K1, None).await;
        let (wallet, _) = restored_wallet(sdk, &SEED, network).await;
        let wallet_id = wallet.wallet_id();

        let result = wallet
            .identity()
            .discover_from_seed(
                IdentityDiscoveryOptions {
                    start_index: Some(0),
                    gap_limit: 1,
                },
                &SEED,
            )
            .await;
        assert!(
            matches!(
                result,
                Err(PlatformWalletError::IdentityDiscoveryIncomplete {
                    failed_probes: 1,
                    ..
                })
            ),
            "{result:?}"
        );
        let wm = wallet.identity().wallet_manager.read().await;
        let verdict = wm
            .get_wallet_info(&wallet_id)
            .unwrap()
            .identity_manager
            .identity_scan_state(&wallet_id)
            .expect("a verdict")
            .clone();
        assert!(!verdict.complete);
        assert_eq!(verdict.failed_indices, vec![0]);
    }

    /// A rescan from index 0 finds two identities at an index the wallet holds: it keeps
    /// the one it holds and does not add the other, which would replace it.
    #[tokio::test]
    async fn should_keep_the_identity_held_at_an_index_on_a_rescan() {
        const SEED: [u8; 64] = [7; 64];
        let network = Network::Testnet;
        let post_quantum = post_quantum_identity(&SEED, network, 0, 0x65);
        let bip32 = bip32_identity(&SEED, network, 0, 0x01);
        let mut sdk = dash_sdk::SdkBuilder::new_mock().build().unwrap();
        expect_index_lookups(
            &mut sdk,
            &SEED,
            network,
            0,
            &[
                (KeyType::ML_DSA_65, post_quantum.clone()),
                (KeyType::ECDSA_SECP256K1, bip32.clone()),
            ],
        )
        .await;
        expect_index_lookups(&mut sdk, &SEED, network, 1, &[]).await;
        let (wallet, _) = restored_wallet(sdk, &SEED, network).await;
        let wallet_id = wallet.wallet_id();
        {
            let mut wm = wallet.identity().wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
            info.identity_manager
                .add_identity_unstored(bip32.clone(), 0, wallet_id)
                .unwrap();
        }

        let discovered = wallet
            .identity()
            .discover_from_seed(
                IdentityDiscoveryOptions {
                    start_index: Some(0),
                    gap_limit: 1,
                },
                &SEED,
            )
            .await
            .expect("every lookup was answered");
        assert!(discovered.is_empty(), "no identity is new: {discovered:?}");

        let wm = wallet.identity().wallet_manager.read().await;
        let manager = &wm.get_wallet_info(&wallet_id).unwrap().identity_manager;
        assert_eq!(
            manager.identity_id_at_index(&wallet_id, 0),
            Some(bip32.id())
        );
        assert!(manager.identity(&post_quantum.id()).is_none());
        assert!(
            manager
                .identity_scan_state(&wallet_id)
                .expect("a verdict")
                .complete
        );
    }

    /// A failed lookup does not decide which identity a free index takes. With the lookup
    /// by the `ML_DSA_65` MASTER key unanswered, the secp256k1 identity found at the index is
    /// not taken: the index is recorded as unanswered, the scan is incomplete, and the scan
    /// goes on past it, since the index is a used one. The scan holds nothing to report, so
    /// it ends as incomplete, which a caller (startup among them) retries: an empty result
    /// would read as "this seed owns no identity". A later scan that gets every answer takes
    /// the `ML_DSA_65` identity. Had the first scan taken the secp256k1 one, the wallet would
    /// have kept it.
    #[tokio::test]
    async fn should_not_take_an_identity_while_an_earlier_lookup_went_unanswered() {
        const SEED: [u8; 64] = [7; 64];
        let network = Network::Testnet;
        let post_quantum = post_quantum_identity(&SEED, network, 0, 0x65);
        let bip32 = bip32_identity(&SEED, network, 0, 0x01);
        let mut sdk = dash_sdk::SdkBuilder::new_mock().build().unwrap();
        expect_one_index_lookup(
            &mut sdk,
            &SEED,
            network,
            0,
            KeyType::ECDSA_SECP256K1,
            Some(bip32.clone()),
        )
        .await;
        expect_index_lookups(&mut sdk, &SEED, network, 1, &[]).await;
        let (wallet, _) = restored_wallet(sdk, &SEED, network).await;
        let wallet_id = wallet.wallet_id();
        let opts = IdentityDiscoveryOptions {
            start_index: Some(0),
            gap_limit: 1,
        };

        let unsettled = wallet.identity().discover_from_seed(opts, &SEED).await;
        assert!(
            matches!(
                unsettled,
                Err(PlatformWalletError::IdentityDiscoveryIncomplete {
                    failed_probes: 1,
                    ..
                })
            ),
            "{unsettled:?}"
        );
        {
            let wm = wallet.identity().wallet_manager.read().await;
            let manager = &wm.get_wallet_info(&wallet_id).unwrap().identity_manager;
            assert_eq!(manager.identity_id_at_index(&wallet_id, 0), None);
            let verdict = manager.identity_scan_state(&wallet_id).expect("a verdict");
            assert!(!verdict.complete);
            assert_eq!(verdict.failed_indices, vec![0]);
            assert_eq!(
                verdict.probed_through, 2,
                "the scan went on past the used index"
            );
        }

        // The lookup answers now (the ones asked after it still do not, which settles
        // nothing less).
        let mut sdk = (*wallet.identity().sdk).clone();
        expect_one_index_lookup(
            &mut sdk,
            &SEED,
            network,
            0,
            KeyType::ML_DSA_65,
            Some(post_quantum.clone()),
        )
        .await;
        let discovered = wallet
            .identity()
            .discover_from_seed(opts, &SEED)
            .await
            .expect("the lookup that decides the index was answered");
        assert_eq!(
            discovered
                .iter()
                .map(|identity| identity.id())
                .collect::<Vec<_>>(),
            vec![post_quantum.id()]
        );
    }

    /// A scan through a handle whose wallet was removed and re-created under the same id
    /// writes nothing to the replacement: no identity, and no scan verdict, in memory or in
    /// the store. A verdict published by a scan that outlived its wallet is dropped too.
    #[tokio::test]
    async fn should_not_write_a_scan_into_a_wallet_recreated_under_the_same_id() {
        use crate::events::{EventHandler, PlatformEventHandler};
        use crate::wallet::identity::network::signing_key::tests::CapturingStore;
        use crate::PlatformWalletManager;
        use key_wallet::wallet::initialization::WalletAccountCreationOptions;
        use std::sync::Arc;

        struct Events;
        impl EventHandler for Events {}
        impl PlatformEventHandler for Events {}

        const SEED: [u8; 64] = [7; 64];
        let network = Network::Testnet;
        let on_chain = post_quantum_identity(&SEED, network, 0, 0x65);
        let mut sdk = dash_sdk::SdkBuilder::new_mock().build().unwrap();
        expect_index_lookups(
            &mut sdk,
            &SEED,
            network,
            0,
            &[(KeyType::ML_DSA_65, on_chain.clone())],
        )
        .await;
        expect_index_lookups(&mut sdk, &SEED, network, 1, &[]).await;
        let store = Arc::new(CapturingStore::default());
        let manager = PlatformWalletManager::new(Arc::new(sdk), store.clone(), Arc::new(Events));
        let create = || {
            manager.create_wallet_from_seed_bytes(
                network,
                &SEED,
                WalletAccountCreationOptions::Default,
                Some(0),
            )
        };
        let stale = create().await.unwrap().identity().clone();
        let wallet_id = stale.wallet_id;
        manager.remove_wallet(&wallet_id).await.unwrap();
        let replacement = create().await.unwrap();
        assert_eq!(replacement.wallet_id(), wallet_id);
        store.take();

        let result = stale
            .discover_from_seed(
                IdentityDiscoveryOptions {
                    start_index: Some(0),
                    gap_limit: 1,
                },
                &SEED,
            )
            .await;
        assert!(
            matches!(result, Err(PlatformWalletError::WalletNotFound(_))),
            "a stale handle's scan is refused: {result:?}"
        );

        // A scan that finished its lookups before the wallet was replaced publishes
        // nothing either.
        let published = stale
            .publish_scan_verdict(
                wallet_id,
                crate::changeset::IdentityScanStateEntry::completed(0, 1),
            )
            .await;
        assert!(!published);

        let wm = replacement.identity().wallet_manager.read().await;
        let identities = &wm.get_wallet_info(&wallet_id).unwrap().identity_manager;
        assert!(identities.identity(&on_chain.id()).is_none());
        assert!(identities.identity_scan_state(&wallet_id).is_none());
        assert!(
            store.take().iter().all(|changeset| {
                changeset.identity_scan_state.is_none()
                    && changeset.identities.is_none()
                    && changeset.identity_keys.is_none()
            }),
            "nothing of the removed wallet's scan reached the store"
        );
    }
}
