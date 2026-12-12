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
/// An `ECDSA_SECP256K1` key is matched by its point, so a key another tool
/// registered uncompressed (65 bytes) at a point the wallet derives is the
/// wallet's, as the signer and the resolver's binding accept it.
/// A key that is NOT reproducible from this wallet's seed stays watch-only: a
/// foreign key or a BLS key (the wallet derives none).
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
    /// are others. An identity found is taken whether or not the other
    /// lookups of its index were answered.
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
            self.core.wallet_id,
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
            let wm = self.core.wallet_manager.read().await;
            let (wallet, info) = self.current_wallet_and_info(&wm).ok_or_else(|| {
                PlatformWalletError::WalletNotFound(hex::encode(self.core.wallet_id))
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
                            let wm = self.core.wallet_manager.read().await;
                            let (wallet, _) =
                                self.current_wallet_and_info(&wm).ok_or_else(|| {
                                    PlatformWalletError::WalletNotFound(hex::encode(
                                        self.core.wallet_id,
                                    ))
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
                let lookup = look_up_identity_index(&self.core.sdk, &hashes).await;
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
                    // The index holds an identity, so it is answered whatever
                    // the other lookups said: an identity Platform proved is
                    // not held back over a lookup that failed. Which one the
                    // wallet holds there is decided against the one it holds
                    // already.
                    let holder = {
                        let wm = self.core.wallet_manager.read().await;
                        self.current_wallet_info(&wm)?
                            .identity_manager
                            .identity_id_at_index(&wallet_id, identity_index)
                    };
                    let (for_index, left_out) = identity_for_index(lookup.found, holder);
                    warn_of_identities_left_out(&wallet_id, identity_index, &left_out);

                    let found = match for_index {
                        IdentityForIndex::Taken(found) => Some(*found),
                        // The wallet's own identity was not found; no other
                        // one replaces it, and the index is still a used one.
                        IdentityForIndex::HolderNotFound => None,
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
                        let mut wm_guard = self.core.wallet_manager.write().await;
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

        // Record what this scan could and could not answer, before the verdict
        // on whether its *result* is usable. The two are independent: a scan
        // that found an identity despite an unanswered probe returns `Ok` and
        // is still not a scan anybody may build a "nothing left to find"
        // conclusion on. Published on every ending — an unreachable Platform is
        // the strongest possible reason to scan again, and so is a scan that
        // was cut short by a fault on this device.
        let published = self
            .publish_scan_verdict(tally.verdict(start_index, probed_through))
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
                    let mut wm_guard = self.core.wallet_manager.write().await;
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
                    // The success branch writes through the generation check;
                    // this one wrote nothing and met none. The fetch ran
                    // without the lock, so the identities returned are this
                    // handle's wallet's only while it is still the one the
                    // manager holds.
                    self.ensure_current_generation().await?;
                }
            }
        }

        // No standalone scan watermark to advance — resume position is
        // derived next call from `IdentityManager::highest_registration_index`,
        // which the inserted identities above already bumped.
        let _ = cached_start_index;
        let _ = identity_index;

        // Nothing is awaited between the last username fetch and this return.
        // A scan that found no new identity has no fetch at all, so it returns
        // straight after publishing its verdict: a caller's deadline (the
        // startup sequence's) cannot cut it off in between and record the scan
        // as abandoned over the verdict it just published.
        Ok(discovered)
    }

    /// Record and persist what a gap-limit scan managed to probe, for the
    /// wallet the scan ran for: the verdict a scan publishes for itself, and
    /// the one startup publishes for a scan it cut off. One writer, so both
    /// follow the same rule. Returns whether that wallet is still the one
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
    pub(crate) async fn publish_scan_verdict(
        &self,
        verdict: crate::changeset::IdentityScanStateEntry,
    ) -> bool {
        let wallet_id = self.core.wallet_id;
        let mut wm = self.core.wallet_manager.write().await;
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
