//! Load identities by HD index / DPNS name, refresh state.

use dpp::identity::accessors::IdentityGettersV0;

use dpp::identity::Identity;
use dpp::prelude::Identifier;

use crate::broadcaster::TransactionBroadcaster;
use crate::error::PlatformWalletError;
use crate::wallet::identity::state::managed_identity::key_storage::IdentityStatus;
use crate::BlockTime;
use dash_sdk::platform::identity_keys::{look_up_identity_index, MasterKeyHash};
use dash_sdk::platform::Fetch;

use super::master_key_lookup::{
    identity_for_index, seed_master_key_hashes, warn_of_identities_left_out, IdentityForIndex,
    ResidentMasterKeys,
};
use super::*;

/// What [`IdentityWallet::fetch_and_fold_identity`] does when storing the fold fails.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FoldStoreFailure {
    /// Log it and publish the fold anyway.
    Log,
    /// Return it and leave the cache unchanged, so a retry still includes the
    /// fold's key deltas.
    Return,
}

/// Where the MASTER key hashes a single identity index is looked up by
/// come from. The two `load_identity_by_index*` entry points
/// differ *only* in this: everything else (Platform unique-hash lookups,
/// identity folding, DPNS enrichment) is shared in
/// [`IdentityWallet::load_identity_by_index_inner`].
///
/// This mirrors the discovery scan's `KeyHashSource` (in `discovery.rs`)
/// but is kept loading-local on purpose: that enum is module-private and
/// the two-variant shape is small enough that duplicating it beats
/// widening its visibility just to share it. What each variant is looked
/// up by is shared (`master_key_lookup`).
///
/// - [`LoadKeyHashSource::ResidentWallet`] derives from the in-process
///   `Wallet` key material (the historical path). Only valid for wallets
///   that actually hold a private key in memory
///   (`WalletType::Mnemonic` / `Seed` / `ExtendedPrivKey`). One made from an
///   extended private key has no seed, so it is looked up by its secp256k1
///   MASTER key alone and finds no identity registered with a post-quantum
///   MASTER key.
/// - [`LoadKeyHashSource::Seed`] derives from the wallet's BIP39 seed,
///   which the caller resolved from the wallet's mnemonic on demand. This
///   is the path the iOS Keychain-backed `WalletType::ExternalSignable`
///   shape uses: its seed lives outside the in-process wallet manager, so
///   the resident-wallet derive would fail with
///   `External signable wallet has no private key`. The seed also gives
///   the found identity's keys of the hardened tree and the P-384 tree
///   their breadcrumbs.
enum LoadKeyHashSource<'a> {
    /// Derive the hashes from the in-memory wallet, whose key material is
    /// read under a read lock on the shared `WalletManager`.
    ResidentWallet,
    /// Derive the hashes from this BIP39 seed (pure, no lock).
    Seed(&'a [u8; 64]),
}

/// What an identity index is looked up with, once the read lock has pinned
/// the resident key material.
enum ResolvedLoadKeys<'a> {
    Resident(ResidentMasterKeys),
    Seed(&'a [u8; 64]),
}

impl ResolvedLoadKeys<'_> {
    /// The hashes `identity_index` is looked up by. Call it without the
    /// wallet manager's lock: it makes a key pair for each post-quantum
    /// MASTER key type.
    fn into_hashes(
        self,
        network: key_wallet::Network,
        identity_index: u32,
    ) -> Result<Vec<MasterKeyHash>, PlatformWalletError> {
        match self {
            Self::Resident(resident) => resident.into_hashes(network, identity_index),
            Self::Seed(seed) => seed_master_key_hashes(seed, network, identity_index),
        }
    }
}

// ---------------------------------------------------------------------------
// Identity loading & refresh
// ---------------------------------------------------------------------------

impl IdentityWallet {
    /// Load a single identity by its BIP-9 HD identity index.
    ///
    /// Derives, from the in-process wallet, the hash of the MASTER
    /// authentication key at the given `identity_index` (key_index
    /// [`MASTER_KEY_INDEX`]) in each type an identity registered there may
    /// carry (a post-quantum type the seed derives, or the secp256k1 key of
    /// DIP-9's BIP32 path of an identity registered before protocol version
    /// 16; see [`IdentityDiscoveryOptions`]) and queries Platform for an
    /// identity registered with each of those keys, all at once. If found
    /// the identity is added to the local
    /// [`IdentityManager`] with its derivation-path key storage, status
    /// set to `Active`, DPNS names queried, and wallet seed hash
    /// recorded.
    ///
    /// Returns the identity if one was found, or `None` if no identity is
    /// registered at that index: every lookup was answered and none found
    /// one. A lookup that got no answer, with no identity found by the
    /// others, is an error, not an empty index.
    ///
    /// A wallet holds one identity at an index. When identities were
    /// registered at this index with MASTER keys of different types, the
    /// one the wallet already holds there is loaded, or the first found
    /// when it holds none (`master_key_lookup::identity_for_index`). When
    /// the wallet holds an identity at this index and only another one was
    /// found, the load fails and the held identity stays as it is. An
    /// identity found is loaded whether or not the other lookups of the
    /// index were answered.
    ///
    /// This is the historical resident-wallet path: it derives from the
    /// in-memory `Wallet` key material, so it is valid only for wallets
    /// that hold a private key in process
    /// (`WalletType::Mnemonic` / `Seed` / `ExtendedPrivKey`). For the iOS
    /// Keychain-backed `WalletType::ExternalSignable` shape — whose seed
    /// lives outside the in-process wallet manager — this would fail with
    /// `External signable wallet has no private key`; use
    /// [`Self::load_identity_by_index_from_seed`] instead.
    pub async fn load_identity_by_index(
        &self,
        identity_index: u32,
    ) -> Result<Option<Identity>, PlatformWalletError> {
        self.load_identity_by_index_inner(identity_index, LoadKeyHashSource::ResidentWallet)
            .await
    }

    /// Seed variant of [`Self::load_identity_by_index`]: run the identical
    /// Platform unique-hash lookup / identity-folding / DPNS-enrichment
    /// logic, but derive the MASTER key hashes the index is looked up by,
    /// and the found keys' breadcrumb candidates, from the supplied BIP39
    /// seed instead of from the in-memory wallet.
    ///
    /// This is the path the iOS Keychain-backed
    /// `WalletType::ExternalSignable` wallets must take: their seed lives
    /// outside the in-process wallet manager, so
    /// [`Self::load_identity_by_index`]'s resident-wallet derive fails
    /// with `External signable wallet has no private key`. The caller
    /// resolves the wallet's mnemonic into `seed` on demand (see the FFI
    /// resolver path) and hands it in here; the hashes are the ones a
    /// key-resident wallet with the same seed, and the discovery scan, look
    /// the index up by (`master_key_lookup::seed_master_key_hashes`), so a
    /// load finds the same identity.
    ///
    /// `seed` is the wallet's BIP39 seed (`mnemonic.to_seed("")`), same as
    /// [`Self::discover_from_seed`].
    pub async fn load_identity_by_index_from_seed(
        &self,
        identity_index: u32,
        seed: &[u8; 64],
    ) -> Result<Option<Identity>, PlatformWalletError> {
        self.load_identity_by_index_inner(identity_index, LoadKeyHashSource::Seed(seed))
            .await
    }

    /// Shared body for [`Self::load_identity_by_index`] and
    /// [`Self::load_identity_by_index_from_seed`]. The only thing the
    /// two callers vary is `source`, which decides how the MASTER key
    /// hashes the index is looked up by are derived (in-memory wallet, vs.
    /// a resolved seed). Everything downstream — the
    /// Platform unique-hash lookups, identity folding, derivation
    /// breadcrumb, and DPNS enrichment — is identical, so it lives here
    /// once.
    async fn load_identity_by_index_inner(
        &self,
        identity_index: u32,
        source: LoadKeyHashSource<'_>,
    ) -> Result<Option<Identity>, PlatformWalletError> {
        use crate::wallet::identity::state::managed_identity::key_storage::IdentityStatus;

        let wallet_id = self.wallet_id;

        // Read what the index is looked up with from whichever source the
        // caller picked, and the identity the wallet holds at the index. The
        // read lock is only needed to read the resident key material and the
        // manager; the hashes are derived after it is released (an SLH-DSA
        // key pair takes some ten milliseconds). They are the hashes the discovery
        // scan looks the index up by, so loading and the scan visibly target
        // the same keys.
        let (keys, network, holder) = {
            let wm = self.wallet_manager.read().await;
            let (wallet, info) = self
                .current_wallet_and_info(&wm)
                .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?;
            let network = wallet.network;
            let keys = match source {
                LoadKeyHashSource::ResidentWallet => ResolvedLoadKeys::Resident(
                    ResidentMasterKeys::of(wallet, network, identity_index)?,
                ),
                LoadKeyHashSource::Seed(seed) => ResolvedLoadKeys::Seed(seed),
            };
            let holder = info
                .identity_manager
                .identity_id_at_index(&wallet_id, identity_index);
            (keys, network, holder)
        };
        let hashes = keys.into_hashes(network, identity_index)?;

        // Query Platform for an identity registered with each key hash.
        let lookup = look_up_identity_index(&self.sdk, &hashes).await;
        for (key_type, e) in &lookup.unanswered {
            tracing::warn!(
                "Failed to query identity at index {} by its {} master key: {}",
                identity_index,
                key_type,
                e
            );
        }
        if lookup.found.is_empty() {
            return match lookup.unanswered.into_iter().next() {
                // Every hash was answered and none found an identity.
                None => {
                    // "No identity here" is about this handle's wallet only
                    // while it is still the one the manager holds.
                    self.ensure_current_generation().await?;
                    Ok(None)
                }
                // A hash that went unanswered may be the one the identity
                // carries, so the index is not known to be empty.
                Some((key_type, e)) => Err(PlatformWalletError::InvalidIdentityData(format!(
                    "Failed to fetch identity at index {identity_index} by its {key_type} \
                     master key: {e}"
                ))),
            };
        }
        let (for_index, left_out) = identity_for_index(lookup.found, holder);
        warn_of_identities_left_out(&wallet_id, identity_index, &left_out);
        let found = match for_index {
            IdentityForIndex::Taken(found) => *found,
            // The wallet holds an identity at this index, and only another
            // one was found. The held one is not replaced.
            IdentityForIndex::HolderNotFound => {
                return Err(PlatformWalletError::InvalidIdentityData(format!(
                    "the identity the wallet holds at identity index {identity_index} was \
                     not found; another identity registered at this index is not loaded \
                     over it"
                )));
            }
        };
        let (mut identity, block_time) = (found.identity, BlockTime::from(found.metadata));

        let identity_id = identity.id();

        // Derive + verify a candidate for EVERY on-chain key (shared with
        // the discovery scan) so the imported identity can sign with all its
        // re-derivable keys, not just MASTER. Runs before the write lock.
        let key_decisions = self
            .derive_key_breadcrumbs(
                &identity,
                identity_index,
                network,
                match source {
                    LoadKeyHashSource::Seed(seed) => Some(seed),
                    LoadKeyHashSource::ResidentWallet => None,
                },
            )
            .await?;

        // Add the identity to the manager and enrich it — only into this
        // handle's wallet generation: the fetches above ran without the lock,
        // and a wallet re-created under its id meanwhile must not receive it.
        {
            let mut wm = self.wallet_manager.write().await;
            let info = self.current_wallet_info_mut(&mut wm)?;
            // Checked again under the write lock: a registration or a scan may
            // have put another identity at this index while this one's keys
            // were derived. This one is then not the index's, whether the
            // manager is new to it or already holds it elsewhere (an identity
            // it watches): its keys must not be stored with the breadcrumbs of
            // an index it does not hold.
            if info
                .identity_manager
                .identity_id_at_index(&wallet_id, identity_index)
                .is_some_and(|holder| holder != identity_id)
            {
                return Err(PlatformWalletError::InvalidIdentityData(format!(
                    "identity index {identity_index} came to hold another identity while \
                     this one was loaded; this one is not loaded over it"
                )));
            }
            if info.identity_manager.identity(&identity_id).is_none() {
                // Stored below, with its verified keys, as one changeset.
                info.identity_manager.add_identity_unstored(
                    identity.clone(),
                    identity_index,
                    wallet_id,
                )?;
            }

            if let Some(managed) = info.identity_manager.managed_identity_mut(&identity_id) {
                // Fold the freshly fetched on-chain state into an
                // already-known identity too — the add above only runs for
                // new ones, and without this a re-load kept serving the
                // stale key set (keys added from another device never
                // appeared, and contact requests referencing them failed
                // key-index validation). Same fold `refresh_identity`
                // does: a fetch older than the cache (a node behind the
                // block an update landed in) keeps the cache's revision, key
                // set and every disable, and the balance follows the proof's
                // block, not the revision. The keys and the folded scalar
                // snapshot reach the store together.
                managed.status = IdentityStatus::Active;
                managed.wallet_id = Some(wallet_id);
                // Breadcrumbs for every re-derivable key (was MASTER-only). A
                // failed persist would silently leave the identity watch-only
                // after restart, so surface it rather than swallow.
                managed
                    .store_fetched_identity_keys(
                        &identity,
                        key_decisions,
                        block_time,
                        &self.persister,
                    )
                    .map_err(|e| {
                        PlatformWalletError::Persistence(format!(
                            "identity keys not persisted during load: {e}"
                        ))
                    })?;
                // The cache as folded.
                identity = managed.identity.clone();
            }
        }

        // Query DPNS names for the discovered identity.
        match self.fetch_owned_dpns_names(identity_id, None).await {
            Ok((names, fetch)) => {
                let mut wm = self.wallet_manager.write().await;
                let info = self.current_wallet_info_mut(&mut wm)?;
                if let Some(managed) = info.identity_manager.managed_identity_mut(&identity_id) {
                    managed.apply_fetched_dpns_names(names, fetch, &self.persister);
                }
            }
            Err(e) => {
                tracing::warn!(
                    "Failed to fetch DPNS names for identity {}: {}",
                    identity_id,
                    e
                );
                // The success branch publishes through the generation check;
                // this one must not report a stale handle's identity as loaded.
                self.ensure_current_generation().await?;
            }
        }

        Ok(Some(identity))
    }

    /// `Ok` while this handle's wallet is still the one the manager holds
    /// under its id, else [`PlatformWalletError::WalletNotFound`].
    pub(super) async fn ensure_current_generation(&self) -> Result<(), PlatformWalletError> {
        let wm = self.wallet_manager.read().await;
        self.current_wallet_and_info(&wm)
            .map(|_| ())
            .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))
    }

    /// Refresh an identity that is already in the local manager by
    /// re-fetching it from Platform.
    ///
    /// The identity must already exist in the [`IdentityManager`]. Its
    /// on-chain state (keys, revision) is replaced with the latest version
    /// from Platform and the status is set to `Active`, key states included
    /// (Core re-enables a masternode identity's keys at revision 0); a key
    /// limit the cache holds higher stays. The
    /// balance, at any revision, is taken only when the fetch's proof is at a
    /// block above the cache's balance watermark. A fetch at a lower revision
    /// than the cache's was answered before an update the cache already
    /// holds (a node behind the block it landed in): the cache keeps its
    /// revision, key set and every disable, and takes only a disable the
    /// fetch shows on a key it holds enabled, or a raised limit
    /// (`ManagedIdentity::take_fetched_identity`). The row of every key the
    /// fold adds or changes is stored with the scalar snapshot, without a
    /// derivation breadcrumb (the persisters keep the one they hold); a
    /// failed store is returned and leaves the cache unchanged so a retry
    /// still includes those keys.
    ///
    /// Returns the identity the cache holds afterwards.
    ///
    /// # Errors
    ///
    /// * [`PlatformWalletError::IdentityNotFound`] if the identity is not in
    ///   the manager.
    /// * An error if Platform does not return the identity (e.g. it was
    ///   deleted).
    /// * [`PlatformWalletError::PersisterStore`] if the refreshed state cannot
    ///   be stored.
    pub async fn refresh_identity(
        &self,
        identity_id: &Identifier,
    ) -> Result<Identity, PlatformWalletError> {
        self.fetch_and_fold_identity(identity_id, FoldStoreFailure::Return)
            .await
            .map(|(identity, _)| identity)
            .map_err(|error| match error {
                PlatformWalletError::Sdk(e) => PlatformWalletError::InvalidIdentityData(format!(
                    "Failed to fetch identity {} from Platform: {}",
                    identity_id, e
                )),
                other => other,
            })
    }

    /// Refresh an identity using an externally-provided identity ID.
    ///
    /// Unlike [`refresh_identity`](Self::refresh_identity), this method does
    /// **not** look up or update the internal `IdentityManager`. It simply
    /// fetches the latest identity from Platform and returns it. This is
    /// useful when the caller manages identities outside of the
    /// platform-wallet `IdentityManager` (e.g. evo-tool's
    /// `QualifiedIdentity`).
    ///
    /// Returns the refreshed identity, or an error if not found on Platform.
    pub async fn refresh_identity_with_signer(
        &self,
        identity_id: &Identifier,
    ) -> Result<Identity, dash_sdk::Error> {
        use dash_sdk::platform::Fetch;

        Identity::fetch(&self.sdk, *identity_id)
            .await?
            .ok_or_else(|| {
                dash_sdk::Error::Generic(format!("Identity {} not found on Platform", identity_id))
            })
    }

    /// Refresh DPNS names for all identities in the manager.
    ///
    /// Iterates every identity in the [`IdentityManager`], queries Platform
    /// for its current DPNS usernames, and reconciles the stored
    /// `dpns_names` list with them, persisting at most one snapshot per
    /// identity: for an identity the wallet only watches, a complete result
    /// replaces the list (departed names drop out); wallet-owned identities
    /// and a possibly truncated result only add — see
    /// `ManagedIdentity::apply_fetched_dpns_names`.
    pub async fn refresh_dpns_names(&self) -> Result<(), PlatformWalletError> {
        // Collect identity IDs so we don't hold the lock during network calls.
        let identity_ids: Vec<Identifier> = {
            let wm = self.wallet_manager.read().await;
            let info = wm.get_wallet_info(&self.wallet_id).ok_or_else(|| {
                crate::error::PlatformWalletError::WalletNotFound(
                    "Wallet info not found in wallet manager".to_string(),
                )
            })?;
            info.identity_manager
                .all_identities()
                .into_iter()
                .map(|i| i.id())
                .collect()
        };

        for identity_id in identity_ids {
            match self.fetch_owned_dpns_names(identity_id, None).await {
                Ok((names, fetch)) => {
                    let mut wm = self.wallet_manager.write().await;
                    let info = wm.get_wallet_info_mut(&self.wallet_id).ok_or_else(|| {
                        crate::error::PlatformWalletError::WalletNotFound(
                            "Wallet info not found in wallet manager".to_string(),
                        )
                    })?;
                    if let Some(managed) = info.identity_manager.managed_identity_mut(&identity_id)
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

        Ok(())
    }

    /// Load an identity by resolving a DPNS name.
    ///
    /// Resolves the given `name` to an identity identifier via
    /// [`resolve_name`](Self::resolve_name), fetches the identity from
    /// Platform, and adds it to the **watched** identities collection (since
    /// the wallet derivation index is unknown for externally-resolved names
    /// and we cannot sign on their behalf).
    ///
    /// Returns the identity if the name resolves successfully, or `None` if
    /// the name does not exist.
    pub async fn load_identity_by_dpns_name(
        &self,
        name: &str,
    ) -> Result<Option<Identity>, PlatformWalletError> {
        use dash_sdk::platform::Fetch;

        // Resolve the DPNS name to an identity ID.
        let identity_id = match self.resolve_name(name).await? {
            Some(id) => id,
            None => return Ok(None),
        };

        // Fetch the identity from Platform.
        let identity = Identity::fetch(&self.sdk, identity_id)
            .await
            .map_err(|e| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "Failed to fetch identity {} for DPNS name '{}': {}",
                    identity_id, name, e
                ))
            })?
            .ok_or_else(|| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "DPNS name '{}' resolved to identity {} but it was not found on Platform",
                    name, identity_id
                ))
            })?;

        // Add to the out-of-wallet bucket (observed read-only — we
        // don't know the wallet index and cannot sign).
        {
            let mut wm = self.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&self.wallet_id).ok_or_else(|| {
                crate::error::PlatformWalletError::WalletNotFound(
                    "Wallet info not found in wallet manager".to_string(),
                )
            })?;
            info.identity_manager
                .add_out_of_wallet_identity(identity.clone(), &self.persister)?;
        }

        Ok(Some(identity))
    }
}

impl<B: TransactionBroadcaster + ?Sized> IdentityWallet<B> {
    /// [`IdentityWallet::refresh_identity`]'s fetch and fold, generic over the
    /// broadcaster, with a fetch that fails coming back as the SDK reported it
    /// ([`PlatformWalletError::Sdk`]): the fetch is proved, a stale node
    /// included (`dash_sdk::Error::StaleNode`). Applied only while the wallet
    /// is still this handle's generation (`current_wallet_info_mut`). Returns
    /// the identity the cache holds afterwards, and the height the fetch was
    /// proved at.
    pub(crate) async fn fetch_and_fold_identity(
        &self,
        identity_id: &Identifier,
        on_store_failure: FoldStoreFailure,
    ) -> Result<(Identity, u64), PlatformWalletError> {
        // Verify identity exists in this handle's wallet generation, before any query goes
        // out: a wallet removed and imported again under the same id is another generation.
        {
            let wm = self.wallet_manager.read().await;
            let info = self.current_wallet_info(&wm)?;
            if info.identity_manager.identity(identity_id).is_none() {
                return Err(PlatformWalletError::IdentityNotFound(*identity_id));
            }
        }

        // Fetch the latest state from Platform.
        let (identity, metadata) =
            Identity::fetch_with_metadata(&self.sdk, *identity_id, None).await?;
        let mut identity = identity.ok_or_else(|| {
            PlatformWalletError::InvalidIdentityData(format!(
                "Identity {} not found on Platform",
                identity_id
            ))
        })?;
        let proved_at = metadata.height;
        let block_time = BlockTime::from(metadata);
        identity = self
            .fold_fetched_identity(identity_id, &identity, block_time, on_store_failure)
            .await?;

        Ok((identity, proved_at))
    }

    /// Folds `identity`, the identity `identity_id` as a proved fetch gave it at
    /// `block_time`, into the wallet's cache of it, and returns the identity the
    /// cache holds afterwards: the fold of [`Self::fetch_and_fold_identity`], for
    /// a caller that made the proved fetch itself. Applied only while the wallet is
    /// still this handle's generation, and only to an identity it still holds
    /// ([`PlatformWalletError::IdentityNotFound`] for one removed meanwhile).
    pub(crate) async fn fold_fetched_identity(
        &self,
        identity_id: &Identifier,
        identity: &Identity,
        block_time: BlockTime,
        on_store_failure: FoldStoreFailure,
    ) -> Result<Identity, PlatformWalletError> {
        let mut wm = self.wallet_manager.write().await;
        let info = self.current_wallet_info_mut(&mut wm)?;
        // Removed from the wallet while the fetch was in flight: say so rather than
        // report a refresh that folded nothing.
        let managed = info
            .identity_manager
            .managed_identity_mut(identity_id)
            .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))?;
        let mut refreshed = managed.clone();
        refreshed.status = IdentityStatus::Active;
        if let Err(e) = refreshed.store_fetched_identity(identity, block_time, &self.persister) {
            match on_store_failure {
                FoldStoreFailure::Log => {
                    tracing::error!("Failed to persist changeset: {}", e)
                }
                FoldStoreFailure::Return => return Err(self.persister.classify_store_failure(e)),
            }
        }
        *managed = refreshed;
        // The cache as folded.
        Ok(managed.identity.clone())
    }
}

#[cfg(test)]
mod tests;
