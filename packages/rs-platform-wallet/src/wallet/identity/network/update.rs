//! Mutate an identity's public-key set.

use std::future::ready;

use dash_sdk::platform::transition::broadcast::BroadcastStateTransition;
use dash_sdk::platform::transition::put_settings::PutSettings;
use dpp::identity::accessors::{IdentityGettersV0, IdentitySettersV0};
use dpp::identity::identity_public_key::accessors::v0::{
    IdentityPublicKeyGettersV0, IdentityPublicKeySettersV0,
};
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey, Purpose};
use dpp::prelude::Identifier;
use dpp::state_transition::identity_update_transition::methods::IdentityUpdateTransitionMethodsV0;
use dpp::state_transition::identity_update_transition::IdentityUpdateTransition;
use dpp::state_transition::proof_result::StateTransitionProofResult;

use crate::changeset::{KeyWithBreadcrumb, PersistenceError};
use crate::error::{as_identity_revision_invalid, PlatformWalletError};
use crate::util::now_ms;
use crate::wallet::identity::crypto::takes_a_derivation_breadcrumb;

use super::key_selection::WALLET_SIGNING_KEY_TYPES;
use super::signing_key::{
    master_signing_key, reports_key_unavailable, SigningAttempts, MASTER_SIGNING_LEVELS,
};
use super::tx_pipeline::SignerRef;
use super::*;

impl IdentityWallet {
    /// Update an identity using an external signer.
    ///
    /// Refreshes the identity from Platform first so the transition builds on the latest chain
    /// revision and key set, signs with a MASTER key (retrying on signer refusal), broadcasts,
    /// and applies the landed update locally or reconciles a rejected revision.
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
        self.refresh_identity(identity_id).await?;

        let (mut identity, identity_index) = self
            .read_wallet_info(|info| -> Result<_, PlatformWalletError> {
                let manager = &info.identity_manager;
                let identity = manager
                    .identity(identity_id)
                    .map(|m| m.identity.clone())
                    .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))?;
                Ok((identity, manager.identity_index(identity_id)))
            })
            .await??;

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

        let identity_nonce = self
            .sdk
            .get_identity_nonce(identity.id(), true, settings)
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
                    .map_err(|e| {
                        if reports_key_unavailable(&e) {
                            PlatformWalletError::Sdk(e.into())
                        } else {
                            PlatformWalletError::InvalidIdentityData(format!(
                                "Failed to create identity update transition: {e}"
                            ))
                        }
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
                "Failed to broadcast identity update: {e}"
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

    /// Apply a landed update locally and persist its keys and scalar snapshot in one write.
    ///
    /// When the cache is already at or past `transition_revision`, preserves the cached key copies
    /// while still persisting added keys with their derivation breadcrumbs (and disabled keys without).
    async fn apply_landed_update(
        &self,
        identity_id: &Identifier,
        identity_index: Option<u32>,
        transition_revision: u64,
        added_keys: Vec<IdentityPublicKey>,
        disabled_ids: Vec<u32>,
    ) -> Result<(), PlatformWalletError> {
        let wallet_id = self.wallet_id;
        let persister = &self.persister;
        self.write_wallet_info(|info| {
            let Some(managed) = info.identity_manager.managed_identity_mut(identity_id) else {
                return Ok(());
            };
            let already_at_or_ahead = managed.identity.revision() >= transition_revision;
            if !already_at_or_ahead {
                managed.identity.set_revision(transition_revision);
            }

            let added_ids: Vec<u32> = added_keys.iter().map(|k| k.id()).collect();
            let mut keys: Vec<KeyWithBreadcrumb> = added_keys
                .into_iter()
                .map(|key| KeyWithBreadcrumb {
                    breadcrumb: identity_index
                        .filter(|_| takes_a_derivation_breadcrumb(key.key_type()))
                        .map(|idx| (wallet_id, idx, key.id())),
                    key: if already_at_or_ahead {
                        managed
                            .identity
                            .public_keys()
                            .get(&key.id())
                            .cloned()
                            .unwrap_or(key)
                    } else {
                        key
                    },
                })
                .collect();

            let disabled_at = (!already_at_or_ahead).then(now_ms);
            keys.extend(
                disabled_ids
                    .iter()
                    .filter(|id| !added_ids.contains(id))
                    .filter_map(|id| managed.identity.public_keys().get(id).cloned())
                    .map(|mut key| {
                        if let Some(ts) = disabled_at {
                            key.set_disabled_at(ts);
                        }
                        KeyWithBreadcrumb {
                            key,
                            breadcrumb: None,
                        }
                    }),
            );

            managed
                .store_keys_with_snapshot(keys, persister)
                .map_err(landed_but_not_stored)
        })
        .await?
    }

    /// Lower the cached revision to Drive's reported revision when an update is refused with
    /// `InvalidIdentityRevisionError` and the cache has not moved since the transition was built.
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

    /// Update an externally-provided `Identity` using `master_key_id` and `signer`.
    pub async fn update_identity_with_signer<S: Signer<IdentityPublicKey>>(
        &self,
        identity: &Identity,
        master_key_id: &u32,
        add_public_keys: Vec<IdentityPublicKey>,
        disable_public_keys: Vec<u32>,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<StateTransitionProofResult, dash_sdk::Error> {
        let identity_nonce = self
            .sdk
            .get_identity_nonce(identity.id(), true, settings)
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
        .map_err(dash_sdk::Error::Protocol)?;

        state_transition
            .broadcast_and_wait(&self.sdk, settings)
            .await
    }
}

fn update_revision(identity_id: &Identifier, cached: u64) -> Result<u64, PlatformWalletError> {
    cached.checked_add(1).ok_or_else(|| {
        PlatformWalletError::InvalidIdentityData(format!(
            "identity {identity_id} is at the last revision"
        ))
    })
}

fn landed_but_not_stored(e: PersistenceError) -> PlatformWalletError {
    PlatformWalletError::Persistence(format!(
        "identity update landed on Platform and is in the wallet's cache, but the wallet could not \
         store it ({e}); do not resubmit it"
    ))
}

#[cfg(test)]
mod update_identity_tests {
    use super::super::signing_key::tests::{
        wallet_with_signing_keys_on, CapturingStore, KeyFilter,
    };
    use super::*;
    use crate::changeset::{
        PersistenceErrorKind, PlatformWalletChangeSet, PlatformWalletPersistence,
    };
    use crate::test_support::persisters::RecordingPersister;
    use crate::wallet::persister::NoPlatformPersistence;
    use crate::PlatformWallet;
    use dash_sdk::error::StateTransitionBroadcastError;
    use dash_sdk::platform::emergency_switches::StoppedKeyTypes;
    use dash_sdk::SdkBuilder;
    use dpp::consensus::state::identity::invalid_identity_revision_error::InvalidIdentityRevisionError;
    use dpp::consensus::ConsensusError;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::v0::IdentityV0;
    use dpp::identity::{KeyType, SecurityLevel};
    use dpp::ProtocolError;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    async fn cached_identity(wallet: &IdentityWallet, identity_id: &Identifier) -> Identity {
        wallet.clone_identity(identity_id).await.unwrap()
    }

    async fn wallet_at_revision(revision: u64) -> Arc<PlatformWallet> {
        wallet_at_revision_on(revision, Arc::new(NoPlatformPersistence)).await
    }

    async fn wallet_at_revision_on<P: PlatformWalletPersistence + 'static>(
        revision: u64,
        persistence: Arc<P>,
    ) -> Arc<PlatformWallet> {
        let wallet =
            wallet_with_signing_keys_on(SdkBuilder::new_mock().build().unwrap(), persistence).await;
        wallet
            .identity()
            .write_managed(&Identifier::default(), |managed| {
                managed.identity.add_public_key(key_of(
                    0,
                    Purpose::AUTHENTICATION,
                    SecurityLevel::MASTER,
                    KeyType::ECDSA_SECP256K1,
                ));
                managed.identity.set_revision(revision);
            })
            .await
            .unwrap();
        wallet
    }

    fn key_of(
        id: u32,
        purpose: Purpose,
        security_level: SecurityLevel,
        key_type: KeyType,
    ) -> IdentityPublicKey {
        IdentityPublicKeyV0 {
            id,
            purpose,
            security_level,
            key_type,
            data: vec![id as u8; key_type.default_size()].into(),
            ..Default::default()
        }
        .into()
    }

    fn key_3() -> IdentityPublicKey {
        key_of(
            3,
            Purpose::AUTHENTICATION,
            SecurityLevel::HIGH,
            KeyType::ECDSA_SECP256K1,
        )
    }

    fn revision_refusal(identity_id: Identifier, current: u64, shape: usize) -> dash_sdk::Error {
        let cause: ConsensusError = InvalidIdentityRevisionError::new(identity_id, current).into();
        if shape == 0 {
            dash_sdk::Error::StateTransitionBroadcastError(StateTransitionBroadcastError {
                code: 40203,
                message: cause.to_string(),
                cause: Some(cause),
            })
        } else {
            dash_sdk::Error::Protocol(ProtocolError::ConsensusError(Box::new(cause)))
        }
    }

    #[test]
    fn should_increment_revision_and_select_enabled_master_key() {
        let id = Identifier::from([7u8; 32]);
        assert_eq!(update_revision(&id, 4).unwrap(), 5);
        assert!(matches!(
            update_revision(&id, u64::MAX),
            Err(PlatformWalletError::InvalidIdentityData(_))
        ));

        assert!(!takes_a_derivation_breadcrumb(KeyType::ECDSA_P384));
        assert!(!takes_a_derivation_breadcrumb(
            KeyType::ML_DSA_65_ECDSA_P384
        ));
        assert!(takes_a_derivation_breadcrumb(KeyType::ECDSA_SECP256K1));

        let master = |kid, kt| key_of(kid, Purpose::AUTHENTICATION, SecurityLevel::MASTER, kt);
        let mut disabled_ecdsa = master(0, KeyType::ECDSA_SECP256K1);
        disabled_ecdsa.set_disabled_at(1);
        let identity_of = |keys: Vec<IdentityPublicKey>| -> Identity {
            IdentityV0 {
                id: Identifier::default(),
                public_keys: keys.into_iter().map(|k| (k.id(), k)).collect(),
                balance: 0,
                revision: 1,
            }
            .into()
        };
        let any_key = KeyFilter(|_: &IdentityPublicKey| true);

        let pq = identity_of(vec![disabled_ecdsa, master(5, KeyType::ML_DSA_65)]);
        assert_eq!(
            master_signing_key(&pq, &any_key, &StoppedKeyTypes::none())
                .unwrap()
                .map(|k| k.id()),
            Some(5)
        );
        let both = identity_of(vec![
            master(0, KeyType::ECDSA_SECP256K1),
            master(5, KeyType::SLH_DSA_SHA2_128S),
        ]);
        assert_eq!(
            master_signing_key(&both, &any_key, &StoppedKeyTypes::none())
                .unwrap()
                .map(|k| k.id()),
            Some(0)
        );
        let asked = AtomicUsize::new(0);
        let no_key = KeyFilter(|_: &IdentityPublicKey| {
            asked.fetch_add(1, Ordering::Relaxed);
            false
        });
        let err = master_signing_key(&both, &no_key, &StoppedKeyTypes::none()).unwrap_err();
        assert_eq!(asked.load(Ordering::Relaxed), 2);
        assert!(err
            .to_string()
            .contains("Signing key 0 is unavailable to signer"));
    }

    #[tokio::test]
    async fn should_apply_landed_updates_breadcrumbs_persistence_and_revision_rejections() {
        let id = Identifier::default();
        let added = key_3();

        // Behind cache takes added key and disable
        let w = wallet_at_revision(4).await;
        w.identity()
            .apply_landed_update(&id, Some(0), 5, vec![added.clone()], vec![])
            .await
            .unwrap();
        let cur = cached_identity(w.identity(), &id).await;
        assert_eq!(
            (cur.revision(), cur.public_keys().get(&3)),
            (5, Some(&added))
        );

        let w = wallet_at_revision(4).await;
        w.identity()
            .apply_landed_update(&id, Some(0), 5, vec![], vec![1])
            .await
            .unwrap();
        let cur = cached_identity(w.identity(), &id).await;
        assert_eq!(cur.revision(), 5);
        assert!(cur.public_keys()[&1].disabled_at().is_some());

        // Cache at or ahead keeps cached identity
        for cached in [5, 6] {
            let w = wallet_at_revision(cached).await;
            let iw = w.identity();
            iw.write_managed(&id, |m| {
                m.identity.add_public_key(added.clone());
            })
            .await
            .unwrap();
            let before = cached_identity(iw, &id).await;
            iw.apply_landed_update(&id, Some(0), 5, vec![added.clone()], vec![1])
                .await
                .unwrap();
            assert_eq!(cached_identity(iw, &id).await, before);
        }

        // Cache ahead with disabled key 3 persists disabled copy with breadcrumb; lacking key 3 stores update's copy
        let store = Arc::new(CapturingStore::default());
        let w = wallet_at_revision_on(6, store.clone()).await;
        let iw = w.identity();
        let mut dis = key_3();
        dis.set_disabled_at(1);
        iw.write_managed(&id, |m| {
            m.identity.add_public_key(dis.clone());
        })
        .await
        .unwrap();
        iw.apply_landed_update(&id, Some(0), 5, vec![key_3()], vec![])
            .await
            .unwrap();
        let s = store.stored_key(id, 3).unwrap();
        assert_eq!(
            (
                s.public_key,
                s.wallet_id,
                s.derivation_indices
                    .map(|i| (i.identity_index, i.key_index))
            ),
            (dis, Some(iw.wallet_id), Some((0, 3)))
        );

        let store = Arc::new(CapturingStore::default());
        let w = wallet_at_revision_on(5, store.clone()).await;
        w.identity()
            .apply_landed_update(&id, Some(0), 5, vec![key_3()], vec![])
            .await
            .unwrap();
        assert_eq!(
            cached_identity(w.identity(), &id)
                .await
                .public_keys()
                .get(&3),
            Some(&key_3())
        );
        assert!(store
            .stored_key(id, 3)
            .unwrap()
            .derivation_indices
            .is_some());

        // Breadcrumbs match takes_a_derivation_breadcrumb across all key types; PQ & disables carry no breadcrumb
        for kt in KeyType::all_key_types() {
            let store = Arc::new(CapturingStore::default());
            let w = wallet_at_revision_on(4, store.clone()).await;
            w.identity()
                .apply_landed_update(
                    &id,
                    Some(0),
                    5,
                    vec![key_of(3, Purpose::AUTHENTICATION, SecurityLevel::HIGH, kt)],
                    vec![],
                )
                .await
                .unwrap();
            assert_eq!(
                store
                    .stored_key(id, 3)
                    .unwrap()
                    .derivation_indices
                    .is_some(),
                takes_a_derivation_breadcrumb(kt),
                "{kt}"
            );
        }
        for (kt, purpose, level) in [
            (
                KeyType::SLH_DSA_SHA2_128S,
                Purpose::TRANSFER,
                SecurityLevel::CRITICAL,
            ),
            (
                KeyType::ML_DSA_65_HASH256,
                Purpose::TRANSFER,
                SecurityLevel::CRITICAL,
            ),
            (
                KeyType::ML_KEM_768,
                Purpose::ENCRYPTION,
                SecurityLevel::MEDIUM,
            ),
            (
                KeyType::ML_KEM_1024,
                Purpose::ENCRYPTION,
                SecurityLevel::MEDIUM,
            ),
        ] {
            let pq = key_of(3, purpose, level, kt);
            let ecdsa = key_of(
                4,
                Purpose::TRANSFER,
                SecurityLevel::CRITICAL,
                KeyType::ECDSA_SECP256K1,
            );
            for cached in [4, 5] {
                let store = Arc::new(CapturingStore::default());
                let w = wallet_at_revision_on(cached, store.clone()).await;
                let iw = w.identity();
                iw.apply_landed_update(&id, Some(0), 5, vec![pq.clone(), ecdsa.clone()], vec![])
                    .await
                    .unwrap();
                assert_eq!(store.stored_key(id, 3).unwrap().derivation_indices, None);
                assert!(store
                    .stored_key(id, 4)
                    .unwrap()
                    .derivation_indices
                    .is_some());
                if cached == 4 {
                    iw.apply_landed_update(&id, Some(0), 6, vec![], vec![3])
                        .await
                        .unwrap();
                    let s = store.stored_key(id, 3).unwrap();
                    assert!(s.public_key.disabled_at().is_some() && s.derivation_indices.is_none());
                }
            }
        }
        for cached in [4, 5] {
            let store = Arc::new(CapturingStore::default());
            let w = wallet_at_revision_on(cached, store.clone()).await;
            let iw = w.identity();
            if cached == 5 {
                iw.write_managed(&id, |m| {
                    let mut k = m.identity.public_keys()[&1].clone();
                    k.set_disabled_at(7);
                    m.identity.add_public_key(k);
                })
                .await
                .unwrap();
            }
            store.take();
            iw.apply_landed_update(&id, Some(0), 5, vec![], vec![1])
                .await
                .unwrap();
            let s = store.stored_key(id, 1).unwrap();
            assert!(
                s.public_key.disabled_at().is_some()
                    && (s.wallet_id, s.derivation_indices) == (None, None)
            );
            if cached == 5 {
                assert_eq!(s.public_key.disabled_at(), Some(7));
                let cs = store.take();
                assert!(cs.len() == 1 && cs[0].identities.is_some());
                iw.apply_landed_update(&id, Some(0), 5, vec![], vec![9])
                    .await
                    .unwrap();
                let cs = store.take();
                assert!(cs.len() == 1 && cs[0].identities.is_some());
            }
        }

        // Single-write persistence & failure surfacing
        let stored_rev = |cs: &[PlatformWalletChangeSet]| {
            cs[0]
                .identities
                .as_ref()
                .and_then(|i| i.identities.get(&id))
                .map(|e| e.revision)
        };
        for (add, dis) in [(vec![key_3()], vec![1]), (vec![], vec![9])] {
            let store = Arc::new(CapturingStore::default());
            let w = wallet_at_revision_on(4, store.clone()).await;
            store.take();
            w.identity()
                .apply_landed_update(&id, Some(0), 5, add.clone(), dis)
                .await
                .unwrap();
            let cs = store.take();
            assert_eq!(
                (
                    cs.len(),
                    stored_rev(&cs),
                    cs[0].identity_keys.as_ref().map_or(0, |k| k.upserts.len())
                ),
                (1, Some(5), if add.is_empty() { 0 } else { 2 })
            );
            assert_eq!(cached_identity(w.identity(), &id).await.revision(), 5);
        }
        let persister = Arc::new(RecordingPersister::new());
        let w = wallet_at_revision_on(4, persister.clone()).await;
        persister.fail_next_store(PersistenceErrorKind::Fatal);
        let err = w
            .identity()
            .apply_landed_update(&id, Some(0), 5, vec![], vec![1])
            .await
            .unwrap_err();
        assert!(
            matches!(&err, PlatformWalletError::Persistence(t) if t.contains("do not resubmit"))
        );

        // Lower cached revision only on lower Drive rejection
        for shape in [0, 1] {
            let store = Arc::new(CapturingStore::default());
            let w = wallet_at_revision_on(6, store.clone()).await;
            let iw = w.identity();
            let before = cached_identity(iw, &id).await;
            store.take();
            iw.take_rejected_revision(&id, 7, &revision_refusal(id, 5, shape))
                .await;
            let cur = cached_identity(iw, &id).await;
            assert_eq!(
                (cur.revision(), cur.public_keys()),
                (5, before.public_keys())
            );
            let cs = store.take();
            assert_eq!(
                (
                    cs.len(),
                    cs[0].identities.as_ref().unwrap().identities[&id].revision
                ),
                (1, 5)
            );
        }
        let other = Identifier::from([7; 32]);
        for (cached, transition, error) in [
            (5, 6, revision_refusal(id, 5, 0)),
            (5, 6, revision_refusal(id, 9, 1)),
            (7, 6, revision_refusal(id, 5, 0)),
            (6, 6, revision_refusal(id, 3, 1)),
            (5, 6, revision_refusal(other, 2, 0)),
            (5, 6, dash_sdk::Error::Generic("timeout".into())),
            (
                6,
                7,
                dash_sdk::Error::StateTransitionResultUnconfirmed(Box::new(revision_refusal(
                    id, 5, 0,
                ))),
            ),
            (
                6,
                7,
                dash_sdk::Error::NoAvailableAddressesToRetry(Box::new(
                    dash_sdk::Error::StateTransitionResultUnconfirmed(Box::new(revision_refusal(
                        id, 5, 1,
                    ))),
                )),
            ),
        ] {
            let store = Arc::new(CapturingStore::default());
            let w = wallet_at_revision_on(cached, store.clone()).await;
            let iw = w.identity();
            let before = cached_identity(iw, &id).await;
            store.take();
            iw.take_rejected_revision(&id, transition, &error).await;
            assert_eq!(cached_identity(iw, &id).await, before);
            assert!(store.take().is_empty());
        }
    }
}

#[cfg(test)]
#[path = "lagging_fetch_tests.rs"]
mod lagging_fetch_tests;
