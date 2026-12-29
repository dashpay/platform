//! Load identities by HD index / DPNS name, refresh state.

use crate::WalletResult;
use dpp::identity::accessors::IdentityGettersV0;

use dpp::identity::Identity;
use dpp::prelude::Identifier;

use crate::broadcaster::TransactionBroadcaster;
use crate::error::PlatformWalletError;
use crate::wallet::identity::state::managed_identity::key_storage::IdentityStatus;
use crate::BlockTime;
use dash_sdk::platform::identity_keys::IdentityIndexLookup;
use dash_sdk::platform::Fetch;

use super::master_key_lookup::{
    identity_for_index, look_up_by_seed, warn_of_identities_left_out, IdentityForIndex,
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

/// Where the MASTER key hashes a single identity index is looked up by come from. The two
/// `load_identity_by_index*` entry points differ *only* in this: everything else (Platform
/// unique-hash lookups, identity folding, DPNS enrichment) is shared in
/// [`IdentityWallet::load_identity_by_index_inner`].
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
    async fn look_up(
        self,
        sdk: &dash_sdk::Sdk,
        network: key_wallet::Network,
        identity_index: u32,
    ) -> WalletResult<IdentityIndexLookup> {
        match self {
            Self::Resident(resident) => resident.look_up(sdk, network, identity_index).await,
            Self::Seed(seed) => look_up_by_seed(sdk, seed, network, identity_index).await,
        }
    }
}

impl IdentityWallet {
    /// Load a single identity by its BIP-9 HD identity index.
    pub async fn load_identity_by_index(
        &self,
        identity_index: u32,
    ) -> WalletResult<Option<Identity>> {
        self.load_identity_by_index_inner(identity_index, LoadKeyHashSource::ResidentWallet)
            .await
    }

    /// Seed variant of [`Self::load_identity_by_index`]: run the identical Platform unique-hash
    /// lookup / identity-folding / DPNS-enrichment logic, but derive the MASTER key hashes the
    /// index is looked up by, and the found keys' breadcrumb candidates, from the supplied BIP39
    /// seed instead of from the in-memory wallet.
    ///
    /// This is the path the iOS Keychain-backed `WalletType::ExternalSignable` wallets must take:
    /// their seed lives outside the in-process wallet manager, so
    /// [`Self::load_identity_by_index`]'s resident-wallet derive fails with `External signable
    /// wallet has no private key`. The caller resolves the wallet's mnemonic into `seed` on demand
    /// (see the FFI resolver path) and hands it in here; the hashes are the ones a key-resident
    /// wallet with the same seed, and the discovery scan, look the index up by
    /// (`master_key_lookup::look_up_by_seed`), so a load finds the same identity.
    pub async fn load_identity_by_index_from_seed(
        &self,
        identity_index: u32,
        seed: &[u8; 64],
    ) -> WalletResult<Option<Identity>> {
        self.load_identity_by_index_inner(identity_index, LoadKeyHashSource::Seed(seed))
            .await
    }

    async fn load_identity_by_index_inner(
        &self,
        identity_index: u32,
        source: LoadKeyHashSource<'_>,
    ) -> WalletResult<Option<Identity>> {
        use crate::wallet::identity::state::managed_identity::key_storage::IdentityStatus;

        let wallet_id = self.core.wallet_id;

        let (keys, network, holder) = {
            let state = self.core.ledger().read().await?;
            let (wallet, info) = state.wallet_and_info();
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
        let lookup = keys
            .look_up(&self.core.sdk, network, identity_index)
            .await?;
        if lookup.found.is_empty() {
            return match lookup.unanswered.into_iter().next() {
                None if !lookup.unverified.is_empty() => {
                    Err(PlatformWalletError::InvalidIdentityData(format!(
                        "the identity {} at identity index {identity_index} names this wallet's \
                         master key but holds keys the wallet's seed does not give, so it is not \
                         loaded as the wallet's",
                        lookup.unverified[0]
                    )))
                }
                None if lookup.too_many_holders => {
                    Err(PlatformWalletError::InvalidIdentityData(format!(
                        "more identities hold a master key of identity index {identity_index} \
                         than the wallet reads, and none of those it read is the wallet's"
                    )))
                }
                None => {
                    self.ensure_current_generation().await?;
                    Ok(None)
                }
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
            let mut info = self.core.ledger().write().await?;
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
            if info
                .identity_manager
                .wallet_identity(&wallet_id, &identity_id)
                .is_none()
            {
                info.identity_manager
                    .take_into_wallet(&identity, identity_index, wallet_id)?;
            }

            if let Some(managed) = info.identity_manager.managed_identity_mut(&identity_id) {
                // Fold the freshly fetched on-chain state into an
                // already-known identity too — the call above only takes in
                // ones the wallet does not own, and without this a re-load kept serving the
                // stale key set (keys added from another device never
                // appeared, and contact requests referencing them failed
                // key-index validation). Same fold `refresh_identity`
                // does: a fetch older than the cache (a node behind the
                // block an update landed in) keeps the cache's revision, key
                // set and every disable, and the balance follows the proof's
                // block, not the revision. The keys and the folded scalar
                // snapshot reach the store together.
                managed.status = IdentityStatus::Active;
                managed
                    .store_fetched_identity_keys(
                        &identity,
                        key_decisions,
                        block_time,
                        &self.persister,
                    )
                    .map_err(PlatformWalletError::persistence_failure(
                        "identity keys not persisted during load",
                    ))?;
                identity = managed.identity.clone();
            }
        }
        let seed = match source {
            LoadKeyHashSource::Seed(seed) => Some(seed),
            LoadKeyHashSource::ResidentWallet => None,
        };
        self.watch_earlier_top_ups(identity_index, seed).await;
        self.watch_earlier_private_payments(seed).await;
        self.read_nonces_again(&identity_id).await;

        match self.fetch_owned_dpns_names(identity_id, None).await {
            Ok((names, fetch)) => {
                let mut info = self.core.ledger().write().await?;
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

    pub(super) async fn ensure_current_generation(&self) -> WalletResult<()> {
        self.core.ledger().read().await.map(|_| ())
    }

    /// Refresh an identity that is already in the local manager by
    /// re-fetching it from Platform.
    ///
    /// The identity must already exist in the [`IdentityManager`]. Its on-chain state (keys,
    /// revision) is replaced with the latest version from Platform and the status is set to
    /// `Active`, key states included (Core re-enables a masternode identity's keys at revision 0);
    /// a key limit the cache holds higher stays. The balance, at any revision, is taken only when
    /// the fetch's proof is at a block above the cache's balance watermark. A fetch at a lower
    /// revision than the cache's was answered before an update the cache already holds (a node
    /// behind the block it landed in): the cache keeps its revision, key set and every disable, and
    /// takes only a disable the fetch shows on a key it holds enabled, or a raised limit
    /// (`ManagedIdentity::take_fetched_identity`). The row of every key the fold adds or changes is
    /// stored with the scalar snapshot, without a derivation breadcrumb (the persisters keep the
    /// one they hold); a failed store is returned and leaves the cache unchanged so a retry still
    /// includes those keys.
    ///
    /// With `key_seed`, the keys no refresh has checked yet are then checked against the wallet's
    /// seed, and each one it derives at the identity's index and the key's id is stored with the
    /// breadcrumb of that slot, as a load stores it. That makes a key added on another device with
    /// the same recovery phrase usable here. A key the seed does not derive there never gets one.
    /// The seed is read at most once, and only when there is a key to check: on the first such
    /// refresh after a start, then only once a new key arrived. When it cannot be read, or is
    /// another wallet's, the refresh still succeeds and the next one asks again. Pass `None` where
    /// nothing may ask for the seed, as a background read.
    ///
    /// Returns the identity the cache holds afterwards.
    ///
    /// The identity's nonces are read from Platform again for its next transition
    /// ([`Self::read_nonces_again`]), so that one follows what another client did with the
    /// identity meanwhile.
    ///
    /// # Errors
    ///
    /// * [`PlatformWalletError::IdentityNotFound`] if the identity is not in
    ///   the manager.
    /// * An error if Platform does not return the identity (e.g. it was
    ///   deleted).
    /// * [`PlatformWalletError::PersisterStore`] if the refreshed state, or a breadcrumb found
    ///   for one of its keys, cannot be stored. A retry stores what is missing.
    pub async fn refresh_identity(
        &self,
        identity_id: &Identifier,
        key_seed: Option<IdentityKeySeedResolver<'_>>,
    ) -> WalletResult<Identity> {
        let identity = self
            .fetch_and_fold_identity(identity_id, FoldStoreFailure::Return)
            .await
            .map(|(identity, _)| identity)
            .map_err(|error| match error {
                PlatformWalletError::Sdk(e) => PlatformWalletError::InvalidIdentityData(format!(
                    "Failed to fetch identity {} from Platform: {}",
                    identity_id, e
                )),
                other => other,
            })?;
        if let Some(resolve_seed) = key_seed {
            self.link_keys_the_seed_derives(identity_id, resolve_seed)
                .await?;
        }
        Ok(identity)
    }

    /// Refresh an identity using an externally-provided identity ID.
    pub async fn refresh_identity_with_signer(
        &self,
        identity_id: &Identifier,
    ) -> Result<Identity, dash_sdk::Error> {
        use dash_sdk::platform::Fetch;

        Identity::fetch(&self.core.sdk, *identity_id)
            .await?
            .ok_or_else(|| {
                dash_sdk::Error::Generic(format!("Identity {} not found on Platform", identity_id))
            })
    }

    /// Refresh DPNS names for all identities in the manager.
    pub async fn refresh_dpns_names(&self) -> WalletResult<()> {
        let identity_ids: Vec<Identifier> = {
            let info = self.core.ledger().read().await.map_err(|_| {
                PlatformWalletError::WalletNotFound(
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
                    let mut info = self.core.ledger().write().await.map_err(|_| {
                        PlatformWalletError::WalletNotFound(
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
    /// Returns the identity if the name resolves successfully, or `None` if
    /// the name does not exist.
    pub async fn load_identity_by_dpns_name(&self, name: &str) -> WalletResult<Option<Identity>> {
        use dash_sdk::platform::Fetch;

        let identity_id = match self.resolve_name(name).await? {
            Some(id) => id,
            None => return Ok(None),
        };

        let identity = Identity::fetch(&self.core.sdk, identity_id)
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

        {
            let mut info = self.core.ledger().write().await.map_err(|_| {
                PlatformWalletError::WalletNotFound(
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
    pub(crate) async fn fetch_and_fold_identity(
        &self,
        identity_id: &Identifier,
        on_store_failure: FoldStoreFailure,
    ) -> WalletResult<(Identity, u64)> {
        {
            let info = self.core.ledger().read().await?;
            if info.identity_manager.identity(identity_id).is_none() {
                return Err(PlatformWalletError::IdentityNotFound(*identity_id));
            }
        }

        let (identity, metadata) =
            Identity::fetch_with_metadata(&self.core.sdk, *identity_id, None).await?;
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
    ///
    /// Once the fold is in the cache, the identity's nonces are read from Platform again for
    /// its next transition ([`Self::read_nonces_again`]).
    pub(crate) async fn fold_fetched_identity(
        &self,
        identity_id: &Identifier,
        identity: &Identity,
        block_time: BlockTime,
        on_store_failure: FoldStoreFailure,
    ) -> WalletResult<Identity> {
        let folded = {
            let mut info = self.core.ledger().write().await?;
            let managed = info
                .identity_manager
                .managed_identity_mut(identity_id)
                .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))?;
            let mut refreshed = managed.clone();
            refreshed.status = IdentityStatus::Active;
            // A fold that is returned as failed is discarded, so it must not be stored later.
            let stored = refreshed.store_fetched_identity_by(identity, block_time, |changeset| {
                match on_store_failure {
                    FoldStoreFailure::Log => self.persister.store_or_owe(changeset),
                    FoldStoreFailure::Return => self.persister.store(changeset),
                }
            });
            if let Err(e) = stored {
                match on_store_failure {
                    FoldStoreFailure::Log => {
                        tracing::error!("Failed to persist changeset: {}", e)
                    }
                    FoldStoreFailure::Return => {
                        return Err(PlatformWalletError::from_store_failure(e))
                    }
                }
            }
            *managed = refreshed;
            managed.identity.clone()
        };
        self.read_nonces_again(identity_id).await;
        Ok(folded)
    }

    /// Have the next transition of `identity_id` read the identity's nonces from Platform
    /// again: what every fold of a proved read of the whole identity ends with.
    ///
    /// Another client holding the same keys may have made transitions for the identity since
    /// the SDK last read its nonces, which the SDK otherwise serves from its cache for twenty
    /// minutes, and the wallet's next transition would sign a nonce that client used. The SDK
    /// keeps the higher of its own nonce and Platform's, so a nonce this wallet signed is not
    /// handed out again. Called without the ledger lock.
    pub(super) async fn read_nonces_again(&self, identity_id: &Identifier) {
        self.core.sdk.refresh_identity_nonce(identity_id).await;
    }
}

#[cfg(test)]
mod tests;
