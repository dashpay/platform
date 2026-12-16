//! Identity registration and top-up flows.

use std::collections::BTreeMap;

use dashcore::OutPoint;
use dpp::balances::credits::CREDITS_PER_DUFF;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::v0::IdentityV0;
use dpp::identity::Identity;
use dpp::identity::IdentityPublicKey;
use dpp::identity::Purpose;
use dpp::identity::SecurityLevel;
use dpp::prelude::{Identifier, UserFeeIncrease};
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;

use dash_sdk::platform::transition::put_identity::PutIdentity;
use dash_sdk::platform::transition::put_settings::PutSettings;
use dash_sdk::platform::transition::top_up_identity::TopUpIdentityWithMetadata;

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
    /// Register a new asset-lock-funded identity on Platform.
    ///
    /// Single entry point for every register-with-asset-lock case:
    ///
    /// 1. Pre-flight — validate `keys_map[0]` is a MASTER +
    ///    AUTHENTICATION key (the IdentityCreate transition itself
    ///    must be signed by a MASTER-level identity key, and we pin
    ///    that role on id=0 by convention); check the keys at the
    ///    network's proved protocol version and at the SDK's; and, for a
    ///    new lock, refuse an amount below the wallet's estimate of what an
    ///    identity create with these keys, submitted with the user fee
    ///    increase of `settings`, takes from it at the network's version
    ///    ([`PlatformWalletError::IdentityFundingBelowMinimum`], before
    ///    anything is built). A resumed lock that this resume would relay with
    ///    no finality proof (`Built` or `Broadcast`, its record not proving it
    ///    final) has its keys checked and is refused the same way for its
    ///    recorded amount, before it is relayed, whatever its recorded status;
    ///    it stays tracked and held, and an earlier send may still confirm. A
    ///    resumed lock with a proof goes on without a relay and is not refused
    ///    for its amount.
    /// 2. Resolve the [`AssetLockFunding`] to an asset-lock proof +
    ///    derivation path.
    /// 3. Submit via
    ///    `Identity::put_to_platform_and_wait_for_response_with_signer`
    ///    inside `submit_with_cl_height_retry`, with IS→CL fallback
    ///    on **both** Core-side timeout (`FinalityTimeout`) and
    ///    Platform-side rejection
    ///    (`InvalidInstantAssetLockProofSignatureError`).
    /// 4. On success, add the confirmed identity to the local
    ///    `IdentityManager` and record each key's derivation breadcrumb.
    ///    Best-effort: Platform has already accepted, so a local
    ///    bookkeeping failure is logged, not propagated. A secp256k1-family
    ///    key takes its breadcrumb by type. A key of another type the wallet
    ///    derives (`ML_DSA_65` among them) takes one only when `key_seed` is
    ///    given, the seed it gives is this wallet's, and the key the wallet
    ///    derives from that seed at `(identity_index, key_id)` is the
    ///    registered key; `key_seed` is asked for once, after Platform
    ///    accepted, and only when such a key is registered. A seed of another
    ///    wallet counts as no seed. Without one such a key signs from the
    ///    copy the host stored until a load by index or a discovery scan
    ///    finds the identity by its post-quantum master key and checks its
    ///    keys against the seed, which gives them their breadcrumbs.
    /// 5. Remove the tracked asset lock (if any) — the credit output
    ///    has been consumed, so the entry is no longer needed.
    ///
    /// # The IS→CL fallback path
    ///
    /// The Core-side timeout fallback is the architectural fix this iter introduces. Before,
    /// `create_funded_asset_lock_proof`'s 300s IS-lock timeout was terminal: a chain-locked but
    /// IS-unlocked asset-lock would leave the funded DASH stranded. The fix uses the **same**
    /// asset-lock signer for the CL retry — no priv-key materialisation Rust-side — so the "no
    /// private keys outside Swift, even briefly between operations" architectural invariant is
    /// preserved.
    ///
    /// # Idempotency note
    ///
    /// The IS→CL retry waits for the ChainLock without a bound (a broadcast lock is pending, never
    /// failed). If the CL retry itself fails, the asset-lock stays tracked (cleanup only runs on
    /// Platform success), carrying the ChainLock proof, so subsequent registration attempts can
    /// resume via `FromExistingAssetLock`.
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
        AS: ::key_wallet::signer::ExtendedPubKeySigner + Send + Sync,
    {
        if keys_map.is_empty() {
            return Err(PlatformWalletError::InvalidIdentityData(
                "keys_map must contain at least one identity public key".to_string(),
            ));
        }
        {
            use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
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
        }

        let user_fee_increase = settings
            .and_then(|settings| settings.user_fee_increase)
            .unwrap_or(0);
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
        } = match self
            .asset_locks
            .resolve_funding_with_is_timeout_fallback(
                funding,
                AssetLockFundingType::IdentityRegistration,
                identity_index,
                None,
                asset_lock_signer,
                None,
            )
            .await?
        {
            FundingResolution::Resolved(rf) => rf,
            FundingResolution::IsTimeout { out_point } => {
                tracing::warn!(
                    "IS-lock did not propagate within 300s for funded identity registration \
                     (tx {}), falling back to ChainLock proof",
                    out_point.txid
                );
                let (chain_proof, path) = self
                    .asset_locks
                    .resolve_chain_proof_after_is_timeout(&out_point, None)
                    .await?;
                ResolvedFunding {
                    proof: chain_proof,
                    path,
                    tracked_out_point: Some(out_point),
                }
            }
        };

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
                // Again before submitting, at the version the network proves now: waiting for
                // the lock's proof may have taken it across an upgrade. A refusal here, the
                // version not being provable included, leaves the lock held for a resume.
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

        // Step 4 (best-effort): bookkeeping — add to local
        // IdentityManager + record key derivation breadcrumbs.
        //
        // Platform has ALREADY accepted the registration, so a local
        // bookkeeping failure must NOT propagate as `Err` — the caller
        // would report failure for an identity that exists on chain,
        // and the early return would skip Step 5's `consume_asset_lock`,
        // leaving the spent lock in the Resumable Funding list where a
        // Resume gets Platform's deterministic "lock already consumed"
        // rejection. A missed local add is not restored by a routine
        // re-sync; see `IdentityManager::record_new_identity`. This mirrors
        // `register_from_addresses` Step 3.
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
}

/// The duffs a lock funding an identity create that registers `keys`, submitted with
/// `user_fee_increase`, must hold at the network's protocol version `network_version`: the
/// estimate of what the create needs (`IdentityCreateTransition::estimated_funding_for_keys`),
/// rounded up to whole duffs.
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

impl IdentityWallet {
    /// Top up an existing identity's credit balance.
    ///
    /// Mirror of [`register_identity_with_funding`](Self::register_identity_with_funding)
    /// for top-ups:
    ///
    /// 1. Look up the identity by `identity_id` in the local
    ///    `IdentityManager`. Return `IdentityNotFound` if missing.
    /// 2. Resolve the [`AssetLockFunding`] to an asset-lock proof.
    /// 3. Submit via `Identity::top_up_identity_with_signer` inside
    ///    `submit_with_cl_height_retry`, with IS→CL fallback on
    ///    Core-side timeout and Platform-side rejection (same as
    ///    register).
    /// 4. Persist the new credit balance + remove the tracked asset
    ///    lock. Best-effort: Platform has already accepted, so a local
    ///    bookkeeping failure is logged, not propagated.
    pub async fn top_up_identity_with_funding<AS>(
        &self,
        identity_id: &Identifier,
        funding: AssetLockFunding,
        asset_lock_signer: &AS,
        settings: Option<PutSettings>,
    ) -> Result<u64, PlatformWalletError>
    where
        AS: ::key_wallet::signer::ExtendedPubKeySigner + Send + Sync,
    {
        let (identity, identity_index) = {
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
            let index = manager
                .identity_index(identity_id)
                .ok_or(PlatformWalletError::IdentityIndexNotSet(*identity_id))?;
            (identity, index)
        };

        let ResolvedFunding {
            proof,
            path,
            tracked_out_point,
        } = match self
            .asset_locks
            .resolve_funding_with_is_timeout_fallback(
                funding,
                AssetLockFundingType::IdentityTopUp,
                identity_index,
                None,
                asset_lock_signer,
                None,
            )
            .await?
        {
            FundingResolution::Resolved(rf) => rf,
            FundingResolution::IsTimeout { out_point } => {
                tracing::warn!(
                    "IS-lock did not propagate within 300s for funded identity top-up \
                     (tx {}), falling back to ChainLock proof",
                    out_point.txid
                );
                let (chain_proof, path) = self
                    .asset_locks
                    .resolve_chain_proof_after_is_timeout(&out_point, None)
                    .await?;
                ResolvedFunding {
                    proof: chain_proof,
                    path,
                    tracked_out_point: Some(out_point),
                }
            }
        };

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

        // Step 4 (best-effort): persist the new balance + clean up the
        // tracked lock.
        //
        // Platform has ALREADY accepted the top-up, so a missing local
        // wallet must NOT propagate as `Err` — the caller would report
        // failure for credits that exist on chain, and the early return
        // would skip the `consume_asset_lock` below, leaving the spent
        // lock in the Resumable Funding list where a Resume gets
        // Platform's deterministic "lock already consumed" rejection.
        // The stale local balance self-heals on the next identity
        // re-sync. Same posture as register's Step 4.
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
        if let Some(out_point) = tracked_out_point {
            if let Err(e) = self.asset_locks.consume_asset_lock(&out_point).await {
                tracing::warn!(
                    outpoint = %out_point,
                    error = %e,
                    "consume_asset_lock failed after successful Platform submit"
                );
            }
        }

        Ok(new_balance)
    }
}

#[cfg(test)]
mod tests;
