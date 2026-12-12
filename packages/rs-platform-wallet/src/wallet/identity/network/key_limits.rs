//! Raising the budget or expiry limits of an identity's authentication key (protocol version 14).

use std::sync::Mutex;

use dash_sdk::platform::transition::put_settings::PutSettings;
use dash_sdk::platform::transition::update_identity_key_limits::{
    raised_key_limits, signing_key_for_key_limits_update, UpdateIdentityKeyLimits,
};
use dpp::fee::Credits;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::{
    IdentityPublicKeyGettersV0, IdentityPublicKeySettersV0,
};
use dpp::identity::identity_public_key::accessors::v1::IdentityPublicKeyGettersV1;
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey, KeyID, TimestampMillis};
use dpp::prelude::Identifier;

use crate::error::PlatformWalletError;
use crate::util::lock_unpoisoned;
use crate::wallet::identity::state::managed_identity::with_raised_limits;

use super::contact_requests::{GatedSigner, SigningGate};
use super::signing_key::SigningAttempts;
use super::tx_pipeline::SignerRef;
use super::*;

/// Preview of raising one key's limits computed from the wallet's cached identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IdentityKeyLimitsUpdatePreview {
    pub identity_id: Identifier,
    pub key_id: KeyID,
    pub signing_key_id: KeyID,
    pub current_total_budget: Option<Credits>,
    pub current_expires_at: Option<TimestampMillis>,
    pub new_total_budget: Option<Credits>,
    pub new_expires_at: Option<TimestampMillis>,
}

fn preview_key_limits_update<S>(
    identity: &Identity,
    key_id: KeyID,
    add_budget: Option<Credits>,
    expires_at: Option<TimestampMillis>,
    proved_time: Option<TimestampMillis>,
    signer: &S,
) -> Result<IdentityKeyLimitsUpdatePreview, PlatformWalletError>
where
    S: Signer<IdentityPublicKey>,
{
    let (new_total_budget, new_expires_at) =
        raised_key_limits(identity, key_id, add_budget, expires_at)
            .map_err(|e| PlatformWalletError::InvalidIdentityData(e.to_string()))?;
    let key = identity
        .public_keys()
        .get(&key_id)
        .filter(|key| key.has_limits())
        .ok_or_else(|| {
            PlatformWalletError::InvalidIdentityData(format!(
                "key {key_id} has no budget and no expiry: limits can be raised, not added"
            ))
        })?;
    if add_budget.is_some() || expires_at.is_some() {
        if let Some(proved_time) = proved_time {
            let resulting = key.clone().with_limits(
                new_total_budget.or(key.total_budget()),
                new_expires_at.or(key.expires_at()),
            );
            if resulting.is_expired_at(proved_time) {
                return Err(PlatformWalletError::InvalidIdentityData(format!(
                    "key {key_id} would still be expired after this update: its expiry is not \
                     later than the block time {proved_time} the wallet already proved; \
                     extend it past that"
                )));
            }
        }
    }
    let signing_key_id = signing_key_for_key_limits_update(identity, signer)
        .map_err(|e| PlatformWalletError::InvalidIdentityData(e.to_string()))?;

    Ok(IdentityKeyLimitsUpdatePreview {
        identity_id: identity.id(),
        key_id,
        signing_key_id,
        current_total_budget: key.total_budget(),
        current_expires_at: key.expires_at(),
        new_total_budget,
        new_expires_at,
    })
}

fn preview_to_submit<S>(
    identity: &Identity,
    key_id: KeyID,
    add_budget: Option<Credits>,
    expires_at: Option<TimestampMillis>,
    proved_time: Option<TimestampMillis>,
    reviewed: Option<&IdentityKeyLimitsUpdatePreview>,
    signer: &S,
) -> Result<IdentityKeyLimitsUpdatePreview, PlatformWalletError>
where
    S: Signer<IdentityPublicKey>,
{
    if add_budget.is_none() && expires_at.is_none() {
        return Err(PlatformWalletError::InvalidIdentityData(format!(
            "a key limits update of key {key_id} needs a budget to add or a new expiry"
        )));
    }
    let preview = preview_key_limits_update(
        identity,
        key_id,
        add_budget,
        expires_at,
        proved_time,
        signer,
    )?;
    if let Some(reviewed) = reviewed {
        if *reviewed != preview {
            return Err(PlatformWalletError::InvalidIdentityData(format!(
                "the limits of key {key_id} changed since they were reviewed \
                 (reviewed {reviewed:?}, now {preview:?}); nothing was signed, review the update again"
            )));
        }
    }
    Ok(preview)
}

impl IdentityWallet {
    /// Preview raising `key_id`'s limits on `identity_id` without signing or sending.
    pub async fn preview_identity_key_limits_update<S>(
        &self,
        identity_id: &Identifier,
        key_id: KeyID,
        add_budget: Option<Credits>,
        expires_at: Option<TimestampMillis>,
        signer: &S,
    ) -> Result<IdentityKeyLimitsUpdatePreview, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let (identity, proved_time) = self.held_identity(identity_id).await?;
        preview_key_limits_update(
            &identity,
            key_id,
            add_budget,
            expires_at,
            proved_time,
            signer,
        )
    }

    async fn held_identity(
        &self,
        identity_id: &Identifier,
    ) -> Result<(Identity, Option<TimestampMillis>), PlatformWalletError> {
        let wm = self.wallet_manager.read().await;
        let info = self.current_wallet_info(&wm)?;
        info.identity_manager
            .identity(identity_id)
            .map(|m| {
                let proved_time = [
                    m.last_updated_balance_block_time,
                    m.last_synced_keys_block_time,
                ]
                .into_iter()
                .flatten()
                .map(|bt| bt.timestamp)
                .max();
                (m.identity.clone(), proved_time)
            })
            .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))
    }

    /// Raise `key_id`'s budget and/or expiry on `identity_id` using an external signer,
    /// retrying with the next usable key on signer refusal and persisting the proved key.
    pub async fn update_identity_key_limits_with_external_signer<S>(
        &self,
        identity_id: &Identifier,
        key_id: KeyID,
        add_budget: Option<Credits>,
        expires_at: Option<TimestampMillis>,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<IdentityPublicKey, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let attempts = &SigningAttempts::new(signer);
        let chosen = Mutex::new(None);
        let select_signing_key = || async {
            let (identity, proved_time) = self.held_identity(identity_id).await?;
            let preview = preview_to_submit(
                &identity,
                key_id,
                add_budget,
                expires_at,
                proved_time,
                None,
                attempts,
            )?;
            let signing_key = identity
                .public_keys()
                .get(&preview.signing_key_id)
                .cloned()
                .ok_or_else(|| {
                    PlatformWalletError::InvalidIdentityData(format!(
                        "the identity holds no key {} to sign the update with",
                        preview.signing_key_id
                    ))
                })?;
            *lock_unpoisoned(&chosen) = Some((identity, preview));
            Ok::<_, PlatformWalletError>(signing_key)
        };
        let chosen = &chosen;
        attempts
            .sign_with_a_usable_key_after(
                select_signing_key().await?,
                select_signing_key,
                |_signing_key| {
                    let chosen = lock_unpoisoned(chosen).clone();
                    async move {
                        let (identity, preview) = chosen.ok_or_else(|| {
                            PlatformWalletError::InvalidIdentityData(
                                "no key was chosen to sign the update with".to_string(),
                            )
                        })?;
                        self.submit_key_limits_update(
                            identity,
                            identity_id,
                            key_id,
                            preview,
                            attempts,
                            settings,
                        )
                        .await
                    }
                },
            )
            .await
    }

    /// Raise key limits matching `reviewed` exactly; refuses if the cached key or signing key changed.
    pub async fn update_identity_key_limits_as_reviewed_with_external_signer<S>(
        &self,
        reviewed: &IdentityKeyLimitsUpdatePreview,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<IdentityPublicKey, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let identity_id = &reviewed.identity_id;
        let key_id = reviewed.key_id;
        let (identity, proved_time) = self.held_identity(identity_id).await?;
        let (add_budget, expires_at) = reviewed_change(key_id, reviewed)?;
        let preview = preview_to_submit(
            &identity,
            key_id,
            add_budget,
            expires_at,
            proved_time,
            Some(reviewed),
            signer,
        )?;
        self.submit_key_limits_update(identity, identity_id, key_id, preview, signer, settings)
            .await
    }

    async fn submit_key_limits_update<S>(
        &self,
        identity: Identity,
        identity_id: &Identifier,
        key_id: KeyID,
        preview: IdentityKeyLimitsUpdatePreview,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<IdentityPublicKey, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let signing_key = identity.public_keys().get(&preview.signing_key_id);
        let gated = GatedSigner {
            signer,
            wallet: self,
            gate: Mutex::new(SigningGate::Unsigned),
        };
        let updated_key = identity
            .update_key_limits(
                &self.sdk,
                key_id,
                preview.new_total_budget,
                preview.new_expires_at,
                signing_key,
                SignerRef(&gated),
                settings,
            )
            .await
            .map_err(|error| {
                if gated.removed() {
                    PlatformWalletError::WalletRemovedBeforeSend(hex::encode(self.wallet_id))
                } else {
                    PlatformWalletError::from(error)
                }
            })?;

        {
            let mut wm = self.wallet_manager.write().await;
            let info = self.current_wallet_info_mut(&mut wm)?;
            let managed = info
                .identity_manager
                .managed_identity_mut(identity_id)
                .ok_or_else(|| {
                    PlatformWalletError::Persistence(format!(
                        "the requested limits of key {key_id} were proved on Platform, but identity \
                         {identity_id} is no longer held by this wallet: nothing was applied locally"
                    ))
                })?;
            let merged = merge_proved_key(
                managed.identity.public_keys().get(&key_id),
                updated_key.clone(),
            );
            managed.replace_key(merged, &self.persister).map_err(|e| {
                PlatformWalletError::Persistence(format!(
                    "identity key not persisted after the key limits update: {e}"
                ))
            })?;
        }

        Ok(updated_key)
    }
}

fn reviewed_change(
    key_id: KeyID,
    reviewed: &IdentityKeyLimitsUpdatePreview,
) -> Result<(Option<Credits>, Option<TimestampMillis>), PlatformWalletError> {
    let add_budget = reviewed
        .new_total_budget
        .map(|new_total| {
            reviewed
                .current_total_budget
                .and_then(|current| new_total.checked_sub(current))
                .ok_or_else(|| {
                    PlatformWalletError::InvalidIdentityData(format!(
                        "the reviewed preview of key {key_id} sets a total budget it does not raise"
                    ))
                })
        })
        .transpose()?;
    Ok((add_budget, reviewed.new_expires_at))
}

fn merge_proved_key(
    held: Option<&IdentityPublicKey>,
    proved: IdentityPublicKey,
) -> IdentityPublicKey {
    let Some(held) = held else {
        return proved;
    };
    let disabled_at = held.disabled_at().max(proved.disabled_at());
    let mut merged = with_raised_limits(proved, held);
    if let Some(disabled_at) = disabled_at {
        merged.set_disabled_at(disabled_at);
    }
    merged
}

#[cfg(test)]
mod tests {
    use super::super::signing_key::tests::{
        assert_sent_once_with_the_next_key, sdk_answering_the_identity_nonce,
        wallet_and_signer_disabling_key_2, wallet_with_signing_keys_on, MismatchedStoredKeys,
    };
    use super::*;
    use crate::test_support::doubles::ScriptedIdentitySigner;
    use crate::test_support::test_platform_wallet_manager;
    use crate::wallet::persister::NoPlatformPersistence;
    use dpp::address_funds::AddressWitness;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::v0::IdentityV0;
    use dpp::identity::{KeyType, Purpose, SecurityLevel};
    use dpp::platform_value::BinaryData;
    use dpp::ProtocolError;
    use std::sync::Arc;
    use tokio::sync::Notify;

    const EXPIRES_AT: TimestampMillis = 1_800_000_000_000;

    fn signer_for(ids: &'static [KeyID]) -> ScriptedIdentitySigner {
        ScriptedIdentitySigner::fixed()
            .with_filter(move |k| ids.contains(&k.id()))
            .with_sign(|_, _| Err(ProtocolError::Generic("not signing in test".into())))
    }

    fn auth_key(id: KeyID, security_level: SecurityLevel) -> IdentityPublicKey {
        IdentityPublicKeyV0 {
            id,
            purpose: Purpose::AUTHENTICATION,
            security_level,
            key_type: KeyType::ECDSA_SECP256K1,
            data: BinaryData::new(vec![id as u8; 33]),
            ..Default::default()
        }
        .into()
    }

    fn identity() -> Identity {
        let keys = [
            auth_key(0, SecurityLevel::MASTER),
            auth_key(1, SecurityLevel::HIGH),
            auth_key(2, SecurityLevel::HIGH).with_limits(Some(1_000), None),
            auth_key(3, SecurityLevel::HIGH).with_limits(None, Some(EXPIRES_AT)),
            auth_key(4, SecurityLevel::HIGH).with_limits(Some(1_000), Some(EXPIRES_AT)),
        ];
        IdentityV0 {
            id: Identifier::from([1; 32]),
            public_keys: keys.into_iter().map(|k| (k.id(), k)).collect(),
            balance: 0,
            revision: 0,
        }
        .into()
    }

    #[test]
    fn should_preview_and_validate_key_limits_updates_reviews_expiry_and_merges() {
        let master = signer_for(&[0]);
        assert_eq!(
            preview_key_limits_update(&identity(), 2, None, None, None, &master).unwrap(),
            IdentityKeyLimitsUpdatePreview {
                identity_id: Identifier::from([1; 32]),
                key_id: 2,
                signing_key_id: 0,
                current_total_budget: Some(1_000),
                current_expires_at: None,
                new_total_budget: None,
                new_expires_at: None,
            }
        );
        let p3 = preview_key_limits_update(&identity(), 3, None, None, None, &master).unwrap();
        assert_eq!(
            (p3.current_total_budget, p3.current_expires_at),
            (None, Some(EXPIRES_AT))
        );

        let p4 = preview_key_limits_update(
            &identity(),
            4,
            Some(500),
            Some(EXPIRES_AT + 1),
            None,
            &master,
        )
        .unwrap();
        assert_eq!(
            (p4.new_total_budget, p4.new_expires_at),
            (Some(1_500), Some(EXPIRES_AT + 1))
        );
        assert_eq!(
            reviewed_change(4, &p4).unwrap(),
            (Some(500), Some(EXPIRES_AT + 1))
        );
        assert!(reviewed_change(
            4,
            &IdentityKeyLimitsUpdatePreview {
                new_total_budget: Some(10),
                ..p4
            }
        )
        .is_err());

        let mut disabled = identity();
        disabled
            .public_keys_mut()
            .get_mut(&2)
            .unwrap()
            .set_disabled_at(1);
        for (id, kid, reason) in [
            (identity(), 1, "no budget and no expiry"),
            (identity(), 0, "no budget and no expiry"),
            (identity(), 9, "no key 9"),
            (disabled, 2, "disabled"),
        ] {
            assert!(
                preview_key_limits_update(&id, kid, None, None, None, &master)
                    .unwrap_err()
                    .to_string()
                    .contains(reason)
            );
        }
        for (kid, budget, exp) in [
            (2, Some(0), None),
            (2, None, Some(EXPIRES_AT + 1)),
            (3, Some(10), None),
            (3, None, Some(EXPIRES_AT)),
            (4, Some(10), Some(EXPIRES_AT - 1)),
        ] {
            assert!(
                preview_key_limits_update(&identity(), kid, budget, exp, None, &master).is_err()
            );
        }
        assert!(
            preview_to_submit(&identity(), 2, None, None, None, None, &master)
                .unwrap_err()
                .to_string()
                .contains("needs a budget to add")
        );
        assert!(preview_key_limits_update(
            &identity(),
            2,
            Some(10),
            None,
            None,
            &signer_for(&[1, 4])
        )
        .unwrap_err()
        .to_string()
        .contains("MASTER"));

        let reviewed =
            preview_key_limits_update(&identity(), 2, Some(500), None, None, &master).unwrap();
        assert_eq!(
            preview_to_submit(
                &identity(),
                2,
                Some(500),
                None,
                None,
                Some(&reviewed),
                &master
            )
            .unwrap(),
            reviewed
        );
        let mut moved = identity();
        let updated = moved.public_keys()[&2]
            .clone()
            .with_limits(Some(1_200), None);
        moved.public_keys_mut().insert(2, updated);
        assert!(
            preview_to_submit(&moved, 2, Some(500), None, None, Some(&reviewed), &master)
                .unwrap_err()
                .to_string()
                .contains("changed since they were reviewed")
        );
        let mut twin = identity();
        twin.public_keys_mut().insert(
            5,
            auth_key(5, SecurityLevel::HIGH).with_limits(Some(1_000), None),
        );
        assert!(
            preview_to_submit(&twin, 5, Some(500), None, None, Some(&reviewed), &master).is_err()
        );
        let mut critical = identity();
        critical
            .public_keys_mut()
            .insert(5, auth_key(5, SecurityLevel::CRITICAL));
        assert!(preview_to_submit(
            &critical,
            2,
            Some(500),
            None,
            None,
            Some(&reviewed),
            &signer_for(&[5])
        )
        .is_err());

        let proved = Some(EXPIRES_AT + 10);
        assert!(preview_key_limits_update(
            &identity(),
            3,
            None,
            Some(EXPIRES_AT + 5),
            proved,
            &master
        )
        .unwrap_err()
        .to_string()
        .contains("still be expired"));
        assert!(
            preview_key_limits_update(&identity(), 4, Some(10), None, proved, &master).is_err()
        );
        assert!(preview_to_submit(
            &identity(),
            3,
            None,
            Some(EXPIRES_AT + 5),
            proved,
            None,
            &master
        )
        .is_err());
        assert_eq!(
            preview_key_limits_update(&identity(), 3, None, Some(EXPIRES_AT + 20), proved, &master)
                .unwrap()
                .new_expires_at,
            Some(EXPIRES_AT + 20)
        );
        assert_eq!(
            preview_key_limits_update(&identity(), 3, None, None, proved, &master)
                .unwrap()
                .current_expires_at,
            Some(EXPIRES_AT)
        );

        let proved_k = auth_key(2, SecurityLevel::HIGH).with_limits(Some(1_500), Some(EXPIRES_AT));
        let mut held =
            auth_key(2, SecurityLevel::HIGH).with_limits(Some(2_000), Some(EXPIRES_AT + 5));
        held.set_disabled_at(7);
        let m = merge_proved_key(Some(&held), proved_k.clone());
        assert_eq!(
            (m.total_budget(), m.expires_at(), m.disabled_at()),
            (Some(2_000), Some(EXPIRES_AT + 5), Some(7))
        );
        let m = merge_proved_key(
            Some(&auth_key(2, SecurityLevel::HIGH).with_limits(Some(1_000), Some(EXPIRES_AT - 5))),
            proved_k.clone(),
        );
        assert_eq!(
            (m.total_budget(), m.expires_at(), m.disabled_at()),
            (Some(1_500), Some(EXPIRES_AT), None)
        );
        assert_eq!(merge_proved_key(None, proved_k.clone()), proved_k);
        let mut proved_dis = proved_k;
        proved_dis.set_disabled_at(3);
        assert_eq!(
            merge_proved_key(Some(&held), proved_dis.clone()).disabled_at(),
            Some(7)
        );
        let mut held_earlier = held;
        held_earlier.set_disabled_at(1);
        assert_eq!(
            merge_proved_key(Some(&held_earlier), proved_dis).disabled_at(),
            Some(3)
        );
    }

    #[derive(Debug)]
    struct PausingSigner {
        reached: Arc<Notify>,
        release: Arc<Notify>,
    }

    #[async_trait::async_trait]
    impl Signer<IdentityPublicKey> for PausingSigner {
        async fn sign(&self, _: &IdentityPublicKey, _: &[u8]) -> Result<BinaryData, ProtocolError> {
            self.reached.notify_one();
            self.release.notified().await;
            Ok(BinaryData::new(vec![1; 65]))
        }
        async fn sign_create_witness(
            &self,
            _: &IdentityPublicKey,
            _: &[u8],
        ) -> Result<AddressWitness, ProtocolError> {
            Err(ProtocolError::Generic("not signing witnesses".into()))
        }
        fn can_sign_with(&self, _: &IdentityPublicKey) -> bool {
            true
        }
    }

    #[tokio::test]
    async fn should_refuse_signature_after_wallet_removal_and_fallback_keys_unless_reviewed() {
        let (manager, wallet_id) = test_platform_wallet_manager().await;
        let wallet = manager.get_wallet(&wallet_id).await.unwrap();
        let host = PausingSigner {
            reached: Arc::new(Notify::new()),
            release: Arc::new(Notify::new()),
        };
        let gated = GatedSigner {
            signer: &host,
            wallet: wallet.identity(),
            gate: Mutex::new(SigningGate::Unsigned),
        };
        let key = auth_key(0, SecurityLevel::MASTER);
        let mut signing = Box::pin(gated.sign(&key, b"key limits update"));
        tokio::select! {
            signed = &mut signing => panic!("signed before release: {signed:?}"),
            _ = host.reached.notified() => {}
        }
        manager.remove_wallet(&wallet_id).await.unwrap();
        host.release.notify_one();
        assert!(signing.await.is_err() && gated.removed());

        let wallet = wallet_with_signing_keys_on(
            sdk_answering_the_identity_nonce().await,
            Arc::new(NoPlatformPersistence),
        )
        .await;
        let iw = wallet.identity();
        iw.write_managed(&Identifier::default(), |m| {
            m.identity
                .add_public_key(auth_key(3, SecurityLevel::HIGH).with_limits(Some(1_000), None));
        })
        .await
        .unwrap();

        let signer = MismatchedStoredKeys::new(&[1]);
        assert_sent_once_with_the_next_key(
            &signer,
            &[1],
            2,
            &iw.update_identity_key_limits_with_external_signer(
                &Identifier::default(),
                3,
                Some(100),
                None,
                &signer,
                None,
            )
            .await
            .unwrap_err(),
        );

        let reviewed = iw
            .preview_identity_key_limits_update(
                &Identifier::default(),
                3,
                Some(100),
                None,
                &MismatchedStoredKeys::new(&[]),
            )
            .await
            .unwrap();
        assert_eq!(reviewed.signing_key_id, 1);
        let signer = MismatchedStoredKeys::new(&[1]);
        iw.update_identity_key_limits_as_reviewed_with_external_signer(&reviewed, &signer, None)
            .await
            .unwrap_err();
        assert_eq!(signer.asked(), vec![1]);

        let (wallet, signer) =
            wallet_and_signer_disabling_key_2(sdk_answering_the_identity_nonce().await).await;
        wallet
            .identity()
            .write_managed(&Identifier::default(), |m| {
                m.identity.add_public_key(
                    auth_key(4, SecurityLevel::HIGH).with_limits(Some(1_000), None),
                );
            })
            .await
            .unwrap();
        let err = wallet
            .identity()
            .update_identity_key_limits_with_external_signer(
                &Identifier::default(),
                4,
                Some(100),
                None,
                &signer,
                None,
            )
            .await
            .unwrap_err();
        assert_eq!(*signer.asked.lock().unwrap(), vec![1, 3], "{err:?}");
        assert!(format!("{err:?}").contains("BroadcastStateTransitionRequest"));
    }
}
