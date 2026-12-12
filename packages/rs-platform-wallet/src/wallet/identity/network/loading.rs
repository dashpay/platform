//! Load identities by HD index / DPNS name, refresh state.

use dpp::identity::accessors::IdentityGettersV0;

use dpp::identity::Identity;
use dpp::prelude::Identifier;
use key_wallet::bip32::ExtendedPrivKey;

use crate::broadcaster::TransactionBroadcaster;
use crate::error::PlatformWalletError;
use crate::wallet::identity::state::managed_identity::key_storage::IdentityStatus;
use crate::BlockTime;
use dash_sdk::platform::Fetch;

use super::*;

/// Where the MASTER auth pubkey hash that probes a single identity
/// index comes from. The two `load_identity_by_index*` entry points
/// differ *only* in this: everything else (Platform unique-hash lookup,
/// identity folding, DPNS enrichment) is shared in
/// [`IdentityWallet::load_identity_by_index_inner`].
enum LoadKeyHashSource<'a> {
    /// Derive the probe hash from the in-memory wallet under a read lock
    /// on the shared `WalletManager`.
    ResidentWallet,
    /// Derive the probe hash from this master xpriv (pure, no lock).
    Master(&'a ExtendedPrivKey),
}

/// Where the load probe's MASTER auth pubkey hash is derived from,
/// resolved to a concrete `Wallet` / `master` once the read lock has
/// pinned the resident key material. This is the lock-free,
/// `IdentityWallet`-free core of the key-hash-source selection so it can
/// be exercised by a real unit test (the surrounding async Platform
/// fetch obviously cannot run in one).
enum ResolvedLoadKeyHashSource<'a> {
    ResidentWallet(&'a key_wallet::wallet::Wallet),
    Master(&'a ExtendedPrivKey),
}

fn derive_load_probe_hash(
    source: ResolvedLoadKeyHashSource<'_>,
    network: key_wallet::Network,
    identity_index: u32,
) -> Result<[u8; 20], PlatformWalletError> {
    use super::identity_handle::{
        derive_identity_auth_key_hash, derive_identity_auth_key_hash_from_master, MASTER_KEY_INDEX,
    };

    match source {
        ResolvedLoadKeyHashSource::ResidentWallet(wallet) => {
            derive_identity_auth_key_hash(wallet, network, identity_index, MASTER_KEY_INDEX)
        }
        ResolvedLoadKeyHashSource::Master(master) => derive_identity_auth_key_hash_from_master(
            master,
            network,
            identity_index,
            MASTER_KEY_INDEX,
        ),
    }
}

impl IdentityWallet {
    /// Load a single identity by its BIP-9 HD identity index.
    ///
    /// Returns the identity if one was found, or `None` if no identity is
    /// registered at that index.
    ///
    /// This is the historical resident-wallet path: it derives from the
    /// in-memory `Wallet` key material, so it is valid only for wallets
    /// that hold a private key in process
    /// (`WalletType::Mnemonic` / `Seed` / `ExtendedPrivKey`). For the iOS
    /// Keychain-backed `WalletType::ExternalSignable` shape — whose seed
    /// lives outside the in-process wallet manager — this would fail with
    /// `External signable wallet has no private key`; use
    /// [`Self::load_identity_by_index_from_master`] instead.
    pub async fn load_identity_by_index(
        &self,
        identity_index: u32,
    ) -> Result<Option<Identity>, PlatformWalletError> {
        self.load_identity_by_index_inner(identity_index, LoadKeyHashSource::ResidentWallet)
            .await
    }

    /// Master-xpriv variant of [`Self::load_identity_by_index`]: run the
    /// identical Platform unique-hash lookup / identity-folding /
    /// DPNS-enrichment logic, but derive the probe's MASTER auth pubkey
    /// hash from the supplied master `ExtendedPrivKey` instead of from
    /// the in-memory wallet.
    ///
    /// This is the path the iOS Keychain-backed
    /// `WalletType::ExternalSignable` wallets must take: their seed lives
    /// outside the in-process wallet manager, so
    /// [`Self::load_identity_by_index`]'s resident-wallet derive fails
    /// with `External signable wallet has no private key`. The caller
    /// resolves the wallet's mnemonic into `master` on demand (see the
    /// FFI resolver path) and hands it in here; the derivation goes
    /// through the same [`derive_identity_auth_key_hash_from_master`]
    /// the registration / discovery paths use, so a load derives exactly
    /// the key material a key-resident wallet would.
    ///
    /// `master` must be the BIP-32 master node for this wallet on its
    /// network (`ExtendedPrivKey::new_master(network, mnemonic.to_seed(""))`),
    /// same as [`Self::discover_from_master`].
    pub async fn load_identity_by_index_from_master(
        &self,
        identity_index: u32,
        master: &ExtendedPrivKey,
    ) -> Result<Option<Identity>, PlatformWalletError> {
        self.load_identity_by_index_inner(identity_index, LoadKeyHashSource::Master(master))
            .await
    }

    async fn load_identity_by_index_inner(
        &self,
        identity_index: u32,
        source: LoadKeyHashSource<'_>,
    ) -> Result<Option<Identity>, PlatformWalletError> {
        use crate::wallet::identity::state::managed_identity::key_storage::IdentityStatus;
        use dash_sdk::platform::types::identity::PublicKeyHash;
        use dash_sdk::platform::Fetch;

        let wallet_id = self.core.wallet_id;

        let (key_hash_array, network) = {
            let wm = self.core.wallet_manager.read().await;
            let wallet = wm.get_wallet(&self.core.wallet_id).ok_or_else(|| {
                PlatformWalletError::WalletNotFound(
                    "Wallet not found in wallet manager".to_string(),
                )
            })?;
            let network = wallet.network;
            let resolved = match source {
                LoadKeyHashSource::ResidentWallet => {
                    ResolvedLoadKeyHashSource::ResidentWallet(wallet)
                }
                LoadKeyHashSource::Master(master) => ResolvedLoadKeyHashSource::Master(master),
            };
            (
                derive_load_probe_hash(resolved, network, identity_index)?,
                network,
            )
        };

        let (mut identity, block_time) = match Identity::fetch_with_metadata(
            &self.core.sdk,
            PublicKeyHash(key_hash_array),
            None,
        )
        .await
        {
            Ok((Some(identity), metadata)) => (identity, BlockTime::from(metadata)),
            Ok((None, _)) => return Ok(None),
            Err(e) => {
                return Err(PlatformWalletError::InvalidIdentityData(format!(
                    "Failed to fetch identity at index {}: {}",
                    identity_index, e
                )));
            }
        };

        let identity_id = identity.id();

        let key_decisions = self
            .derive_key_breadcrumbs(
                &identity,
                identity_index,
                network,
                match source {
                    LoadKeyHashSource::Master(master) => Some(master),
                    LoadKeyHashSource::ResidentWallet => None,
                },
            )
            .await?;

        {
            let mut wm = self.core.wallet_manager.write().await;
            let info = wm
                .get_wallet_info_mut(&self.core.wallet_id)
                .ok_or_else(|| {
                    PlatformWalletError::WalletNotFound(
                        "Wallet info not found in wallet manager".to_string(),
                    )
                })?;
            if info.identity_manager.identity(&identity_id).is_none() {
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
                identity = managed.identity.clone();
            }
        }

        match self.fetch_owned_dpns_names(identity_id, None).await {
            Ok((names, fetch)) => {
                let mut wm = self.core.wallet_manager.write().await;
                let info = wm
                    .get_wallet_info_mut(&self.core.wallet_id)
                    .ok_or_else(|| {
                        PlatformWalletError::WalletNotFound(
                            "Wallet info not found in wallet manager".to_string(),
                        )
                    })?;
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
            }
        }

        Ok(Some(identity))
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
    /// failed store is logged, as the status write it replaces was.
    ///
    /// Returns the identity the cache holds afterwards.
    ///
    /// # Errors
    ///
    /// * [`PlatformWalletError::IdentityNotFound`] if the identity is not in
    ///   the manager.
    /// * An error if Platform does not return the identity (e.g. it was
    ///   deleted).
    pub async fn refresh_identity(
        &self,
        identity_id: &Identifier,
    ) -> Result<Identity, PlatformWalletError> {
        self.fetch_and_fold_identity(identity_id)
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

        Identity::fetch(&self.core.sdk, *identity_id)
            .await?
            .ok_or_else(|| {
                dash_sdk::Error::Generic(format!("Identity {} not found on Platform", identity_id))
            })
    }

    /// Refresh DPNS names for all identities in the manager.
    pub async fn refresh_dpns_names(&self) -> Result<(), PlatformWalletError> {
        let identity_ids: Vec<Identifier> = {
            let wm = self.core.wallet_manager.read().await;
            let info = wm.get_wallet_info(&self.core.wallet_id).ok_or_else(|| {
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
                    let mut wm = self.core.wallet_manager.write().await;
                    let info = wm
                        .get_wallet_info_mut(&self.core.wallet_id)
                        .ok_or_else(|| {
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
    pub async fn load_identity_by_dpns_name(
        &self,
        name: &str,
    ) -> Result<Option<Identity>, PlatformWalletError> {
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
            let mut wm = self.core.wallet_manager.write().await;
            let info = wm
                .get_wallet_info_mut(&self.core.wallet_id)
                .ok_or_else(|| {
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
    ) -> Result<(Identity, u64), PlatformWalletError> {
        {
            let wm = self.core.wallet_manager.read().await;
            let info = self.current_wallet_info(&wm)?;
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

        {
            let mut wm = self.core.wallet_manager.write().await;
            let info = self.current_wallet_info_mut(&mut wm)?;
            let managed = info
                .identity_manager
                .managed_identity_mut(identity_id)
                .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))?;
            managed.status = IdentityStatus::Active;
            if let Err(e) = managed.store_fetched_identity(&identity, block_time, &self.persister) {
                tracing::error!("Failed to persist changeset: {}", e);
            }
            identity = managed.identity.clone();
        }

        Ok((identity, proved_at))
    }
}

#[cfg(test)]
mod tests;
