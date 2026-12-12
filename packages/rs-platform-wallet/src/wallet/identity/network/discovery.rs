//! Identity discovery via gap-limit HD scan.

use std::collections::BTreeMap;
use std::time::Instant;

use dash_sdk::platform::identity_keys::look_up_identity_index;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::identity_public_key::methods::hash::IdentityPublicKeyHashMethodsV0;
use dpp::identity::{Identity, KeyID};
use key_wallet::Network;
use zeroize::Zeroizing;

use crate::changeset::{IdentityScanStateEntry, KeyWithBreadcrumb, PlatformWalletChangeSet};
use crate::error::PlatformWalletError;
use crate::wallet::identity::crypto::signs_with_derived_identity_key;
use crate::wallet::identity::network::contact_requests::budget_spent;
use crate::wallet::identity::state::managed_identity::key_storage::IdentityStatus;
use crate::BlockTime;

use super::identity_handle::derive_identity_private_key_from_seed;
use super::master_key_lookup::{
    identity_for_index, seed_master_key_hashes, warn_of_identities_left_out, IdentityForIndex,
    ResidentMasterKeys,
};
use super::*;

enum KeyHashSource<'a> {
    ResidentWallet,
    Seed(&'a [u8; 64]),
}

/// Match each on-chain key against its derived candidate private key to decide whether to emit a
/// derivation breadcrumb or leave the key watch-only.
fn breadcrumb_decisions(
    identity: &Identity,
    identity_index: u32,
    wallet_id: [u8; 32],
    network: Network,
    candidate_private_keys: &BTreeMap<KeyID, Zeroizing<Vec<u8>>>,
) -> Vec<KeyWithBreadcrumb> {
    identity
        .public_keys()
        .iter()
        .map(|(key_id, on_chain_key)| {
            let reproduces = candidate_private_keys.get(key_id).is_some_and(|pk| {
                on_chain_key
                    .validate_private_key_slice(pk, network)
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

/// Configuration for [`IdentityWallet::discover`].
#[derive(Debug, Clone, Copy)]
pub struct IdentityDiscoveryOptions {
    /// Index to start scanning from (`None` resumes one past the highest registered index).
    pub start_index: Option<u32>,
    /// Consecutive empty indices tolerated before stopping (defaults to [`IDENTITY_GAP_LIMIT`]).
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
    /// Discover identities owned by this wallet via gap-limit scanning using resident wallet keys.
    pub async fn discover(
        &self,
        opts: IdentityDiscoveryOptions,
    ) -> Result<Vec<Identity>, PlatformWalletError> {
        self.discover_inner(opts, KeyHashSource::ResidentWallet, None)
            .await
    }

    /// [`Self::discover`] with a deadline bounding only the best-effort DPNS enrichment tail.
    pub(crate) async fn discover_until(
        &self,
        opts: IdentityDiscoveryOptions,
        enrichment_deadline: Option<Instant>,
    ) -> Result<Vec<Identity>, PlatformWalletError> {
        self.discover_inner(opts, KeyHashSource::ResidentWallet, enrichment_deadline)
            .await
    }

    /// Seed variant of [`Self::discover`] for `WalletType::ExternalSignable` wallets.
    pub async fn discover_from_seed(
        &self,
        opts: IdentityDiscoveryOptions,
        seed: &[u8; 64],
    ) -> Result<Vec<Identity>, PlatformWalletError> {
        self.discover_inner(opts, KeyHashSource::Seed(seed), None)
            .await
    }

    /// Seed variant of [`Self::discover_until`].
    pub(crate) async fn discover_from_seed_until(
        &self,
        opts: IdentityDiscoveryOptions,
        seed: &[u8; 64],
        enrichment_deadline: Option<Instant>,
    ) -> Result<Vec<Identity>, PlatformWalletError> {
        self.discover_inner(opts, KeyHashSource::Seed(seed), enrichment_deadline)
            .await
    }

    /// Derive and verify per-key breadcrumbs for every on-chain key of `identity` outside the
    /// wallet write lock.
    pub(crate) async fn derive_key_breadcrumbs(
        &self,
        identity: &Identity,
        identity_index: u32,
        network: Network,
        seed: Option<&[u8; 64]>,
    ) -> Result<Vec<KeyWithBreadcrumb>, PlatformWalletError> {
        let mut candidate_private_keys: BTreeMap<KeyID, Zeroizing<Vec<u8>>> = BTreeMap::new();
        let resident_seed: Option<Zeroizing<[u8; 64]>> = match seed {
            Some(_) => None,
            None => {
                let wm_read = self.wallet_manager.read().await;
                let wallet = wm_read.get_wallet(&self.wallet_id).ok_or_else(|| {
                    PlatformWalletError::WalletNotFound(
                        "Wallet not found in wallet manager".to_string(),
                    )
                })?;
                let resident_seed = wallet.wallet_seed_bytes();
                if resident_seed.is_none() {
                    for (key_id, key) in identity.public_keys() {
                        if let Ok(pk) =
                            Self::derive_identity_key_bytes(wallet, network, identity_index, key)
                        {
                            candidate_private_keys.insert(*key_id, Zeroizing::new(pk.to_vec()));
                        }
                    }
                }
                resident_seed
            }
        };
        if let Some(seed) = seed.or(resident_seed.as_deref()) {
            for (key_id, key) in identity.public_keys() {
                if let Ok(pk) = derive_identity_private_key_from_seed(
                    seed,
                    network,
                    key.key_type(),
                    identity_index,
                    *key_id,
                ) {
                    candidate_private_keys.insert(*key_id, pk);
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

    async fn discover_inner(
        &self,
        opts: IdentityDiscoveryOptions,
        source: KeyHashSource<'_>,
        enrichment_deadline: Option<Instant>,
    ) -> Result<Vec<Identity>, PlatformWalletError> {
        let (network, cached_start_index, wallet_id) = {
            let wm = self.wallet_manager.read().await;
            let (wallet, info) = self
                .current_wallet_and_info(&wm)
                .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?;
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

        let scan_outcome: Result<(), PlatformWalletError> = async {
            while tally.should_continue(gap_limit) {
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
                    match lookup.unanswered.into_iter().next() {
                        None => tally.record_miss(),
                        Some((_, e)) => tally.record_failure(identity_index, e),
                    }
                } else {
                    let holder = {
                        let wm = self.wallet_manager.read().await;
                        self.current_wallet_info(&wm)?
                            .identity_manager
                            .identity_id_at_index(&wallet_id, identity_index)
                    };
                    let (for_index, left_out) = identity_for_index(lookup.found, holder);
                    warn_of_identities_left_out(&wallet_id, identity_index, &left_out);

                    if let IdentityForIndex::Taken(found) = for_index {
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

                        let mut wm_guard = self.wallet_manager.write().await;
                        let info_guard = self.current_wallet_info_mut(&mut wm_guard)?;
                        let is_new = info_guard.identity_manager.identity(&identity_id).is_none();
                        let index_taken = info_guard
                            .identity_manager
                            .identity_id_at_index(&wallet_id, identity_index)
                            .is_some_and(|h| h != identity_id);
                        if index_taken {
                            warn_of_identities_left_out(
                                &wallet_id,
                                identity_index,
                                &[found.key_type],
                            );
                        } else {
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
                    self.ensure_current_generation().await?;
                }
            }
        }

        Ok(discovered)
    }

    /// Record and best-effort persist a scan verdict while this wallet generation is still live.
    pub(crate) async fn publish_scan_verdict(&self, verdict: IdentityScanStateEntry) -> bool {
        let wallet_id = self.wallet_id;
        let mut wm = self.wallet_manager.write().await;
        let Ok(info) = self.current_wallet_info_mut(&mut wm) else {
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
        let changeset = PlatformWalletChangeSet {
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

#[derive(Default)]
struct ScanTally {
    consecutive_misses: u32,
    failed_probes: u32,
    failed_indices: Vec<u32>,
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

    fn record_miss(&mut self) {
        self.consecutive_misses += 1;
    }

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

    fn verdict(&self, probed_from: u32, probed_through: u32) -> IdentityScanStateEntry {
        let unanswered = self.unanswered_indices();
        if unanswered.is_empty() {
            IdentityScanStateEntry::completed(probed_from, probed_through)
        } else {
            IdentityScanStateEntry::incomplete(probed_from, probed_through, unanswered)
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
mod tests {
    use std::collections::BTreeMap;
    use std::error::Error as _;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use dash_sdk::SdkBuilder;
    use dpp::dashcore::crypto::ecdsa::EcdsaPublicKey;
    use dpp::identity::accessors::IdentityGettersV0;
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
    use dpp::identity::identity_public_key::methods::hash::IdentityPublicKeyHashMethodsV0;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::v0::IdentityV0;
    use dpp::identity::{Identity, IdentityPublicKey, KeyID, KeyType, Purpose, SecurityLevel};
    use dpp::platform_value::BinaryData;
    use dpp::prelude::Identifier;
    use dpp::util::hash::ripemd160_sha256;
    use key_wallet::mnemonic::Mnemonic;
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;
    use key_wallet::Network;
    use zeroize::Zeroizing;

    use super::super::identity_handle::{
        derive_identity_key_from_seed, derive_identity_private_key_from_seed,
    };
    use super::super::master_key_lookup::test_support::{
        bip32_identity, expect_index_lookups, expect_one_index_lookup, post_quantum_identity,
        restored_wallet,
    };
    use super::super::signing_key::tests::CapturingStore;
    use super::{breadcrumb_decisions, IdentityDiscoveryOptions, PlatformWalletError, ScanTally};
    use crate::changeset::{
        IdentityKeyDerivationIndices, IdentityScanStateEntry, KeyWithBreadcrumb,
    };
    use crate::test_support::doubles::NoopEventHandler;
    use crate::test_support::test_platform_wallet_manager;
    use crate::PlatformWalletManager;

    const TEST_MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon \
         abandon abandon abandon abandon abandon about";
    const WALLET_ID: [u8; 32] = [0xAB; 32];
    const SCAN_SEED: [u8; 64] = [7; 64];

    fn test_seed() -> Zeroizing<[u8; 64]> {
        Mnemonic::from_phrase(TEST_MNEMONIC)
            .expect("mnemonic")
            .to_seed("")
    }

    fn derived_key_data(key_type: KeyType, identity_index: u32, key_index: u32) -> Vec<u8> {
        derive_identity_key_from_seed(
            &test_seed(),
            Network::Testnet,
            key_type,
            identity_index,
            key_index,
        )
        .expect("derives")
        .public_key_data
    }

    fn auth_key(id: KeyID, key_type: KeyType, data: Vec<u8>) -> IdentityPublicKey {
        IdentityPublicKeyV0 {
            id,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::HIGH,
            key_type,
            data: BinaryData::new(data),
            ..Default::default()
        }
        .into()
    }

    fn identity_with_keys(keys: Vec<IdentityPublicKey>) -> Identity {
        IdentityV0 {
            id: Identifier::from([0x42; 32]),
            public_keys: keys.into_iter().map(|k| (k.id(), k)).collect(),
            balance: 0,
            revision: 0,
        }
        .into()
    }

    fn seed_candidates(
        identity: &Identity,
        identity_index: u32,
    ) -> BTreeMap<KeyID, Zeroizing<Vec<u8>>> {
        identity
            .public_keys()
            .iter()
            .filter_map(|(kid, k)| {
                derive_identity_private_key_from_seed(
                    &test_seed(),
                    Network::Testnet,
                    k.key_type(),
                    identity_index,
                    *kid,
                )
                .ok()
                .map(|pk| (*kid, pk))
            })
            .collect()
    }

    fn by_id(decisions: &[KeyWithBreadcrumb]) -> BTreeMap<KeyID, &KeyWithBreadcrumb> {
        decisions.iter().map(|d| (d.key.id(), d)).collect()
    }

    fn run_scan(
        gap_limit: u32,
        outcomes: impl IntoIterator<Item = Result<Option<()>, ()>>,
    ) -> ScanTally {
        let mut tally = ScanTally::default();
        for (i, outcome) in outcomes.into_iter().enumerate() {
            if !tally.should_continue(gap_limit) {
                break;
            }
            match outcome {
                Ok(Some(())) => tally.record_sighting(),
                Ok(None) => tally.record_miss(),
                Err(()) => tally.record_failure(
                    i as u32,
                    dash_sdk::Error::Generic("dapi unreachable".into()),
                ),
            }
        }
        tally
    }

    #[test]
    fn should_compute_breadcrumbs_for_bip32_pq_ml_kem_p384_bls_and_dpp_parity() {
        let id0 = identity_with_keys(
            (0u32..5)
                .map(|i| {
                    auth_key(
                        i,
                        KeyType::ECDSA_SECP256K1,
                        derived_key_data(KeyType::ECDSA_SECP256K1, 0, i),
                    )
                })
                .collect(),
        );
        let d0 = breadcrumb_decisions(
            &id0,
            0,
            WALLET_ID,
            Network::Testnet,
            &seed_candidates(&id0, 0),
        );
        assert_eq!(d0.len(), 5);
        assert!(d0
            .iter()
            .all(|d| d.breadcrumb == Some((WALLET_ID, 0, d.key.id()))));

        let idx = 1u32;
        let pq_id = identity_with_keys(vec![
            auth_key(
                0,
                KeyType::ECDSA_SECP256K1,
                derived_key_data(KeyType::ECDSA_SECP256K1, idx, 0),
            ),
            auth_key(
                1,
                KeyType::ML_DSA_65,
                derived_key_data(KeyType::ML_DSA_65, idx, 1),
            ),
            auth_key(
                2,
                KeyType::SLH_DSA_SHA2_128S,
                derived_key_data(KeyType::SLH_DSA_SHA2_128S, idx, 2),
            ),
            auth_key(
                3,
                KeyType::ML_DSA_65_HASH256,
                derived_key_data(KeyType::ML_DSA_65_HASH256, idx, 3),
            ),
            auth_key(
                4,
                KeyType::ML_DSA_44,
                derived_key_data(KeyType::ML_DSA_44, idx, 4),
            ),
            auth_key(
                5,
                KeyType::ML_DSA_65,
                derived_key_data(KeyType::ML_DSA_65, idx, 9),
            ),
        ]);
        let dec = breadcrumb_decisions(
            &pq_id,
            idx,
            WALLET_ID,
            Network::Testnet,
            &seed_candidates(&pq_id, idx),
        );
        let map = by_id(&dec);
        for kid in 0..5 {
            assert_eq!(map[&kid].breadcrumb, Some((WALLET_ID, idx, kid)));
        }
        assert_eq!(map[&5].breadcrumb, None);

        let key_of = |id: KeyID, purpose: Purpose, kt: KeyType, slot: u32| {
            IdentityPublicKeyV0 {
                id,
                purpose,
                security_level: SecurityLevel::MEDIUM,
                key_type: kt,
                data: derived_key_data(kt, idx, slot).into(),
                ..Default::default()
            }
            .into()
        };
        let other_id = identity_with_keys(vec![
            key_of(0, Purpose::ENCRYPTION, KeyType::ML_KEM_768, 0),
            key_of(1, Purpose::DECRYPTION, KeyType::ML_KEM_1024, 1),
            key_of(2, Purpose::AUTHENTICATION, KeyType::ECDSA_P384, 2),
            key_of(3, Purpose::TRANSFER, KeyType::ML_DSA_65_ECDSA_P384, 3),
            key_of(4, Purpose::AUTHENTICATION, KeyType::ECDSA_P384, 9),
        ]);
        let dec = breadcrumb_decisions(
            &other_id,
            idx,
            WALLET_ID,
            Network::Testnet,
            &seed_candidates(&other_id, idx),
        );
        let map = by_id(&dec);
        for kid in 0..4 {
            assert_eq!(map[&kid].breadcrumb, Some((WALLET_ID, idx, kid)));
        }
        assert_eq!(map[&4].breadcrumb, None);

        let bls_id = identity_with_keys(vec![auth_key(
            0,
            KeyType::BLS12_381,
            derived_key_data(KeyType::ECDSA_SECP256K1, 0, 0),
        )]);
        let cands = seed_candidates(&bls_id, 0);
        assert!(
            cands.is_empty()
                && breadcrumb_decisions(&bls_id, 0, WALLET_ID, Network::Testnet, &cands)[0]
                    .breadcrumb
                    .is_none()
        );

        let uncomp = |c: Vec<u8>| {
            EcdsaPublicKey::from_bytes(&c)
                .unwrap()
                .to_uncompressed()
                .to_vec()
        };
        let cases = vec![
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
            (
                auth_key(
                    4,
                    KeyType::ECDSA_SECP256K1,
                    uncomp(derived_key_data(KeyType::ECDSA_SECP256K1, 0, 4)),
                ),
                true,
            ),
            (
                auth_key(
                    5,
                    KeyType::ECDSA_SECP256K1,
                    uncomp(derived_key_data(KeyType::ECDSA_SECP256K1, 9, 9)),
                ),
                false,
            ),
        ];
        let id = identity_with_keys(cases.iter().map(|(k, _)| k.clone()).collect());
        let dec = breadcrumb_decisions(
            &id,
            0,
            WALLET_ID,
            Network::Testnet,
            &seed_candidates(&id, 0),
        );
        let map = by_id(&dec);
        for (on_chain_key, expected) in &cases {
            let cand = derive_identity_key_from_seed(
                &test_seed(),
                Network::Testnet,
                on_chain_key.key_type(),
                0,
                on_chain_key.id(),
            )
            .unwrap();
            let dpp_ok = on_chain_key
                .validate_private_key_slice(&cand.private_key, Network::Testnet)
                .unwrap_or(false);
            assert_eq!(
                (map[&on_chain_key.id()].breadcrumb.is_some(), dpp_ok),
                (*expected, *expected),
                "key {}",
                on_chain_key.id()
            );
            if on_chain_key.data().len() == cand.public_key_data.len() {
                assert_eq!(
                    cand.public_key_data.as_slice() == on_chain_key.data().as_slice(),
                    dpp_ok
                );
            }
        }
    }

    #[test]
    fn scan_tally_trustworthiness_verdicts_and_local_faults() {
        let unr = run_scan(5, [Err(()), Err(()), Err(()), Err(()), Err(())]);
        assert!((unr.failed_probes, unr.identities_seen) == (5, 0) && !unr.is_trustworthy());
        assert!(
            !unr.verdict(0, 5).complete && unr.verdict(0, 5).failed_indices == vec![0, 1, 2, 3, 4]
        );

        let part = run_scan(5, [Ok(Some(())), Err(()), Ok(None), Ok(None), Ok(None)]);
        assert!(
            part.is_trustworthy()
                && !part.verdict(0, 5).complete
                && part.verdict(0, 5).failed_indices == vec![1]
                && part.verdict(0, 5).probed_through == 5
        );

        let comp = run_scan(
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
        assert!(comp.verdict(0, 6).complete && comp.verdict(0, 6).failed_indices.is_empty());

        let empty = run_scan(5, [Ok(None); 5]);
        assert!(empty.failed_probes == 0 && empty.is_trustworthy());

        let rescan = run_scan(
            5,
            [Ok(Some(())), Err(()), Err(()), Err(()), Err(()), Err(())],
        );
        assert!(rescan.identities_seen == 1 && rescan.failed_probes > 0 && rescan.is_trustworthy());

        let reset = run_scan(3, [Ok(None), Ok(None), Ok(Some(())), Ok(None), Ok(None)]);
        assert!(
            (reset.identities_seen, reset.consecutive_misses) == (1, 2) && reset.should_continue(3)
        );

        let stopped = run_scan(3, [Err(()), Err(()), Err(()), Err(()), Err(())]);
        assert!(!stopped.should_continue(3) && stopped.failed_probes == 3);

        let err = run_scan(2, [Err(()), Err(())]).into_incomplete_error(0, 2);
        assert!(
            matches!(&err, PlatformWalletError::IdentityDiscoveryIncomplete { start_index: 0, probed: 2, failed_probes: 2, source } if matches!(**source, dash_sdk::Error::Generic(_)))
        );
        assert!(err.source().is_some() && err.to_string().contains("dapi unreachable"));

        let mut aborted = run_scan(5, [Ok(Some(())), Ok(None)]);
        aborted.record_local_fault(2);
        let v = aborted.verdict(0, 3);
        assert!(!v.complete && v.failed_indices == vec![2] && v.probed_through == 3);

        let mut merged = run_scan(5, [Ok(Some(())), Err(()), Ok(None)]);
        merged.record_local_fault(3);
        let v = merged.verdict(0, 4);
        assert!(!v.complete && v.failed_indices == vec![1, 3] && merged.failed_probes == 1);

        let mut dedup = run_scan(5, [Err(())]);
        dedup.record_local_fault(0);
        assert_eq!(dedup.verdict(0, 1).failed_indices, vec![0]);
    }

    #[tokio::test]
    async fn should_record_local_faults_and_ignore_spent_enrichment_deadline() {
        let (manager, wallet_id) = test_platform_wallet_manager().await;
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        assert!(!wallet.state().await.wallet().has_seed());
        manager
            .wallet_manager
            .write()
            .await
            .get_wallet_info_mut(&wallet_id)
            .unwrap()
            .identity_manager
            .record_identity_scan(wallet_id, IdentityScanStateEntry::completed(0, 9));
        assert!(!manager
            .wallet_manager
            .read()
            .await
            .get_wallet_info(&wallet_id)
            .unwrap()
            .identity_manager
            .identity_scan_is_incomplete(&wallet_id));

        let err = wallet
            .identity()
            .discover(IdentityDiscoveryOptions {
                start_index: Some(0),
                gap_limit: 5,
            })
            .await
            .expect_err("seedless wallet fails");
        assert!(
            !matches!(err, PlatformWalletError::IdentityDiscoveryIncomplete { .. }),
            "{err:?}"
        );
        {
            let wm = manager.wallet_manager.read().await;
            let info = wm.get_wallet_info(&wallet_id).unwrap();
            let v = info
                .identity_manager
                .identity_scan_state(&wallet_id)
                .expect("verdict");
            assert!(
                !v.complete
                    && v.failed_indices == vec![0]
                    && info
                        .identity_manager
                        .identity_scan_is_incomplete(&wallet_id)
            );
        }

        let spent = Instant::now() - Duration::from_secs(1);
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
        let v = wm
            .get_wallet_info(&wallet_id)
            .unwrap()
            .identity_manager
            .identity_scan_state(&wallet_id)
            .expect("verdict");
        assert!(v.probed_from == 0 && v.probed_through > 0);
    }

    #[tokio::test]
    async fn should_discover_pq_and_secp256k1_identities_and_handle_incomplete_rescan_and_generation(
    ) {
        let (pq0, bip1, bip0) = (
            post_quantum_identity(&SCAN_SEED, Network::Testnet, 0, 0x65),
            bip32_identity(&SCAN_SEED, Network::Testnet, 1, 0x01),
            bip32_identity(&SCAN_SEED, Network::Testnet, 0, 0x01),
        );

        // 1. Discover PQ + secp256k1 identities & persist key derivation indices
        let mut sdk = SdkBuilder::new_mock().build().unwrap();
        expect_index_lookups(
            &mut sdk,
            &SCAN_SEED,
            Network::Testnet,
            0,
            &[(KeyType::ML_DSA_65, pq0.clone())],
        )
        .await;
        expect_index_lookups(
            &mut sdk,
            &SCAN_SEED,
            Network::Testnet,
            1,
            &[(KeyType::ECDSA_SECP256K1, bip1.clone())],
        )
        .await;
        for empty in [2, 3] {
            expect_index_lookups(&mut sdk, &SCAN_SEED, Network::Testnet, empty, &[]).await;
        }
        let (wallet, store) = restored_wallet(sdk, &SCAN_SEED, Network::Testnet).await;
        let wid = wallet.wallet_id();
        let found = wallet
            .identity()
            .discover_from_seed(
                IdentityDiscoveryOptions {
                    start_index: None,
                    gap_limit: 2,
                },
                &SCAN_SEED,
            )
            .await
            .unwrap();
        assert_eq!(
            found.iter().map(|i| i.id()).collect::<Vec<_>>(),
            vec![pq0.id(), bip1.id()]
        );
        {
            let wm = wallet.identity().wallet_manager.read().await;
            let mgr = &wm.get_wallet_info(&wid).unwrap().identity_manager;
            assert_eq!(
                (
                    mgr.identity_id_at_index(&wid, 0),
                    mgr.identity_id_at_index(&wid, 1)
                ),
                (Some(pq0.id()), Some(bip1.id()))
            );
            let v = mgr.identity_scan_state(&wid).unwrap();
            assert!(v.complete && (v.probed_from, v.probed_through) == (0, 4));
        }
        let stored = store.take();
        let upserts: BTreeMap<_, _> = stored
            .iter()
            .filter_map(|cs| cs.identity_keys.as_ref())
            .flat_map(|k| k.upserts.iter())
            .collect();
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
        assert_eq!(
            upserts[&(bip1.id(), 0)].derivation_indices,
            Some(IdentityKeyDerivationIndices {
                identity_index: 1,
                key_index: 0
            })
        );

        // 2. Unanswered lookup marks index incomplete
        let mut sdk = SdkBuilder::new_mock().build().unwrap();
        expect_one_index_lookup(
            &mut sdk,
            &SCAN_SEED,
            Network::Testnet,
            0,
            KeyType::ECDSA_SECP256K1,
            None,
        )
        .await;
        let (w2, _) = restored_wallet(sdk, &SCAN_SEED, Network::Testnet).await;
        let res = w2
            .identity()
            .discover_from_seed(
                IdentityDiscoveryOptions {
                    start_index: Some(0),
                    gap_limit: 1,
                },
                &SCAN_SEED,
            )
            .await;
        assert!(
            matches!(
                res,
                Err(PlatformWalletError::IdentityDiscoveryIncomplete {
                    failed_probes: 1,
                    ..
                })
            ),
            "{res:?}"
        );
        let v = w2
            .identity()
            .wallet_manager
            .read()
            .await
            .get_wallet_info(&w2.wallet_id())
            .unwrap()
            .identity_manager
            .identity_scan_state(&w2.wallet_id())
            .unwrap()
            .clone();
        assert!(!v.complete && v.failed_indices == vec![0]);

        // 3. Rescan preserves already-held identity at index 0
        let mut sdk = SdkBuilder::new_mock().build().unwrap();
        expect_index_lookups(
            &mut sdk,
            &SCAN_SEED,
            Network::Testnet,
            0,
            &[
                (KeyType::ML_DSA_65, pq0.clone()),
                (KeyType::ECDSA_SECP256K1, bip0.clone()),
            ],
        )
        .await;
        expect_index_lookups(&mut sdk, &SCAN_SEED, Network::Testnet, 1, &[]).await;
        let (w3, _) = restored_wallet(sdk, &SCAN_SEED, Network::Testnet).await;
        w3.identity()
            .wallet_manager
            .write()
            .await
            .get_wallet_info_mut(&w3.wallet_id())
            .unwrap()
            .identity_manager
            .add_identity_unstored(bip0.clone(), 0, w3.wallet_id())
            .unwrap();
        assert!(w3
            .identity()
            .discover_from_seed(
                IdentityDiscoveryOptions {
                    start_index: Some(0),
                    gap_limit: 1
                },
                &SCAN_SEED
            )
            .await
            .unwrap()
            .is_empty());
        {
            let wm = w3.identity().wallet_manager.read().await;
            let mgr = &wm
                .get_wallet_info(&w3.wallet_id())
                .unwrap()
                .identity_manager;
            assert!(
                mgr.identity_id_at_index(&w3.wallet_id(), 0) == Some(bip0.id())
                    && mgr.identity(&pq0.id()).is_none()
                    && mgr.identity_scan_state(&w3.wallet_id()).unwrap().complete
            );
        }

        // 4. Identity found even when sibling lookup went unanswered
        let mut sdk = SdkBuilder::new_mock().build().unwrap();
        expect_one_index_lookup(
            &mut sdk,
            &SCAN_SEED,
            Network::Testnet,
            0,
            KeyType::ECDSA_SECP256K1,
            Some(bip0.clone()),
        )
        .await;
        expect_index_lookups(&mut sdk, &SCAN_SEED, Network::Testnet, 1, &[]).await;
        let (w4, _) = restored_wallet(sdk, &SCAN_SEED, Network::Testnet).await;
        let found = w4
            .identity()
            .discover_from_seed(
                IdentityDiscoveryOptions {
                    start_index: Some(0),
                    gap_limit: 1,
                },
                &SCAN_SEED,
            )
            .await
            .unwrap();
        assert_eq!(
            found.iter().map(|i| i.id()).collect::<Vec<_>>(),
            vec![bip0.id()]
        );
        {
            let wm = w4.identity().wallet_manager.read().await;
            let mgr = &wm
                .get_wallet_info(&w4.wallet_id())
                .unwrap()
                .identity_manager;
            assert!(
                mgr.identity_id_at_index(&w4.wallet_id(), 0) == Some(bip0.id())
                    && mgr.identity_scan_state(&w4.wallet_id()).unwrap().complete
            );
        }

        // 5. Stale generation handle refuses to write scan into recreated wallet
        let mut sdk = SdkBuilder::new_mock().build().unwrap();
        expect_index_lookups(
            &mut sdk,
            &SCAN_SEED,
            Network::Testnet,
            0,
            &[(KeyType::ML_DSA_65, pq0.clone())],
        )
        .await;
        expect_index_lookups(&mut sdk, &SCAN_SEED, Network::Testnet, 1, &[]).await;
        let store = Arc::new(CapturingStore::default());
        let manager =
            PlatformWalletManager::new(Arc::new(sdk), store.clone(), Arc::new(NoopEventHandler));
        let create = || {
            manager.create_wallet_from_seed_bytes(
                Network::Testnet,
                &SCAN_SEED,
                WalletAccountCreationOptions::Default,
                Some(0),
            )
        };
        let stale = create().await.unwrap().identity().clone();
        let wid = stale.wallet_id;
        manager.remove_wallet(&wid).await.unwrap();
        let replacement = create().await.unwrap();
        assert_eq!(replacement.wallet_id(), wid);
        store.take();

        assert!(matches!(
            stale
                .discover_from_seed(
                    IdentityDiscoveryOptions {
                        start_index: Some(0),
                        gap_limit: 1
                    },
                    &SCAN_SEED
                )
                .await,
            Err(PlatformWalletError::WalletNotFound(_))
        ));
        assert!(
            !stale
                .publish_scan_verdict(IdentityScanStateEntry::completed(0, 1))
                .await
        );
        let wm = replacement.identity().wallet_manager.read().await;
        let mgr = &wm.get_wallet_info(&wid).unwrap().identity_manager;
        assert!(mgr.identity(&pq0.id()).is_none() && mgr.identity_scan_state(&wid).is_none());
        assert!(store
            .take()
            .iter()
            .all(|cs| cs.identity_scan_state.is_none()
                && cs.identities.is_none()
                && cs.identity_keys.is_none()));
    }
}
