//! Load identities by HD index / DPNS name, refresh state.

use dash_sdk::platform::identity_keys::{look_up_identity_index, MasterKeyHash};
use dash_sdk::platform::Fetch;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::Identity;
use dpp::prelude::Identifier;

use crate::broadcaster::TransactionBroadcaster;
use crate::error::PlatformWalletError;
use crate::wallet::identity::state::managed_identity::key_storage::IdentityStatus;
use crate::BlockTime;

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
    /// Return it and leave the cache unchanged, so a retry still includes the fold's key deltas.
    Return,
}

enum LoadKeyHashSource<'a> {
    ResidentWallet,
    Seed(&'a [u8; 64]),
}

enum ResolvedLoadKeys<'a> {
    Resident(ResidentMasterKeys),
    Seed(&'a [u8; 64]),
}

impl ResolvedLoadKeys<'_> {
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

impl IdentityWallet {
    /// Load a single identity by its BIP-9 HD identity index using the in-memory wallet keys.
    pub async fn load_identity_by_index(
        &self,
        identity_index: u32,
    ) -> Result<Option<Identity>, PlatformWalletError> {
        self.load_identity_by_index_inner(identity_index, LoadKeyHashSource::ResidentWallet)
            .await
    }

    /// Seed variant of [`Self::load_identity_by_index`] for `WalletType::ExternalSignable`
    /// wallets whose seed is resolved on demand.
    pub async fn load_identity_by_index_from_seed(
        &self,
        identity_index: u32,
        seed: &[u8; 64],
    ) -> Result<Option<Identity>, PlatformWalletError> {
        self.load_identity_by_index_inner(identity_index, LoadKeyHashSource::Seed(seed))
            .await
    }

    async fn load_identity_by_index_inner(
        &self,
        identity_index: u32,
        source: LoadKeyHashSource<'_>,
    ) -> Result<Option<Identity>, PlatformWalletError> {
        let wallet_id = self.wallet_id;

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

        {
            let mut wm = self.wallet_manager.write().await;
            let info = self.current_wallet_info_mut(&mut wm)?;
            if info
                .identity_manager
                .identity_id_at_index(&wallet_id, identity_index)
                .is_some_and(|h| h != identity_id)
            {
                return Err(PlatformWalletError::InvalidIdentityData(format!(
                    "identity index {identity_index} came to hold another identity while \
                     this one was loaded; this one is not loaded over it"
                )));
            }
            if info.identity_manager.identity(&identity_id).is_none() {
                info.identity_manager.add_identity_unstored(
                    identity.clone(),
                    identity_index,
                    wallet_id,
                )?;
            }
            if let Some(managed) = info.identity_manager.managed_identity_mut(&identity_id) {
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
                self.ensure_current_generation().await?;
            }
        }

        Ok(Some(identity))
    }

    /// `Ok` while this handle's wallet is still the manager's current generation.
    pub(super) async fn ensure_current_generation(&self) -> Result<(), PlatformWalletError> {
        let wm = self.wallet_manager.read().await;
        self.current_wallet_and_info(&wm)
            .map(|_| ())
            .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))
    }

    /// Refresh an identity already in the local manager by re-fetching and folding from Platform.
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

    /// Fetch the latest identity from Platform without touching the local `IdentityManager`.
    pub async fn refresh_identity_with_signer(
        &self,
        identity_id: &Identifier,
    ) -> Result<Identity, dash_sdk::Error> {
        Identity::fetch(&self.sdk, *identity_id)
            .await?
            .ok_or_else(|| {
                dash_sdk::Error::Generic(format!("Identity {} not found on Platform", identity_id))
            })
    }

    /// Refresh DPNS names for every identity in the local manager.
    pub async fn refresh_dpns_names(&self) -> Result<(), PlatformWalletError> {
        let identity_ids: Vec<Identifier> = self
            .read_wallet_info(|info| {
                info.identity_manager
                    .all_identities()
                    .into_iter()
                    .map(|i| i.id())
                    .collect()
            })
            .await?;

        for identity_id in identity_ids {
            match self.fetch_owned_dpns_names(identity_id, None).await {
                Ok((names, fetch)) => {
                    self.write_wallet_info(|info| {
                        if let Some(managed) =
                            info.identity_manager.managed_identity_mut(&identity_id)
                        {
                            managed.apply_fetched_dpns_names(names, fetch, &self.persister);
                        }
                    })
                    .await?;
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

    /// Resolve a DPNS name, fetch the identity from Platform, and add it as an out-of-wallet
    /// watched identity.
    pub async fn load_identity_by_dpns_name(
        &self,
        name: &str,
    ) -> Result<Option<Identity>, PlatformWalletError> {
        let Some(identity_id) = self.resolve_name(name).await? else {
            return Ok(None);
        };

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

        self.write_wallet_info(|info| {
            info.identity_manager
                .add_out_of_wallet_identity(identity.clone(), &self.persister)
        })
        .await??;

        Ok(Some(identity))
    }
}

impl<B: TransactionBroadcaster + ?Sized> IdentityWallet<B> {
    /// Fetch and fold an identity from Platform, returning the folded identity and proof height.
    pub(crate) async fn fetch_and_fold_identity(
        &self,
        identity_id: &Identifier,
        on_store_failure: FoldStoreFailure,
    ) -> Result<(Identity, u64), PlatformWalletError> {
        self.read_managed_if_current_generation(identity_id, |_| ())
            .await?;

        let (identity, metadata) =
            Identity::fetch_with_metadata(&self.sdk, *identity_id, None).await?;
        let identity = identity.ok_or_else(|| {
            PlatformWalletError::InvalidIdentityData(format!(
                "Identity {} not found on Platform",
                identity_id
            ))
        })?;
        let proved_at = metadata.height;
        let block_time = BlockTime::from(metadata);

        let folded = self
            .write_managed_if_current_generation(
                identity_id,
                |managed| -> Result<Identity, PlatformWalletError> {
                    let mut refreshed = managed.clone();
                    refreshed.status = IdentityStatus::Active;
                    if let Err(e) =
                        refreshed.store_fetched_identity(&identity, block_time, &self.persister)
                    {
                        match on_store_failure {
                            FoldStoreFailure::Log => {
                                tracing::error!("Failed to persist changeset: {}", e)
                            }
                            FoldStoreFailure::Return => {
                                return Err(self.persister.classify_store_failure(e))
                            }
                        }
                    }
                    *managed = refreshed;
                    Ok(managed.identity.clone())
                },
            )
            .await?
            .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))??;

        Ok((folded, proved_at))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use dash_sdk::{Sdk, SdkBuilder};
    use dpp::identity::accessors::IdentityGettersV0;
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::v0::IdentityV0;
    use dpp::identity::{Identity, IdentityPublicKey, KeyType, Purpose, SecurityLevel};
    use dpp::platform_value::BinaryData;
    use dpp::prelude::Identifier;
    use key_wallet::bip32::ExtendedPrivKey;
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;
    use key_wallet::Network;

    use super::super::identity_handle::{
        derive_ecdsa_identity_auth_keypair_from_master, derive_identity_key_from_seed,
    };
    use super::super::master_key_lookup::test_support::{
        self as lookup_support, expect_index_lookups, expect_one_index_lookup,
    };
    use super::super::signing_key::tests::CapturingStore;
    use crate::changeset::IdentityKeyDerivationIndices;
    use crate::error::PlatformWalletError;
    use crate::test_support::doubles::NoopEventHandler;
    use crate::{PlatformWallet, PlatformWalletManager};

    const SEED: [u8; 64] = [7; 64];
    const NETWORK: Network = Network::Testnet;

    async fn restored_wallet(sdk: Sdk) -> (Arc<PlatformWallet>, Arc<CapturingStore>) {
        lookup_support::restored_wallet(sdk, &SEED, NETWORK).await
    }
    fn post_quantum_identity(index: u32, id: u8) -> Identity {
        lookup_support::post_quantum_identity(&SEED, NETWORK, index, id)
    }
    fn bip32_identity(index: u32, id: u8) -> Identity {
        lookup_support::bip32_identity(&SEED, NETWORK, index, id)
    }

    async fn insert_identity(wallet: &PlatformWallet, identity: Identity, index: u32) {
        wallet
            .identity()
            .wallet_manager
            .write()
            .await
            .get_wallet_info_mut(&wallet.wallet_id())
            .unwrap()
            .identity_manager
            .add_identity_unstored(identity, index, wallet.wallet_id())
            .unwrap();
    }

    #[tokio::test]
    async fn should_load_pq_and_secp256k1_identities_and_handle_empty_partial_conflict_and_generation(
    ) {
        let (pq0, bip0, bip1) = (
            post_quantum_identity(0, 0x65),
            bip32_identity(0, 0x01),
            bip32_identity(1, 0x01),
        );

        // 1. Load PQ identity by index and persist all 4 key derivation indices
        let mut sdk = SdkBuilder::new_mock().build().unwrap();
        expect_index_lookups(
            &mut sdk,
            &SEED,
            NETWORK,
            0,
            &[(KeyType::ML_DSA_65, pq0.clone())],
        )
        .await;
        let (wallet, store) = restored_wallet(sdk).await;
        assert_eq!(
            wallet
                .identity()
                .load_identity_by_index_from_seed(0, &SEED)
                .await
                .unwrap()
                .unwrap()
                .id(),
            pq0.id()
        );
        let stored = store.take();
        let upserts = &stored
            .iter()
            .find_map(|cs| cs.identity_keys.as_ref())
            .expect("keys stored")
            .upserts;
        assert_eq!(upserts.len(), 4);
        for kid in 0..4 {
            assert_eq!(
                upserts[&(pq0.id(), kid)].public_key.key_type(),
                KeyType::ML_DSA_65
            );
            assert_eq!(
                upserts[&(pq0.id(), kid)].derivation_indices,
                Some(IdentityKeyDerivationIndices {
                    identity_index: 0,
                    key_index: kid
                })
            );
        }

        // 2. Load secp256k1 identity by index
        let mut sdk = SdkBuilder::new_mock().build().unwrap();
        expect_index_lookups(
            &mut sdk,
            &SEED,
            NETWORK,
            1,
            &[(KeyType::ECDSA_SECP256K1, bip1.clone())],
        )
        .await;
        let (w2, _) = restored_wallet(sdk).await;
        assert_eq!(
            w2.identity()
                .load_identity_by_index_from_seed(1, &SEED)
                .await
                .unwrap()
                .unwrap()
                .id(),
            bip1.id()
        );

        // 3. Empty index only when every lookup returned None; unanswered lookup errors
        let mut sdk = SdkBuilder::new_mock().build().unwrap();
        expect_index_lookups(&mut sdk, &SEED, NETWORK, 0, &[]).await;
        expect_one_index_lookup(&mut sdk, &SEED, NETWORK, 1, KeyType::ECDSA_SECP256K1, None).await;
        let (w3, _) = restored_wallet(sdk).await;
        assert!(w3
            .identity()
            .load_identity_by_index_from_seed(0, &SEED)
            .await
            .unwrap()
            .is_none());
        assert!(matches!(
            w3.identity()
                .load_identity_by_index_from_seed(1, &SEED)
                .await,
            Err(PlatformWalletError::InvalidIdentityData(_))
        ));

        // 4. Held identity wins on reload; fresh wallet prefers PQ
        let both = [
            (KeyType::ML_DSA_65, pq0.clone()),
            (KeyType::ECDSA_SECP256K1, bip0.clone()),
        ];
        let mut sdk = SdkBuilder::new_mock().build().unwrap();
        expect_index_lookups(&mut sdk, &SEED, NETWORK, 0, &both).await;
        let (w4, _) = restored_wallet(sdk).await;
        insert_identity(&w4, bip0.clone(), 0).await;
        assert_eq!(
            w4.identity()
                .load_identity_by_index_from_seed(0, &SEED)
                .await
                .unwrap()
                .map(|i| i.id()),
            Some(bip0.id())
        );
        {
            let wm = w4.identity().wallet_manager.read().await;
            let mgr = &wm
                .get_wallet_info(&w4.wallet_id())
                .unwrap()
                .identity_manager;
            assert!(
                mgr.identity(&pq0.id()).is_none()
                    && mgr.identity_id_at_index(&w4.wallet_id(), 0) == Some(bip0.id())
            );
        }
        let mut sdk = SdkBuilder::new_mock().build().unwrap();
        expect_index_lookups(&mut sdk, &SEED, NETWORK, 0, &both).await;
        let (fresh, _) = restored_wallet(sdk).await;
        assert_eq!(
            fresh
                .identity()
                .load_identity_by_index_from_seed(0, &SEED)
                .await
                .unwrap()
                .map(|i| i.id()),
            Some(pq0.id())
        );

        // 5. Found identity accepted despite unanswered sibling lookup
        let mut sdk = SdkBuilder::new_mock().build().unwrap();
        expect_one_index_lookup(
            &mut sdk,
            &SEED,
            NETWORK,
            0,
            KeyType::ECDSA_SECP256K1,
            Some(bip0.clone()),
        )
        .await;
        let (w5, _) = restored_wallet(sdk).await;
        assert_eq!(
            w5.identity()
                .load_identity_by_index_from_seed(0, &SEED)
                .await
                .unwrap()
                .map(|i| i.id()),
            Some(bip0.id())
        );
        assert_eq!(
            w5.identity()
                .wallet_manager
                .read()
                .await
                .get_wallet_info(&w5.wallet_id())
                .unwrap()
                .identity_manager
                .identity_id_at_index(&w5.wallet_id(), 0),
            Some(bip0.id())
        );

        // 6. Conflicting identity at occupied index is rejected without overwriting
        let mut sdk = SdkBuilder::new_mock().build().unwrap();
        expect_index_lookups(
            &mut sdk,
            &SEED,
            NETWORK,
            0,
            &[(KeyType::ML_DSA_65, pq0.clone())],
        )
        .await;
        let (w6, _) = restored_wallet(sdk).await;
        insert_identity(&w6, bip0.clone(), 0).await;
        assert!(matches!(
            w6.identity()
                .load_identity_by_index_from_seed(0, &SEED)
                .await,
            Err(PlatformWalletError::InvalidIdentityData(_))
        ));
        {
            let wm = w6.identity().wallet_manager.read().await;
            let mgr = &wm
                .get_wallet_info(&w6.wallet_id())
                .unwrap()
                .identity_manager;
            assert!(
                mgr.identity_id_at_index(&w6.wallet_id(), 0) == Some(bip0.id())
                    && mgr.identity(&pq0.id()).is_none()
            );
        }

        // 7. Stale handle whose wallet was recreated refuses load
        let mut sdk = SdkBuilder::new_mock().build().unwrap();
        expect_index_lookups(&mut sdk, &SEED, NETWORK, 0, &[]).await;
        let manager = PlatformWalletManager::new(
            Arc::new(sdk),
            Arc::new(CapturingStore::default()),
            Arc::new(NoopEventHandler),
        );
        let create = || {
            manager.create_wallet_from_seed_bytes(
                NETWORK,
                &SEED,
                WalletAccountCreationOptions::Default,
                Some(0),
            )
        };
        let stale = create().await.unwrap().identity().clone();
        let wid = stale.wallet_id;
        manager.remove_wallet(&wid).await.unwrap();
        assert_eq!(create().await.unwrap().wallet_id(), wid);
        assert!(matches!(
            stale.load_identity_by_index_from_seed(0, &SEED).await,
            Err(PlatformWalletError::WalletNotFound(_))
        ));
    }

    #[tokio::test]
    async fn should_store_a_newly_loaded_identity_with_its_keys_in_one_changeset() {
        let master = ExtendedPrivKey::new_master(NETWORK, &SEED).unwrap();
        let identity_id = Identifier::from([0x5A; 32]);
        let mut public_keys: BTreeMap<_, IdentityPublicKey> = [
            SecurityLevel::MASTER,
            SecurityLevel::HIGH,
            SecurityLevel::CRITICAL,
        ]
        .into_iter()
        .enumerate()
        .map(|(i, security_level)| {
            let id = i as u32;
            let data = BinaryData::new(
                derive_ecdsa_identity_auth_keypair_from_master(&master, NETWORK, 0, id)
                    .unwrap()
                    .public_key
                    .to_vec(),
            );
            (
                id,
                IdentityPublicKeyV0 {
                    id,
                    purpose: Purpose::AUTHENTICATION,
                    security_level,
                    key_type: KeyType::ECDSA_SECP256K1,
                    data,
                    ..Default::default()
                }
                .into(),
            )
        })
        .collect();
        for (id, key_type, slot) in [
            (3, KeyType::ML_DSA_65, 3),
            (4, KeyType::SLH_DSA_SHA2_128S, 9),
        ] {
            let data = BinaryData::new(
                derive_identity_key_from_seed(&SEED, NETWORK, key_type, 0, slot)
                    .unwrap()
                    .public_key_data,
            );
            public_keys.insert(
                id,
                IdentityPublicKeyV0 {
                    id,
                    purpose: Purpose::AUTHENTICATION,
                    security_level: SecurityLevel::HIGH,
                    key_type,
                    data,
                    ..Default::default()
                }
                .into(),
            );
        }
        let on_chain = IdentityV0 {
            id: identity_id,
            public_keys,
            balance: 1_000_000,
            revision: 1,
        }
        .into();

        let mut sdk = SdkBuilder::new_mock().build().unwrap();
        expect_index_lookups(
            &mut sdk,
            &SEED,
            NETWORK,
            0,
            &[(KeyType::ECDSA_SECP256K1, on_chain)],
        )
        .await;
        let (wallet, store) = restored_wallet(sdk).await;
        let wid = wallet.wallet_id();
        wallet
            .identity()
            .load_identity_by_index_from_seed(0, &SEED)
            .await
            .unwrap()
            .expect("found");

        let stored = store.take();
        let identity_cs: Vec<_> = stored
            .iter()
            .filter(|cs| cs.identities.is_some() || cs.identity_keys.is_some())
            .collect();
        assert_eq!(identity_cs.len(), 1, "{identity_cs:?}");
        assert!(identity_cs[0]
            .identities
            .as_ref()
            .is_some_and(|m| m.identities.contains_key(&identity_id)));
        let upserts = &identity_cs[0].identity_keys.as_ref().expect("keys").upserts;
        assert_eq!(upserts.len(), 5);
        assert_eq!(upserts[&(identity_id, 4)].derivation_indices, None);
        for kid in 0..4 {
            assert_eq!(upserts[&(identity_id, kid)].wallet_id, Some(wid));
            assert_eq!(
                upserts[&(identity_id, kid)].derivation_indices,
                Some(IdentityKeyDerivationIndices {
                    identity_index: 0,
                    key_index: kid
                })
            );
        }
    }
}
