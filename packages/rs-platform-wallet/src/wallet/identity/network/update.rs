//! Mutate an identity's public-key set.

use async_trait::async_trait;
use dpp::address_funds::AddressWitness;
use dpp::identity::accessors::IdentityGettersV0;

use dpp::identity::accessors::IdentitySettersV0;
use dpp::identity::identity_public_key::accessors::v0::{
    IdentityPublicKeyGettersV0, IdentityPublicKeySettersV0,
};
use dpp::identity::identity_public_key::methods::hash::IdentityPublicKeyHashMethodsV0;
use dpp::identity::Identity;
use dpp::identity::{IdentityPublicKey, KeyID, Purpose};
use dpp::platform_value::BinaryData;
use dpp::prelude::Identifier;
use dpp::ProtocolError;
use std::future::ready;
use std::time::{SystemTime, UNIX_EPOCH};

use dpp::identity::signer::Signer;

use dash_sdk::platform::transition::put_settings::PutSettings;

use crate::changeset::{KeyWithBreadcrumb, PersistenceError};
use crate::error::{as_identity_revision_invalid, PlatformWalletError};
use crate::wallet::identity::state::{check_keys_can_be_disabled, KeyDisableRefusal};

use super::key_selection::WALLET_SIGNING_KEY_TYPES;
use super::signing_key::{
    master_signing_key, reports_key_unavailable, SigningAttempts, MASTER_SIGNING_LEVELS,
};
use super::*;
use crate::wallet::identity::crypto::takes_a_derivation_breadcrumb;

// Borrowed-signer adapter — see `dpns.rs` for the same pattern.
pub(super) struct SignerRef<'a, S: ?Sized>(pub(super) &'a S);

impl<'a, S: ?Sized> std::fmt::Debug for SignerRef<'a, S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SignerRef")
    }
}

#[async_trait]
impl<'a, K, S> Signer<K> for SignerRef<'a, S>
where
    K: Send + Sync,
    S: Signer<K> + ?Sized + Send + Sync,
{
    async fn sign(&self, key: &K, data: &[u8]) -> Result<BinaryData, ProtocolError> {
        self.0.sign(key, data).await
    }

    async fn sign_create_witness(
        &self,
        key: &K,
        data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        self.0.sign_create_witness(key, data).await
    }

    fn can_sign_with(&self, key: &K) -> bool {
        self.0.can_sign_with(key)
    }
}

impl IdentityWallet {
    /// Whether this wallet lets an identity update that only disables
    /// `disable_public_keys` of the managed identity `identity_id` through:
    /// the inner `Err` is the [`KeyDisableRefusal`] — the last valid
    /// authentication key of a security level (DIP-11), or the last enabled
    /// TRANSFER key able to sign, of a type no emergency switch stops as the SDK
    /// last read them ([`dash_sdk::Sdk::stopped_key_types`]).
    ///
    /// Checks the cached identity. [`Self::update_identity_with_external_signer`]
    /// refreshes the identity from Platform and rechecks the same rule before
    /// reserving a nonce or signing. It also counts replacement keys that
    /// the submission adds. Both checks exclude authentication keys with an
    /// expiry from the remaining keys.
    ///
    /// The outer `Err` is a wallet failure: the wallet or the identity is not
    /// loaded.
    pub async fn check_keys_can_be_disabled(
        &self,
        identity_id: &Identifier,
        disable_public_keys: &[KeyID],
    ) -> Result<Result<(), KeyDisableRefusal>, PlatformWalletError> {
        let wm = self.wallet_manager.read().await;
        let info = wm.get_wallet_info(&self.wallet_id).ok_or_else(|| {
            PlatformWalletError::WalletNotFound(
                "Wallet info not found in wallet manager".to_string(),
            )
        })?;
        let managed = info
            .identity_manager
            .identity(identity_id)
            .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))?;
        Ok(check_keys_can_be_disabled(
            &managed.identity,
            &[],
            disable_public_keys,
            self.sdk.protocol_version_info().verified_version,
            &self.sdk.stopped_key_types(),
            self.sdk.version(),
        ))
    }

    /// Update an identity using an externally-supplied signer.
    pub async fn update_identity_with_external_signer<S>(
        &self,
        identity_id: &Identifier,
        add_public_keys: Vec<IdentityPublicKey>,
        disable_public_keys: Vec<u32>,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<(), PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        use dash_sdk::platform::transition::broadcast::BroadcastStateTransition;
        use dpp::state_transition::identity_update_transition::methods::IdentityUpdateTransitionMethodsV0;
        use dpp::state_transition::identity_update_transition::IdentityUpdateTransition;
        use dpp::state_transition::proof_result::StateTransitionProofResult;

        self.refresh_identity(identity_id).await?;

        let (mut identity, identity_index) = {
            let wm = self.wallet_manager.read().await;
            let info = wm.get_wallet_info(&self.wallet_id).ok_or_else(|| {
                PlatformWalletError::WalletNotFound(
                    "Wallet info not found in wallet manager".to_string(),
                )
            })?;
            let manager = &info.identity_manager;
            let identity = manager
                .identity(identity_id)
                .map(|m| m.identity.clone())
                .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))?;
            let index = manager.identity_index(identity_id);
            (identity, index)
        };

        // The added keys are checked against the identity as the network holds it now,
        // refreshed above: a plan made from an older view (another device added a key since,
        // or an earlier update that landed without its confirmation already added this one)
        // is refused before anything is signed, and nothing is sent. check_tx does not read
        // the identity's keys, so Platform would find it only in a block, in validation or
        // when the write fails, depending on the keys and the protocol version.
        refuse_keys_the_identity_already_holds(&identity, &add_public_keys)?;

        // Refuse a disable this wallet does not allow before fetching a nonce
        // or signing anything.
        check_keys_can_be_disabled(
            &identity,
            &add_public_keys,
            &disable_public_keys,
            self.sdk.protocol_version_info().verified_version,
            &self.sdk.stopped_key_types(),
            self.sdk.version(),
        )?;

        let transition_revision = update_revision(identity_id, identity.revision())?;
        identity.set_revision(transition_revision);

        let signer = &SigningAttempts::new(signer);
        let select_master_key = || -> Result<IdentityPublicKey, PlatformWalletError> {
            master_signing_key(&identity, signer, &self.sdk.stopped_key_types())?
                .cloned()
                .ok_or_else(|| PlatformWalletError::NoUsableSigningKey {
                    identity_id: *identity_id,
                    purposes: vec![Purpose::AUTHENTICATION],
                    security_levels: MASTER_SIGNING_LEVELS.to_vec(),
                    key_types: WALLET_SIGNING_KEY_TYPES.to_vec(),
                    transition: "an identity update".to_string(),
                })
        };
        let first_master_key = select_master_key()?;

        // DIP-11 refusal before the nonce is reserved: a refused update is never
        // broadcast, so it must not advance the SDK's nonce cache.
        let identity_nonce = self
            .sdk
            .identity_update_nonce(&identity, &add_public_keys, &disable_public_keys, settings)
            .await?;

        let user_fee_increase = settings
            .and_then(|s| s.user_fee_increase)
            .unwrap_or_default();

        let added_keys_for_local_apply = add_public_keys.clone();
        let disabled_ids_for_local_apply = disable_public_keys.clone();

        let (identity, add_public_keys, disable_public_keys, select_master_key) = (
            &identity,
            &add_public_keys,
            &disable_public_keys,
            &select_master_key,
        );
        let state_transition = signer
            .sign_with_a_usable_key_after(
                first_master_key,
                || ready(select_master_key()),
                |master_key| async move {
                    IdentityUpdateTransition::try_from_identity_with_signer(
                        identity,
                        &master_key.id(),
                        add_public_keys.clone(),
                        disable_public_keys.clone(),
                        identity_nonce,
                        user_fee_increase,
                        &SignerRef(signer),
                        self.sdk.version(),
                        None,
                    )
                    .await
                    .map_err(|e| match e {
                        // The builder's DIP-11 refusal stays typed, as on the
                        // caller-supplied-identity entry point.
                        refusal @ ProtocolError::LastAuthenticationKey(_) => {
                            PlatformWalletError::Sdk(dash_sdk::Error::Protocol(refusal))
                        }
                        e if reports_key_unavailable(&e) => PlatformWalletError::Sdk(e.into()),
                        e => PlatformWalletError::InvalidIdentityData(format!(
                            "Failed to create identity update transition: {}",
                            e
                        )),
                    })
                },
            )
            .await?;

        if let Err(e) = state_transition
            .broadcast_and_wait::<StateTransitionProofResult>(&self.sdk, settings)
            .await
        {
            if e.is_state_transition_result_unconfirmed() {
                return Err(PlatformWalletError::Sdk(e));
            }
            self.take_rejected_revision(identity_id, transition_revision, &e)
                .await;
            return Err(PlatformWalletError::InvalidIdentityData(format!(
                "Failed to broadcast identity update: {}",
                e
            )));
        }

        self.apply_landed_update(
            identity_id,
            identity_index,
            transition_revision,
            added_keys_for_local_apply,
            disabled_ids_for_local_apply,
        )
        .await
    }

    async fn apply_landed_update(
        &self,
        identity_id: &Identifier,
        identity_index: Option<u32>,
        transition_revision: u64,
        added_keys: Vec<IdentityPublicKey>,
        disabled_ids: Vec<u32>,
    ) -> Result<(), PlatformWalletError> {
        let mut wm = self.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&self.wallet_id).ok_or_else(|| {
            PlatformWalletError::WalletNotFound(
                "Wallet info not found in wallet manager".to_string(),
            )
        })?;
        let Some(managed) = info.identity_manager.managed_identity_mut(identity_id) else {
            return Ok(());
        };

        if managed.identity.revision() >= transition_revision {
            let added_ids: Vec<u32> = added_keys.iter().map(|key| key.id()).collect();
            let mut keys: Vec<KeyWithBreadcrumb> = added_keys
                .into_iter()
                .map(|key| KeyWithBreadcrumb {
                    breadcrumb: identity_index
                        .filter(|_| takes_a_derivation_breadcrumb(key.key_type()))
                        .map(|idx| (self.wallet_id, idx, key.id())),
                    key: managed
                        .identity
                        .public_keys()
                        .get(&key.id())
                        .cloned()
                        .unwrap_or(key),
                })
                .collect();
            keys.extend(
                disabled_ids
                    .iter()
                    .filter(|id| !added_ids.contains(id))
                    .filter_map(|id| managed.identity.public_keys().get(id).cloned())
                    .map(|key| KeyWithBreadcrumb {
                        key,
                        breadcrumb: None,
                    }),
            );
            return managed
                .store_keys_with_snapshot(keys, &self.persister)
                .map_err(landed_but_not_stored);
        }

        // The identity is at the transition's revision now, so a
        // subsequent update must not reuse the pre-broadcast value.
        managed.identity.set_revision(transition_revision);

        let added_ids: Vec<u32> = added_keys.iter().map(|key| key.id()).collect();
        let mut keys: Vec<KeyWithBreadcrumb> = added_keys
            .into_iter()
            .map(|key| KeyWithBreadcrumb {
                breadcrumb: identity_index
                    .filter(|_| takes_a_derivation_breadcrumb(key.key_type()))
                    .map(|idx| (self.wallet_id, idx, key.id())),
                key,
            })
            .collect();
        let disabled_at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or_default();
        keys.extend(
            disabled_ids
                .iter()
                .filter(|id| !added_ids.contains(id))
                .filter_map(|id| managed.identity.public_keys().get(id).cloned())
                .map(|mut key| {
                    key.set_disabled_at(disabled_at);
                    KeyWithBreadcrumb {
                        key,
                        breadcrumb: None,
                    }
                }),
        );
        managed
            .store_keys_with_snapshot(keys, &self.persister)
            .map_err(landed_but_not_stored)
    }

    async fn take_rejected_revision(
        &self,
        identity_id: &Identifier,
        transition_revision: u64,
        error: &dash_sdk::Error,
    ) {
        let Some(rejection) = as_identity_revision_invalid(error) else {
            return;
        };
        if rejection.identity_id() != identity_id {
            return;
        }
        let current = *rejection.current_revision();
        let mut wm = self.wallet_manager.write().await;
        let Some(managed) = wm
            .get_wallet_info_mut(&self.wallet_id)
            .and_then(|info| info.identity_manager.managed_identity_mut(identity_id))
        else {
            return;
        };
        let built_from = transition_revision.saturating_sub(1);
        if managed.identity.revision() != built_from || built_from <= current {
            return;
        }
        managed.identity.set_revision(current);
        if let Err(e) = managed.store_keys_with_snapshot(vec![], &self.persister) {
            tracing::error!(
                identity = %identity_id,
                revision = current,
                "identity revision from Drive not persisted: {e}"
            );
        }
    }

    /// Update an identity using an externally-provided identity and signer.
    ///
    /// Builds and sends the update from `identity` as the caller gives it: it neither refreshes
    /// the identity nor refuses a key the identity already holds, so such an update is refused
    /// only by Platform, in a block. [`Self::update_identity_with_external_signer`] (the one the
    /// FFI and the hosts use) does both before anything is signed.
    pub async fn update_identity_with_signer<S: Signer<IdentityPublicKey>>(
        &self,
        identity: &Identity,
        master_key_id: &u32,
        add_public_keys: Vec<IdentityPublicKey>,
        disable_public_keys: Vec<u32>,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<dpp::state_transition::proof_result::StateTransitionProofResult, PlatformWalletError>
    {
        use dash_sdk::platform::transition::broadcast::BroadcastStateTransition;
        use dpp::state_transition::identity_update_transition::methods::IdentityUpdateTransitionMethodsV0;
        use dpp::state_transition::identity_update_transition::IdentityUpdateTransition;

        // DIP-11 refusal before the nonce is reserved, as above.
        check_keys_can_be_disabled(
            identity,
            &add_public_keys,
            &disable_public_keys,
            self.sdk.protocol_version_info().verified_version,
            &self.sdk.stopped_key_types(),
            self.sdk.version(),
        )?;

        let identity_nonce = self
            .sdk
            .identity_update_nonce(identity, &add_public_keys, &disable_public_keys, settings)
            .await?;

        let user_fee_increase = settings
            .and_then(|s| s.user_fee_increase)
            .unwrap_or_default();

        let state_transition = IdentityUpdateTransition::try_from_identity_with_signer(
            identity,
            master_key_id,
            add_public_keys,
            disable_public_keys,
            identity_nonce,
            user_fee_increase,
            signer,
            self.sdk.version(),
            None,
        )
        .await
        .map_err(|e| PlatformWalletError::Sdk(dash_sdk::Error::Protocol(e)))?;

        let result = state_transition
            .broadcast_and_wait(&self.sdk, settings)
            .await?;

        Ok(result)
    }
}

/// Refuses an update that adds a key `identity` cannot take: a key id it already holds, or a
/// key it already holds under another id: the same type and data, or the same hash in
/// another representation (Drive indexes an identity's keys by that hash, so an
/// `ECDSA_HASH160` key carrying the hash of a held `ECDSA_SECP256K1` key is the same key), as
/// [`PlatformWalletError::IdentityUpdateKeysAlreadyHeld`], made before anything was sent.
fn refuse_keys_the_identity_already_holds(
    identity: &Identity,
    add_public_keys: &[IdentityPublicKey],
) -> Result<(), PlatformWalletError> {
    let held = identity.public_keys();
    let held_hashes: Vec<[u8; 20]> = held
        .values()
        .filter_map(|key| key.public_key_hash().ok())
        .collect();
    let key_ids: Vec<KeyID> = add_public_keys
        .iter()
        .filter(|added| {
            held.contains_key(&added.id())
                || held
                    .values()
                    .any(|key| key.key_type() == added.key_type() && key.data() == added.data())
                || added
                    .public_key_hash()
                    .is_ok_and(|hash| held_hashes.contains(&hash))
        })
        .map(|added| added.id())
        .collect();
    if key_ids.is_empty() {
        return Ok(());
    }
    Err(PlatformWalletError::IdentityUpdateKeysAlreadyHeld {
        identity_id: identity.id(),
        key_ids,
    })
}

/// The revision an update of an identity cached at `cached` carries: one
/// above it, refused at the last revision rather than wrapped.
fn update_revision(identity_id: &Identifier, cached: u64) -> Result<u64, PlatformWalletError> {
    cached.checked_add(1).ok_or_else(|| {
        PlatformWalletError::InvalidIdentityData(format!(
            "identity {identity_id} is at the last revision"
        ))
    })
}

/// The error for a landed update the wallet could not store. The update is on Platform and in the
/// cache either way, so the caller must not resubmit it.
fn landed_but_not_stored(e: PersistenceError) -> PlatformWalletError {
    PlatformWalletError::Persistence(format!(
        "identity update landed on Platform and is in the wallet's cache, but the wallet could not \
         store it ({e}); do not resubmit it"
    ))
}

#[cfg(test)]
mod update_revision_tests {
    use super::*;

    #[test]
    fn should_carry_one_above_the_cached_revision() {
        let id = Identifier::from([7u8; 32]);
        assert_eq!(update_revision(&id, 4).unwrap(), 5);
    }

    #[test]
    fn should_refuse_an_identity_at_the_last_revision() {
        let id = Identifier::from([7u8; 32]);
        assert!(matches!(
            update_revision(&id, u64::MAX),
            Err(PlatformWalletError::InvalidIdentityData(_))
        ));
    }
}

#[cfg(test)]
mod update_identity_tests;

#[cfg(test)]
#[path = "lagging_fetch_tests.rs"]
mod lagging_fetch_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{test_platform_wallet_manager_with_sdk, NoopTestPersister};
    use crate::wallet::identity::LastEnabledKeyError;
    use crate::wallet::persister::{NoPlatformPersistence, WalletPersister};
    use crate::wallet::platform_wallet::WalletId;
    use crate::PlatformWallet;
    use dash_sdk::query_types::IdentityNonceFetcher;
    use dashcore::Network;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::key_disable_rule::LastAuthenticationKeyError;
    use dpp::identity::v0::IdentityV0;
    use dpp::identity::{KeyType, SecurityLevel};
    use dpp::version::PlatformVersion;
    use std::collections::BTreeMap;
    use std::sync::Arc;

    /// Signs nothing; holds every key so the MASTER key is selectable.
    #[derive(Debug)]
    struct HoldsEveryKey;

    #[async_trait]
    impl Signer<IdentityPublicKey> for HoldsEveryKey {
        async fn sign(
            &self,
            _key: &IdentityPublicKey,
            _data: &[u8],
        ) -> Result<BinaryData, ProtocolError> {
            Err(ProtocolError::Generic(
                "not signing in this test".to_string(),
            ))
        }

        async fn sign_create_witness(
            &self,
            _key: &IdentityPublicKey,
            _data: &[u8],
        ) -> Result<AddressWitness, ProtocolError> {
            Err(ProtocolError::Generic(
                "not signing in this test".to_string(),
            ))
        }

        fn can_sign_with(&self, _key: &IdentityPublicKey) -> bool {
            true
        }
    }

    /// MASTER 0, CRITICAL 1, HIGH 2: one authentication key per level.
    fn identity() -> Identity {
        let keys = [
            (0, SecurityLevel::MASTER),
            (1, SecurityLevel::CRITICAL),
            (2, SecurityLevel::HIGH),
        ]
        .map(|(id, security_level)| {
            IdentityPublicKey::V0(IdentityPublicKeyV0 {
                id,
                purpose: Purpose::AUTHENTICATION,
                security_level,
                contract_bounds: None,
                key_type: KeyType::ECDSA_SECP256K1,
                read_only: false,
                data: BinaryData::new(vec![id as u8 + 2; 33]),
                disabled_at: None,
            })
        });
        IdentityV0 {
            id: Identifier::from([1; 32]),
            public_keys: keys
                .into_iter()
                .map(|key| (key.id(), key))
                .collect::<BTreeMap<_, _>>(),
            balance: 0,
            revision: 0,
        }
        .into()
    }

    /// A wallet over a mock SDK that answers only the identity fetch the
    /// external-signer entry point refreshes with and the identity-nonce query,
    /// so an update that got past the builder would fail its broadcast with a
    /// different error.
    async fn manager_answering_the_identity_and_its_nonce() -> (
        Arc<crate::PlatformWalletManager<NoopTestPersister>>,
        WalletId,
    ) {
        let mut sdk = dash_sdk::SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .build()
            .expect("mock sdk");
        sdk.mock()
            .expect_fetch(Identifier::from([1; 32]), Some(identity()))
            .await
            .expect("identity expectation");
        sdk.mock()
            .expect_fetch::<IdentityNonceFetcher, Identifier>(
                Identifier::from([1; 32]),
                Some(IdentityNonceFetcher(0)),
            )
            .await
            .expect("nonce expectation");
        test_platform_wallet_manager_with_sdk(sdk).await
    }

    #[tokio::test]
    async fn should_refuse_disabling_the_last_critical_key_before_sending_anything() {
        let (manager, wallet_id) = manager_answering_the_identity_and_its_nonce().await;
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        {
            let persister = WalletPersister::new(wallet_id, Arc::new(NoPlatformPersistence));
            let mut wm = manager.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("wallet info");
            info.identity_manager
                .add_identity(identity(), 0, wallet_id, &persister)
                .expect("add identity");
        }

        let result = wallet
            .identity()
            .update_identity_with_external_signer(
                &Identifier::from([1; 32]),
                vec![],
                vec![1],
                &HoldsEveryKey,
                None,
            )
            .await;
        assert!(
            matches!(
                result,
                Err(PlatformWalletError::Sdk(dash_sdk::Error::Protocol(
                    ProtocolError::LastAuthenticationKey(ref refusal)
                )))
                    if refusal.key_id == 1 && refusal.security_level == SecurityLevel::CRITICAL
            ),
            "{result:?}"
        );
    }

    async fn manager_holding(
        identity: Identity,
    ) -> (
        Arc<crate::PlatformWalletManager<NoopTestPersister>>,
        Arc<crate::wallet::PlatformWallet>,
    ) {
        let mut sdk = dash_sdk::SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .build()
            .expect("mock sdk");
        sdk.mock()
            .expect_fetch(identity.id(), Some(identity.clone()))
            .await
            .expect("identity expectation");
        let (manager, wallet_id) = test_platform_wallet_manager_with_sdk(sdk).await;
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        {
            let persister = WalletPersister::new(wallet_id, Arc::new(NoPlatformPersistence));
            let mut wm = manager.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("wallet info");
            info.identity_manager
                .add_identity(identity, 0, wallet_id, &persister)
                .expect("add identity");
        }
        (manager, wallet)
    }

    #[tokio::test]
    async fn should_judge_a_disable_against_the_managed_identity() {
        let (_manager, wallet) = manager_holding(identity()).await;
        let identity_id = Identifier::from([1; 32]);

        let refused = wallet
            .identity()
            .check_keys_can_be_disabled(&identity_id, &[1])
            .await
            .expect("the identity is loaded");
        assert_eq!(
            refused,
            Err(KeyDisableRefusal::LastAuthenticationKey(
                LastAuthenticationKeyError {
                    key_id: 1,
                    security_level: SecurityLevel::CRITICAL,
                }
            ))
        );
        // CRITICAL 1 cannot replace HIGH 2 under the same-level rule.
        assert_eq!(
            wallet
                .identity()
                .check_keys_can_be_disabled(&identity_id, &[2])
                .await
                .expect("the identity is loaded"),
            Err(KeyDisableRefusal::LastAuthenticationKey(
                LastAuthenticationKeyError {
                    key_id: 2,
                    security_level: SecurityLevel::HIGH,
                }
            ))
        );
    }

    #[tokio::test]
    async fn should_not_count_an_expiring_key_like_the_builder() {
        // The builder reads no clock and counts no key with an expiry, and
        // neither does the verdict: for a disable-only update the two agree.
        let mut identity = identity();
        identity.add_public_key(
            IdentityPublicKey::V0(IdentityPublicKeyV0 {
                id: 3,
                purpose: Purpose::AUTHENTICATION,
                security_level: SecurityLevel::CRITICAL,
                contract_bounds: None,
                key_type: KeyType::ECDSA_SECP256K1,
                read_only: false,
                data: BinaryData::new(vec![5; 33]),
                disabled_at: None,
            })
            .with_limits(None, Some(u64::MAX)),
        );
        let (_manager, wallet) = manager_holding(identity.clone()).await;
        let identity_id = Identifier::from([1; 32]);
        assert_eq!(
            wallet
                .identity()
                .check_keys_can_be_disabled(&identity_id, &[1])
                .await
                .expect("the identity is loaded"),
            Err(KeyDisableRefusal::LastAuthenticationKey(
                LastAuthenticationKeyError {
                    key_id: 1,
                    security_level: SecurityLevel::CRITICAL,
                }
            ))
        );
        // The update path refuses the same disable.
        let result = wallet
            .identity()
            .update_identity_with_signer(&identity, &0, vec![], vec![1], &HoldsEveryKey, None)
            .await;
        assert!(
            matches!(
                result,
                Err(PlatformWalletError::Sdk(dash_sdk::Error::Protocol(
                    ProtocolError::LastAuthenticationKey(_)
                )))
            ),
            "{result:?}"
        );
    }

    #[tokio::test]
    async fn should_report_an_identity_the_wallet_does_not_hold() {
        let (_manager, wallet) = manager_holding(identity()).await;
        let unknown = Identifier::from([9; 32]);
        let result = wallet
            .identity()
            .check_keys_can_be_disabled(&unknown, &[1])
            .await;
        assert!(
            matches!(result, Err(PlatformWalletError::IdentityNotFound(id)) if id == unknown),
            "{result:?}"
        );
    }

    /// The caller-supplied-identity entry point refuses the same way.
    #[tokio::test]
    async fn should_refuse_disabling_the_last_critical_key_with_a_supplied_identity() {
        let (manager, wallet_id) = manager_answering_the_identity_and_its_nonce().await;
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");

        let result = wallet
            .identity()
            .update_identity_with_signer(&identity(), &0, vec![], vec![1], &HoldsEveryKey, None)
            .await;
        assert!(
            matches!(
                result,
                Err(PlatformWalletError::Sdk(dash_sdk::Error::Protocol(
                    ProtocolError::LastAuthenticationKey(ref refusal)
                )))
                    if refusal.key_id == 1 && refusal.security_level == SecurityLevel::CRITICAL
            ),
            "{result:?}"
        );
    }

    fn transfer_key(id: u32) -> IdentityPublicKey {
        IdentityPublicKey::V0(IdentityPublicKeyV0 {
            id,
            purpose: Purpose::TRANSFER,
            security_level: SecurityLevel::CRITICAL,
            contract_bounds: None,
            key_type: KeyType::ECDSA_SECP256K1,
            read_only: false,
            data: BinaryData::new(vec![id as u8 + 2; 33]),
            disabled_at: None,
        })
    }

    #[tokio::test]
    async fn should_judge_the_last_transfer_key_as_wallet_policy() {
        let mut identity = identity();
        identity.add_public_key(transfer_key(3));
        let (_manager, wallet) = manager_holding(identity).await;
        assert_eq!(
            wallet
                .identity()
                .check_keys_can_be_disabled(&Identifier::from([1; 32]), &[3])
                .await
                .expect("the identity is loaded"),
            Err(KeyDisableRefusal::LastEnabledKey(LastEnabledKeyError {
                key_id: 3,
                purpose: Purpose::TRANSFER,
            }))
        );
    }

    /// Both update entry points refuse the last transfer key before reserving
    /// a nonce. The mock SDK answers the managed identity refresh only.
    #[tokio::test]
    async fn should_refuse_disabling_the_last_transfer_key_before_fetching_a_nonce() {
        let mut identity = identity();
        identity.add_public_key(transfer_key(3));
        let (_manager, wallet) = manager_holding(identity.clone()).await;

        let result = wallet
            .identity()
            .update_identity_with_external_signer(
                &Identifier::from([1; 32]),
                vec![],
                vec![3],
                &HoldsEveryKey,
                None,
            )
            .await;
        assert!(
            matches!(
                result,
                Err(PlatformWalletError::LastEnabledKey(ref refusal))
                    if refusal.key_id == 3 && refusal.purpose == Purpose::TRANSFER
            ),
            "{result:?}"
        );

        let result = wallet
            .identity()
            .update_identity_with_signer(&identity, &0, vec![], vec![3], &HoldsEveryKey, None)
            .await;
        assert!(
            matches!(result, Err(PlatformWalletError::LastEnabledKey(_))),
            "{result:?}"
        );
    }

    /// A CRITICAL ML_DSA_65 TRANSFER key: only a network at protocol version 16 holds one.
    fn post_quantum_transfer_key(id: u32) -> IdentityPublicKey {
        IdentityPublicKey::V0(IdentityPublicKeyV0 {
            id,
            purpose: Purpose::TRANSFER,
            security_level: SecurityLevel::CRITICAL,
            contract_bounds: None,
            key_type: KeyType::ML_DSA_65,
            read_only: false,
            data: BinaryData::new(vec![id as u8 + 2; 1952]),
            disabled_at: None,
        })
    }

    /// Signs nothing and counts the attempts; holds every key so the MASTER key is selectable.
    #[derive(Debug, Default)]
    struct CountsSigning(std::sync::atomic::AtomicUsize);

    #[async_trait]
    impl Signer<IdentityPublicKey> for CountsSigning {
        async fn sign(
            &self,
            _key: &IdentityPublicKey,
            _data: &[u8],
        ) -> Result<BinaryData, ProtocolError> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Err(ProtocolError::Generic(
                "not signing in this test".to_string(),
            ))
        }

        async fn sign_create_witness(
            &self,
            _key: &IdentityPublicKey,
            _data: &[u8],
        ) -> Result<AddressWitness, ProtocolError> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Err(ProtocolError::Generic(
                "not signing in this test".to_string(),
            ))
        }

        fn can_sign_with(&self, _key: &IdentityPublicKey) -> bool {
            true
        }
    }

    /// A wallet holding `identity` over a mock SDK pinned at `pinned` (unpinned when `None`)
    /// that has verified `verified` as the network's version when set, answering the identity
    /// fetch with `identity` and its nonce query with `0`.
    async fn manager_answering_at(
        identity: &Identity,
        pinned: Option<u32>,
        verified: Option<u32>,
    ) -> (
        Arc<crate::PlatformWalletManager<NoopTestPersister>>,
        Arc<crate::wallet::PlatformWallet>,
    ) {
        let mut builder = dash_sdk::SdkBuilder::new_mock().with_network(Network::Testnet);
        if let Some(pinned) = pinned {
            builder = builder.with_version(PlatformVersion::get(pinned).expect("a known version"));
        }
        let sdk = builder.build().expect("mock sdk");
        if let Some(verified) = verified {
            sdk.mock_verified_protocol_version(verified)
                .expect("a mock network version");
        }
        manager_answering_with(identity, sdk).await
    }

    /// A wallet holding `identity` over the mock `sdk`, answering the identity fetch with
    /// `identity` and its nonce query with `0`.
    async fn manager_answering_with(
        identity: &Identity,
        mut sdk: dash_sdk::Sdk,
    ) -> (
        Arc<crate::PlatformWalletManager<NoopTestPersister>>,
        Arc<crate::wallet::PlatformWallet>,
    ) {
        sdk.mock()
            .expect_fetch(identity.id(), Some(identity.clone()))
            .await
            .expect("identity expectation");
        sdk.mock()
            .expect_fetch::<IdentityNonceFetcher, Identifier>(
                identity.id(),
                Some(IdentityNonceFetcher(0)),
            )
            .await
            .expect("nonce expectation");
        let (manager, wallet_id) = test_platform_wallet_manager_with_sdk(sdk).await;
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        {
            let persister = WalletPersister::new(wallet_id, Arc::new(NoPlatformPersistence));
            let mut wm = manager.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("wallet info");
            info.identity_manager
                .add_identity(identity.clone(), 0, wallet_id, &persister)
                .expect("add identity");
        }
        (manager, wallet)
    }

    /// An SDK pinned at protocol version 15 that verified a newer network's identity keeps its
    /// sole ML_DSA_65 TRANSFER key: the managed update refuses to disable it before reserving
    /// a nonce or signing anything.
    #[tokio::test]
    async fn should_refuse_disabling_a_sole_post_quantum_transfer_key_on_an_sdk_pinned_below_it() {
        let mut identity = identity();
        identity.add_public_key(post_quantum_transfer_key(3));
        let (_manager, wallet) = manager_answering_at(&identity, Some(15), Some(16)).await;
        assert_eq!(wallet.identity().sdk.version().protocol_version, 15);
        let signer = CountsSigning::default();

        let result = wallet
            .identity()
            .update_identity_with_external_signer(&identity.id(), vec![], vec![3], &signer, None)
            .await;

        assert!(
            matches!(
                result,
                Err(PlatformWalletError::LastEnabledKey(ref refusal))
                    if refusal.key_id == 3 && refusal.purpose == Purpose::TRANSFER
            ),
            "{result:?}"
        );
        assert_eq!(signer.0.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert_eq!(next_nonce_without_bump(&wallet).await, 0);
    }

    /// MASTER 0, CRITICAL 1 and HIGH 2 authentication keys, a CRITICAL ECDSA TRANSFER key 3
    /// and a CRITICAL ML_DSA_65 TRANSFER key 4.
    fn identity_with_mixed_transfer_keys() -> Identity {
        let mut identity = identity();
        identity.add_public_key(IdentityPublicKey::V0(IdentityPublicKeyV0 {
            id: 3,
            purpose: Purpose::TRANSFER,
            security_level: SecurityLevel::CRITICAL,
            contract_bounds: None,
            key_type: KeyType::ECDSA_SECP256K1,
            read_only: false,
            data: BinaryData::new(vec![5; 33]),
            disabled_at: None,
        }));
        identity.add_public_key(post_quantum_transfer_key(4));
        identity
    }

    /// Disabling TRANSFER key 3 of `identity` through the cached check and both update paths
    /// of `wallet`: refused as the last TRANSFER key able to sign, with nothing signed and no
    /// nonce taken, when `refused`; otherwise allowed, each update reaching signing.
    async fn assert_disabling_transfer_key_3(
        wallet: &PlatformWallet,
        identity: &Identity,
        refused: bool,
    ) {
        let cached = wallet
            .identity()
            .check_keys_can_be_disabled(&identity.id(), &[3])
            .await
            .expect("the identity is loaded");
        let managed_signer = CountsSigning::default();
        let managed = wallet
            .identity()
            .update_identity_with_external_signer(
                &identity.id(),
                vec![],
                vec![3],
                &managed_signer,
                None,
            )
            .await;
        let supplied_signer = CountsSigning::default();
        let supplied = wallet
            .identity()
            .update_identity_with_signer(identity, &0, vec![], vec![3], &supplied_signer, None)
            .await;
        let signed = |signer: &CountsSigning| signer.0.load(std::sync::atomic::Ordering::SeqCst);
        if refused {
            assert_eq!(
                cached,
                Err(KeyDisableRefusal::LastEnabledKey(LastEnabledKeyError {
                    key_id: 3,
                    purpose: Purpose::TRANSFER,
                }))
            );
            for (path, result, signer) in [
                ("managed", &managed.map(drop), &managed_signer),
                ("supplied", &supplied.map(drop), &supplied_signer),
            ] {
                assert!(
                    matches!(
                        result,
                        Err(PlatformWalletError::LastEnabledKey(refusal))
                            if refusal.key_id == 3 && refusal.purpose == Purpose::TRANSFER
                    ),
                    "{path}: {result:?}"
                );
                assert_eq!(signed(signer), 0, "{path}");
            }
            assert_eq!(next_nonce_without_bump(wallet).await, 0);
        } else {
            assert_eq!(cached, Ok(()));
            for (path, result, signer) in [
                ("managed", &managed.map(drop), &managed_signer),
                ("supplied", &supplied.map(drop), &supplied_signer),
            ] {
                assert!(
                    !matches!(result, Err(PlatformWalletError::LastEnabledKey(_))),
                    "{path}: {result:?}"
                );
                assert!(signed(signer) > 0, "{path}: {result:?}");
            }
        }
    }

    /// On an SDK at protocol version 16, an ML_DSA_65 TRANSFER key replaces the ECDSA one
    /// being disabled only while no emergency switch stops its type, as the SDK last read the
    /// switches: the cached check and both update paths agree, with the switch on and off.
    #[tokio::test]
    async fn should_judge_a_post_quantum_replacement_transfer_key_by_its_emergency_switch() {
        let identity = identity_with_mixed_transfer_keys();
        for switched_off in [true, false] {
            let sdk = if switched_off {
                super::super::signing_key::tests::sdk_stopping(KeyType::ML_DSA_65).await
            } else {
                dash_sdk::SdkBuilder::new_mock()
                    .with_version(PlatformVersion::get(16).expect("protocol version 16"))
                    .build()
                    .expect("mock sdk")
            };
            assert!(sdk.version().protocol_version >= 16);
            let (_manager, wallet) = manager_answering_with(&identity, sdk).await;
            assert_disabling_transfer_key_3(&wallet, &identity, switched_off).await;
        }
    }

    /// An SDK pinned at protocol version 15 is refused the read of the emergency switches of the
    /// version 16 network it verified (the protocol gate refuses a request an SDK pinned below
    /// its version needs; this mock does not enforce the gate, so the test does not read), so
    /// it knows of no stopped key type even while a switch stops ML_DSA_65. It does not count
    /// the ML_DSA_65 TRANSFER key as a replacement: the cached check and both update paths
    /// refuse to disable the ECDSA one.
    #[tokio::test]
    async fn should_not_count_a_post_quantum_replacement_transfer_key_on_an_sdk_pinned_below_the_switches(
    ) {
        let identity = identity_with_mixed_transfer_keys();
        let (_manager, wallet) = manager_answering_at(&identity, Some(15), Some(16)).await;
        assert_eq!(wallet.identity().sdk.version().protocol_version, 15);
        assert!(wallet.identity().sdk.stopped_key_types().is_empty());
        assert_disabling_transfer_key_3(&wallet, &identity, true).await;
    }

    /// The supplied-identity update refuses the same disable of a protocol version 16
    /// identity on an SDK that has not learned the network's version yet.
    #[tokio::test]
    async fn should_refuse_disabling_a_sole_post_quantum_transfer_key_of_a_supplied_identity_before_version_discovery(
    ) {
        let mut identity = identity();
        identity.add_public_key(post_quantum_transfer_key(3));
        let (_manager, wallet) = manager_answering_at(&identity, None, None).await;
        assert!(wallet.identity().sdk.version().protocol_version < 16);
        let signer = CountsSigning::default();

        let result = wallet
            .identity()
            .update_identity_with_signer(&identity, &0, vec![], vec![3], &signer, None)
            .await;

        assert!(
            matches!(
                result,
                Err(PlatformWalletError::LastEnabledKey(ref refusal))
                    if refusal.key_id == 3 && refusal.purpose == Purpose::TRANSFER
            ),
            "{result:?}"
        );
        assert_eq!(signer.0.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert_eq!(next_nonce_without_bump(&wallet).await, 0);
    }

    /// A refused update is never broadcast, so it must not reserve a nonce:
    /// the next fetch still answers Platform's nonce, not one above it.
    async fn next_nonce_without_bump(wallet: &PlatformWallet) -> u64 {
        wallet
            .identity()
            .sdk
            .get_identity_nonce(Identifier::from([1; 32]), false, None)
            .await
            .expect("nonce")
    }

    #[tokio::test]
    async fn should_not_reserve_a_nonce_for_a_refused_update() {
        let (manager, wallet_id) = manager_answering_the_identity_and_its_nonce().await;
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
        {
            let persister = WalletPersister::new(wallet_id, Arc::new(NoPlatformPersistence));
            let mut wm = manager.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("wallet info");
            info.identity_manager
                .add_identity(identity(), 0, wallet_id, &persister)
                .expect("add identity");
        }

        let result = wallet
            .identity()
            .update_identity_with_external_signer(
                &Identifier::from([1; 32]),
                vec![],
                vec![1],
                &HoldsEveryKey,
                None,
            )
            .await;

        assert!(
            matches!(
                result,
                Err(PlatformWalletError::Sdk(dash_sdk::Error::Protocol(
                    ProtocolError::LastAuthenticationKey(_)
                )))
            ),
            "{result:?}"
        );
        assert_eq!(next_nonce_without_bump(&wallet).await, 0);
    }

    #[tokio::test]
    async fn should_not_reserve_a_nonce_for_a_refused_update_with_a_supplied_identity() {
        let (manager, wallet_id) = manager_answering_the_identity_and_its_nonce().await;
        let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");

        let result = wallet
            .identity()
            .update_identity_with_signer(&identity(), &0, vec![], vec![1], &HoldsEveryKey, None)
            .await;

        assert!(
            matches!(
                result,
                Err(PlatformWalletError::Sdk(dash_sdk::Error::Protocol(
                    ProtocolError::LastAuthenticationKey(_)
                )))
            ),
            "{result:?}"
        );
        assert_eq!(next_nonce_without_bump(&wallet).await, 0);
    }
}
