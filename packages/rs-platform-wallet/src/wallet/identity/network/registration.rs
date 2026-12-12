//! Asset-lock-funded identity registration and top-up flows with IS→CL and CL-height recovery.

use std::collections::BTreeMap;

use dash_sdk::platform::transition::put_identity::PutIdentity;
use dash_sdk::platform::transition::put_settings::PutSettings;
use dash_sdk::platform::transition::top_up_identity::TopUpIdentityWithMetadata;
use dashcore::OutPoint;
use dpp::balances::credits::CREDITS_PER_DUFF;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::v0::IdentityV0;
use dpp::identity::{Identity, IdentityPublicKey, Purpose, SecurityLevel};
use dpp::prelude::{Identifier, UserFeeIncrease};
use key_wallet::signer::ExtendedPubKeySigner;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;

use crate::error::PlatformWalletError;
use crate::wallet::asset_lock::orchestration::{
    out_point_from_proof, FundingResolution, ResolvedFunding,
};
use crate::wallet::asset_lock::AssetLockFunding;
use crate::wallet::identity::network::key_admission::refuse_keys_the_network_refuses_now;
use crate::wallet::identity::network::new_identity_keys::{
    identity_funding_minimum, IdentityKeySeedResolver,
};
use crate::wallet::identity::state::manager::NewIdentityKeyOrigin;
use crate::BlockTime;

use super::*;

impl IdentityWallet {
    /// Resolve `funding` to an asset-lock proof, falling back to ChainLock on IS-lock timeout.
    async fn resolve_funding_with_cl_fallback<AS: ExtendedPubKeySigner + Send + Sync>(
        &self,
        funding: AssetLockFunding,
        funding_type: AssetLockFundingType,
        identity_index: u32,
        asset_lock_signer: &AS,
        label: &str,
    ) -> Result<ResolvedFunding, PlatformWalletError> {
        match self
            .asset_locks
            .resolve_funding_with_is_timeout_fallback(
                funding,
                funding_type,
                identity_index,
                None,
                asset_lock_signer,
                None,
            )
            .await?
        {
            FundingResolution::Resolved(rf) => Ok(rf),
            FundingResolution::IsTimeout { out_point } => {
                tracing::warn!(
                    "IS-lock did not propagate within 300s for funded {label} (tx {}), \
                     falling back to ChainLock proof",
                    out_point.txid
                );
                let (chain_proof, path) = self
                    .asset_locks
                    .resolve_chain_proof_after_is_timeout(&out_point, None)
                    .await?;
                Ok(ResolvedFunding {
                    proof: chain_proof,
                    path,
                    tracked_out_point: Some(out_point),
                })
            }
        }
    }

    async fn consume_tracked_lock(&self, tracked_out_point: Option<OutPoint>) {
        if let Some(out_point) = tracked_out_point {
            if let Err(e) = self.asset_locks.consume_asset_lock(&out_point).await {
                tracing::warn!(
                    outpoint = %out_point,
                    error = %e,
                    "consume_asset_lock failed after successful Platform submit"
                );
            }
        }
    }

    /// Register a new asset-lock-funded identity on Platform with IS→CL and CL-height recovery.
    #[allow(clippy::too_many_arguments)]
    pub async fn register_identity_with_funding<S, AS>(
        &self,
        mut funding: AssetLockFunding,
        identity_index: u32,
        keys_map: BTreeMap<u32, IdentityPublicKey>,
        identity_signer: &S,
        asset_lock_signer: &AS,
        key_seed: Option<IdentityKeySeedResolver<'_>>,
        settings: Option<PutSettings>,
    ) -> Result<Identity, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        AS: ExtendedPubKeySigner + Send + Sync,
    {
        if keys_map.is_empty() {
            return Err(PlatformWalletError::InvalidIdentityData(
                "keys_map must contain at least one identity public key".to_string(),
            ));
        }
        match keys_map.get(&0) {
            Some(k)
                if k.security_level() == SecurityLevel::MASTER
                    && k.purpose() == Purpose::AUTHENTICATION => {}
            Some(_) => {
                return Err(PlatformWalletError::InvalidIdentityData(
                    "keys_map[0] must be a MASTER-level AUTHENTICATION key \
                     (required to sign the IdentityCreate transition)"
                        .to_string(),
                ));
            }
            None => {
                return Err(PlatformWalletError::InvalidIdentityData(
                    "keys_map must include key id=0 with MASTER security level".to_string(),
                ));
            }
        }

        let user_fee_increase = settings.and_then(|s| s.user_fee_increase).unwrap_or(0);
        match &funding {
            AssetLockFunding::FromExistingAssetLock { out_point, .. } => {
                if let Some(amount_duffs) = self
                    .asset_locks
                    .amount_of_a_lock_a_resume_would_send(out_point)
                    .await
                {
                    let checked = async {
                        let network_version =
                            refuse_keys_the_network_refuses_now(&self.sdk, keys_map.values())
                                .await?;
                        refuse_a_lock_below_the_keys_minimum(
                            amount_duffs,
                            keys_map.values(),
                            network_version,
                            user_fee_increase,
                        )
                    }
                    .await;
                    if let Err(error) = checked {
                        return Err(self
                            .asset_locks
                            .funded_lock_error(error, Some(*out_point))
                            .await);
                    }
                }
            }
            _ => {
                let network_version =
                    refuse_keys_the_network_refuses_now(&self.sdk, keys_map.values()).await?;
                funding = refuse_funding_below_the_keys_minimum(
                    funding,
                    keys_map.values(),
                    network_version,
                    user_fee_increase,
                )?;
            }
        }

        let ResolvedFunding {
            proof,
            path,
            tracked_out_point,
        } = self
            .resolve_funding_with_cl_fallback(
                funding,
                AssetLockFundingType::IdentityRegistration,
                identity_index,
                asset_lock_signer,
                "identity registration",
            )
            .await?;

        let placeholder = Identity::V0(IdentityV0 {
            id: Identifier::default(),
            public_keys: keys_map,
            balance: 0,
            revision: 0,
        });

        let proof_out_point = out_point_from_proof(&proof);
        let identity = self
            .asset_locks
            .with_funded_lock(tracked_out_point, async {
                refuse_keys_the_network_refuses_now(&self.sdk, placeholder.public_keys().values())
                    .await?;
                let (submit_result, effective_proof) = self
                    .asset_locks
                    .submit_with_chain_lock_fallback(
                        proof,
                        settings,
                        None,
                        "identity registration",
                        |proof, s| {
                            placeholder.put_to_platform_and_wait_for_response_with_signer(
                                &self.sdk,
                                proof,
                                &path,
                                asset_lock_signer,
                                identity_signer,
                                s,
                            )
                        },
                    )
                    .await?;
                self.asset_locks
                    .reconcile_asset_lock_submit_result(
                        submit_result,
                        &proof_out_point,
                        &effective_proof,
                        None,
                    )
                    .await
            })
            .await?;

        self.finish_accepted_registration(&identity, identity_index, tracked_out_point, key_seed)
            .await;

        Ok(identity)
    }

    /// Best-effort post-acceptance local bookkeeping and asset-lock consumption.
    async fn finish_accepted_registration(
        &self,
        identity: &Identity,
        identity_index: u32,
        tracked_out_point: Option<OutPoint>,
        key_seed: Option<IdentityKeySeedResolver<'_>>,
    ) {
        let seed_verified = self
            .seed_verified_key_ids_from(
                key_seed,
                identity_index,
                identity.public_keys().values(),
                "register_identity_with_funding",
            )
            .await;

        {
            let mut wm = self.wallet_manager.write().await;
            match wm.get_wallet_info_mut(&self.wallet_id) {
                Some(info) => info.identity_manager.record_new_identity(
                    identity.clone(),
                    identity_index,
                    self.wallet_id,
                    NewIdentityKeyOrigin::DerivedAtKeyId { seed_verified },
                    "register_identity_with_funding",
                    &self.persister,
                ),
                None => {
                    tracing::warn!(
                        identity_id = %identity.id(),
                        "register_identity_with_funding: identity registered on \
                         Platform but wallet info was not found locally; skipping \
                         local persistence"
                    );
                }
            }
        }

        self.consume_tracked_lock(tracked_out_point).await;
    }

    /// Top up an existing managed identity's credit balance via an asset lock.
    pub async fn top_up_identity_with_funding<AS>(
        &self,
        identity_id: &Identifier,
        funding: AssetLockFunding,
        asset_lock_signer: &AS,
        settings: Option<PutSettings>,
    ) -> Result<u64, PlatformWalletError>
    where
        AS: ExtendedPubKeySigner + Send + Sync,
    {
        let (identity, identity_index) = self
            .read_wallet_info(|info| -> Result<_, PlatformWalletError> {
                let manager = &info.identity_manager;
                let identity = manager
                    .identity(identity_id)
                    .map(|m| m.identity.clone())
                    .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))?;
                let index = manager
                    .identity_index(identity_id)
                    .ok_or(PlatformWalletError::IdentityIndexNotSet(*identity_id))?;
                Ok((identity, index))
            })
            .await??;

        let ResolvedFunding {
            proof,
            path,
            tracked_out_point,
        } = self
            .resolve_funding_with_cl_fallback(
                funding,
                AssetLockFundingType::IdentityTopUp,
                identity_index,
                asset_lock_signer,
                "identity top-up",
            )
            .await?;

        let proof_out_point = out_point_from_proof(&proof);
        let (mut new_balance, metadata) = self
            .asset_locks
            .with_funded_lock(tracked_out_point, async {
                let (submit_result, effective_proof) = self
                    .asset_locks
                    .submit_with_chain_lock_fallback(
                        proof,
                        settings,
                        None,
                        "identity top-up",
                        |proof, s| {
                            identity.top_up_identity_with_signer_with_metadata(
                                &self.sdk,
                                proof,
                                &path,
                                asset_lock_signer,
                                s,
                            )
                        },
                    )
                    .await?;
                self.asset_locks
                    .reconcile_asset_lock_submit_result(
                        submit_result,
                        &proof_out_point,
                        &effective_proof,
                        None,
                    )
                    .await
            })
            .await?;

        {
            let mut wm = self.wallet_manager.write().await;
            match wm.get_wallet_info_mut(&self.wallet_id) {
                Some(info) => {
                    if let Some(managed) = info.identity_manager.managed_identity_mut(identity_id) {
                        new_balance = managed.persist_confirmed_balance(
                            new_balance,
                            BlockTime::from(metadata),
                            &self.persister,
                        );
                    }
                }
                None => {
                    tracing::warn!(
                        identity = %identity_id,
                        "top_up_identity_with_funding: top-up accepted on Platform \
                         but wallet info was not found locally; skipping balance \
                         persistence"
                    );
                }
            }
        }
        self.consume_tracked_lock(tracked_out_point).await;

        Ok(new_balance)
    }
}

fn keys_minimum_duffs<'a>(
    keys: impl IntoIterator<Item = &'a IdentityPublicKey>,
    network_version: u32,
    user_fee_increase: UserFeeIncrease,
) -> Result<u64, PlatformWalletError> {
    Ok(
        identity_funding_minimum(keys, network_version, user_fee_increase)?
            .div_ceil(CREDITS_PER_DUFF),
    )
}

fn refuse_funding_below_the_keys_minimum<'a>(
    funding: AssetLockFunding,
    keys: impl IntoIterator<Item = &'a IdentityPublicKey>,
    network_version: u32,
    user_fee_increase: UserFeeIncrease,
) -> Result<AssetLockFunding, PlatformWalletError> {
    let minimum_duffs = keys_minimum_duffs(keys, network_version, user_fee_increase)?;
    let raised = |floor: Option<u64>| Some(floor.unwrap_or(0).max(minimum_duffs));
    match funding {
        AssetLockFunding::FromWalletBalance { amount_duffs, .. }
            if amount_duffs < minimum_duffs =>
        {
            Err(PlatformWalletError::IdentityFundingBelowMinimum {
                funding_duffs: amount_duffs,
                minimum_duffs,
            }
            .before_dispatch())
        }
        AssetLockFunding::DrainWalletBalance {
            account_index,
            minimum_lock_duffs,
            operation,
        } => Ok(AssetLockFunding::DrainWalletBalance {
            account_index,
            minimum_lock_duffs: raised(minimum_lock_duffs),
            operation,
        }),
        AssetLockFunding::DrainAccountBalance {
            account,
            minimum_lock_duffs,
        } => Ok(AssetLockFunding::DrainAccountBalance {
            account,
            minimum_lock_duffs: raised(minimum_lock_duffs),
        }),
        funding => Ok(funding),
    }
}

fn refuse_a_lock_below_the_keys_minimum<'a>(
    amount_duffs: u64,
    keys: impl IntoIterator<Item = &'a IdentityPublicKey>,
    network_version: u32,
    user_fee_increase: UserFeeIncrease,
) -> Result<(), PlatformWalletError> {
    let minimum_duffs = keys_minimum_duffs(keys, network_version, user_fee_increase)?;
    if amount_duffs < minimum_duffs {
        return Err(PlatformWalletError::IdentityFundingBelowMinimum {
            funding_duffs: amount_duffs,
            minimum_duffs,
        }
        .before_dispatch());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use dash_sdk::SdkBuilder;
    use dashcore::{Transaction, Txid};
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
    use dpp::identity::KeyType;
    use dpp::state_transition::identity_create_transition::IdentityCreateTransition;
    use dpp::version::PlatformVersion;
    use key_wallet::bip32::ChildIndex;
    use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingAccount;
    use zeroize::Zeroizing;

    use super::super::signing_key::tests::wallet_with_signing_keys_on;
    use super::*;
    use crate::changeset::{IdentityKeyDerivationIndices, PersistenceErrorKind};
    use crate::error::is_instant_lock_timeout;
    use crate::test_support::persisters::RecordingPersister;
    use crate::wallet::asset_lock::tracked::{AssetLockStatus, TrackedAssetLock};
    use crate::wallet::identity::network::new_identity_keys;
    use crate::PaymentDelivery;

    const WALLET_SEED: [u8; 64] = [7; 64];

    fn stored_breadcrumb(
        store: &RecordingPersister,
        identity_id: Identifier,
        key_id: u32,
    ) -> Option<IdentityKeyDerivationIndices> {
        store
            .stored()
            .iter()
            .rev()
            .find_map(|(_, cs)| {
                cs.identity_keys
                    .as_ref()?
                    .upserts
                    .get(&(identity_id, key_id))
            })
            .expect("key stored")
            .derivation_indices
    }

    fn pq_identity(
        seed: &[u8; 64],
        network: dashcore::Network,
        index: u32,
        id_byte: u8,
    ) -> (Identity, Vec<u32>) {
        let keys = new_identity_keys(
            seed,
            network,
            index,
            PlatformVersion::latest().protocol_version,
        )
        .expect("keys")
        .keys;
        assert!(keys.iter().all(|k| k.key.key_type() == KeyType::ML_DSA_65));
        let key_ids = keys.iter().map(|k| k.key.id()).collect();
        let identity = Identity::V0(IdentityV0 {
            id: Identifier::from([id_byte; 32]),
            public_keys: keys.into_iter().map(|k| (k.key.id(), k.key)).collect(),
            balance: 0,
            revision: 0,
        });
        (identity, key_ids)
    }

    #[tokio::test]
    async fn should_consume_asset_lock_and_assign_pq_breadcrumbs_only_for_matching_wallet_seed() {
        // 1. Consumes asset lock even when storing the accepted identity fails
        let store = Arc::new(RecordingPersister::new());
        let w = wallet_with_signing_keys_on(SdkBuilder::new_mock().build().unwrap(), store.clone())
            .await;
        let iw = w.identity();
        let transaction = Transaction {
            version: 3,
            lock_time: 0,
            input: vec![],
            output: vec![],
            special_transaction_payload: None,
        };
        let out_point = OutPoint::new(transaction.txid(), 0);
        iw.write_wallet_info(|info| {
            info.tracked_asset_locks.insert(
                out_point,
                TrackedAssetLock {
                    operation_id: None,
                    out_point,
                    transaction,
                    account_index: 0,
                    funding_type: AssetLockFundingType::IdentityRegistration,
                    identity_index: 1,
                    amount: 10_000,
                    status: AssetLockStatus::ChainLocked,
                    proof: None,
                    shielded_recipient: None,
                },
            );
        })
        .await
        .unwrap();
        let id = Identity::V0(IdentityV0 {
            id: Identifier::from([0xA1; 32]),
            public_keys: BTreeMap::new(),
            balance: 0,
            revision: 0,
        });
        let baseline = store.buffered(&iw.wallet_id).len();
        store.fail_next_store(PersistenceErrorKind::Fatal);
        iw.finish_accepted_registration(&id, 1, Some(out_point), None)
            .await;
        iw.read_wallet_info(|info| {
            assert!(info.identity_manager.identity(&id.id()).is_some());
            assert_eq!(
                info.tracked_asset_locks[&out_point].status,
                AssetLockStatus::Consumed
            );
        })
        .await
        .unwrap();
        let buffered = store.buffered(&iw.wallet_id);
        let consumed = buffered[baseline..]
            .iter()
            .filter_map(|cs| cs.asset_locks.as_ref())
            .find_map(|locks| locks.asset_locks.get(&out_point))
            .expect("consumed lock stored");
        assert_eq!(consumed.status, AssetLockStatus::Consumed);

        // 2. PQ breadcrumbs: (a) own seed + resolver -> Some, (b) own seed + None -> None,
        // (c) other seed + own resolver -> None, (d) other seed + other resolver -> None
        const IDX: u32 = 1;
        const OTHER_SEED: [u8; 64] = [0x33; 64];
        for (id_seed, resolver_seed, id_byte, expect_bc) in [
            (WALLET_SEED, Some(WALLET_SEED), 0xB2, true),
            (WALLET_SEED, None, 0xB5, false),
            (OTHER_SEED, Some(WALLET_SEED), 0xB3, false),
            (OTHER_SEED, Some(OTHER_SEED), 0xB4, false),
        ] {
            let store = Arc::new(RecordingPersister::new());
            let w =
                wallet_with_signing_keys_on(SdkBuilder::new_mock().build().unwrap(), store.clone())
                    .await;
            let iw = w.identity();
            let (ident, kids) = pq_identity(&id_seed, iw.sdk.network, IDX, id_byte);
            let resolve = move || Ok(Zeroizing::new(resolver_seed.unwrap()));
            iw.finish_accepted_registration(
                &ident,
                IDX,
                None,
                resolver_seed
                    .is_some()
                    .then_some(&resolve as IdentityKeySeedResolver<'_>),
            )
            .await;
            iw.read_wallet_info(|info| {
                assert!(info.identity_manager.identity(&ident.id()).is_some())
            })
            .await
            .unwrap();
            for kid in kids {
                let expected = expect_bc.then_some(IdentityKeyDerivationIndices {
                    identity_index: IDX,
                    key_index: kid,
                });
                assert_eq!(stored_breadcrumb(&store, ident.id(), kid), expected);
            }
        }
    }

    #[test]
    fn should_enforce_funding_minimums_with_fee_increase_and_classify_timeouts() {
        let latest = PlatformVersion::latest();
        let pks: Vec<IdentityPublicKey> = new_identity_keys(
            &[0x5A; 64],
            dashcore::Network::Testnet,
            0,
            latest.protocol_version,
        )
        .unwrap()
        .keys
        .into_iter()
        .map(|k| k.key)
        .collect();
        let min_at = |inc| {
            IdentityCreateTransition::estimated_funding_for_keys(&pks, inc, latest)
                .unwrap()
                .div_ceil(CREDITS_PER_DUFF)
        };
        let min0 = min_at(0);
        let from_wallet = |amount_duffs| AssetLockFunding::FromWalletBalance {
            amount_duffs,
            account_index: 0,
            max_fee_duffs: None,
        };

        let err = refuse_funding_below_the_keys_minimum(
            from_wallet(min0 - 1),
            &pks,
            latest.protocol_version,
            0,
        )
        .unwrap_err();
        assert!(
            matches!(err.dispatched_source(), PlatformWalletError::IdentityFundingBelowMinimum { funding_duffs, minimum_duffs } if *funding_duffs == min0 - 1 && *minimum_duffs == min0)
        );
        assert_eq!(err.payment_delivery(), PaymentDelivery::NotSent);
        assert!(!err.is_retryable());
        assert!(
            matches!(refuse_funding_below_the_keys_minimum(from_wallet(min0), &pks, latest.protocol_version, 0), Ok(AssetLockFunding::FromWalletBalance { amount_duffs, .. }) if amount_duffs == min0)
        );

        for floor in [None, Some(1), Some(min0 + 7)] {
            let drain = AssetLockFunding::DrainAccountBalance {
                account: AssetLockFundingAccount::Bip44 {
                    account_index: ChildIndex::ZERO,
                },
                minimum_lock_duffs: floor,
            };
            assert!(matches!(
                refuse_funding_below_the_keys_minimum(drain, &pks, latest.protocol_version, 0).unwrap(),
                AssetLockFunding::DrainAccountBalance { minimum_lock_duffs: Some(r), .. } if r == floor.unwrap_or(0).max(min0)
            ));
        }
        let op = OutPoint::new(Txid::from_byte_array([9; 32]), 0);
        assert!(matches!(
            refuse_funding_below_the_keys_minimum(AssetLockFunding::FromExistingAssetLock { out_point: op, consume_invitation_voucher: false }, &pks, latest.protocol_version, 0),
            Ok(AssetLockFunding::FromExistingAssetLock { out_point: r, .. }) if r == op
        ));

        const INC: UserFeeIncrease = 2_000;
        let raised = min_at(INC);
        assert!(raised > min0);
        let err = refuse_funding_below_the_keys_minimum(
            from_wallet(min0),
            &pks,
            latest.protocol_version,
            INC,
        )
        .unwrap_err();
        assert!(
            matches!(err.dispatched_source(), PlatformWalletError::IdentityFundingBelowMinimum { funding_duffs, minimum_duffs } if *funding_duffs == min0 && *minimum_duffs == raised)
        );
        assert_eq!(err.payment_delivery(), PaymentDelivery::NotSent);
        assert!(refuse_funding_below_the_keys_minimum(
            from_wallet(raised),
            &pks,
            latest.protocol_version,
            INC
        )
        .is_ok());
        assert!(matches!(
            refuse_funding_below_the_keys_minimum(AssetLockFunding::DrainAccountBalance { account: AssetLockFundingAccount::Bip44 { account_index: ChildIndex::ZERO }, minimum_lock_duffs: None }, &pks, latest.protocol_version, INC),
            Ok(AssetLockFunding::DrainAccountBalance { minimum_lock_duffs: Some(r), .. }) if r == raised
        ));
        let err =
            refuse_a_lock_below_the_keys_minimum(raised - 1, &pks, latest.protocol_version, INC)
                .unwrap_err();
        assert!(
            matches!(err.dispatched_source(), PlatformWalletError::IdentityFundingBelowMinimum { minimum_duffs, .. } if *minimum_duffs == raised)
        );
        assert!(
            refuse_a_lock_below_the_keys_minimum(raised, &pks, latest.protocol_version, INC)
                .is_ok()
        );

        // InstantLock timeout classification
        assert!(is_instant_lock_timeout(
            &PlatformWalletError::FinalityTimeout(OutPoint {
                txid: Txid::from([0u8; 32]),
                vout: 0
            })
        ));
        assert!(!is_instant_lock_timeout(
            &PlatformWalletError::AssetLockExpired("CL not yet available".into())
        ));
        assert!(!is_instant_lock_timeout(
            &PlatformWalletError::AssetLockNotChainLocked {
                message: "missing".into(),
                after_broadcast: false
            }
        ));
        assert!(!is_instant_lock_timeout(
            &PlatformWalletError::AssetLockProofWait("not tracked".into())
        ));
    }
}
