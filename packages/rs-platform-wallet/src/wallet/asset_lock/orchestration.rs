//! Submission-side orchestration shared across asset-lock-funded
//! flows (identity registration, identity top-up, platform-address
//! funding, and shielded funding).

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use crate::changeset::ShieldedRecipientRaw;
use dashcore::OutPoint;
use dpp::prelude::AssetLockProof;
use key_wallet::bip32::DerivationPath;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;

pub(crate) use dash_sdk::platform::transition::asset_lock_submission::{
    needs_chain_lock_proof, submit_with_cl_height_retry,
};
use dash_sdk::platform::transition::put_settings::PutSettings;

use crate::broadcaster::TransactionBroadcaster;
use crate::error::{is_asset_lock_already_consumed, PlatformWalletError};
use crate::wallet::asset_lock::manager::AssetLockManager;
use crate::wallet::asset_lock::AssetLockOperationContext;

use super::build::{AssetLockBuildAmount, AssetLockBuiltObserver};

/// Bounded ChainLock wait used *only* by the shielded seed pool, where a
/// `FinalityTimeout` is a deliberate pacing signal — rapid back-to-back
/// batches chain unconfirmed L1 change outputs, and around core's
/// unconfirmed-ancestor depth limit IS/CL proofs stop arriving until a
/// block lands; the seed pool catches the timeout, pauses, and resumes
/// the tracked lock (see `shielded/seed_pool.rs`).
#[cfg(feature = "shielded")]
pub(crate) const CL_FALLBACK_TIMEOUT: Duration = Duration::from_secs(180);

/// Bounded ChainLock wait for the **already-consumed reconciliation** path
/// ([`AssetLockManager::reconcile_asset_lock_submit_result`]).
pub(crate) const RECONCILIATION_CHAIN_LOCK_TIMEOUT: Duration = Duration::from_secs(180);

pub(crate) const UNCONFIRMED_BROADCAST_PROOF_TIMEOUT: Duration = Duration::from_secs(180);

/// How to source the asset lock funding for an asset-lock-funded
/// Platform operation (identity registration, identity top-up,
/// platform-address funding).
///
/// Every variant produces a lock tracked by this wallet's
/// [`AssetLockManager`]. The IS→CL fallback paths (300s IS-timeout in
/// the resolver, Platform IS-rejection retry in the submission layer)
/// require the lock to be tracked so they can look it up by outpoint
/// and drive the wait. An earlier variant (`UseAssetLock`) accepted
/// an externally-built proof and skipped tracking — it broke the
/// IS→CL fallback unrecoverably because the lock was invisible to
/// `upgrade_to_chain_lock_proof` (which short-circuits with the typed
/// [`PlatformWalletError::AssetLockNotTracked`]). The variant was removed; future
/// callers that hold an external proof should register it through
/// `AssetLockManager` first, then use `FromExistingAssetLock`.
#[derive(Debug, Clone)]
pub enum AssetLockFunding {
    /// Build an asset lock from wallet UTXOs for the given amount.
    ///
    /// The caller passes the `AssetLockFundingType` into the resolver
    /// to select which BIP44 derivation family is used for the
    /// credit-output key:
    ///
    /// - `IdentityRegistration` — for identity register flows
    /// - `IdentityTopUp` — for identity top-up flows
    /// - `AssetLockAddressTopUp` — for platform-address funding flows
    /// - others — see [`AssetLockFundingType`]
    ///
    /// Funding is POOLED across `ASSET_LOCK_FUNDING_SOURCES`: coin
    /// selection draws from the union of the BIP44 and BIP32 accounts at
    /// `account_index` and every DashPay contact-receiving account, so
    /// the lock does not need its whole amount sitting in one account.
    /// Change returns to BIP44, the first source. Sources this wallet has
    /// nothing for are skipped.
    ///
    /// CoinJoin is deliberately not in that set — spending mixed outputs
    /// alongside transparent ones links them and undoes the mixing — so
    /// CoinJoin funding still exists solely as the whole-balance
    /// [`AssetLockFunding::DrainAccountBalance`] form (those accounts
    /// also have no change semantics).
    FromWalletBalance {
        amount_duffs: u64,
        account_index: u32,
    },

    /// Drain all ordinary pooled funding sources without creating change.
    /// The operation context preserves the exact outpoint on errors and panics.
    DrainWalletBalance {
        account_index: u32,
        minimum_lock_duffs: Option<u64>,
        operation: Arc<AssetLockOperationContext>,
    },

    /// Build an asset lock that drains a funding account's whole balance:
    /// every final UTXO of `account` is consumed and the lock value is
    /// `Σ inputs − fee`, computed by the key-wallet builder.
    ///
    /// This is the CoinJoin → Shielded path: mixed coins fund the asset
    /// lock directly (CoinJoin funding is drain-only — those accounts have
    /// no change semantics), so they never hop through a transparent BIP44
    /// address. A `Bip44` account is also accepted for a whole-balance
    /// BIP44 lock.
    DrainAccountBalance {
        account:
            key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingAccount,
        minimum_lock_duffs: Option<u64>,
    },

    /// Resume from a tracked asset lock identified by its outpoint
    /// (txid + output index).
    ///
    /// The asset lock must already be tracked by the
    /// [`AssetLockManager`]. The manager resumes from whatever stage
    /// the lock is at (built, broadcast, IS-locked, or chain-locked)
    /// and re-derives the credit-output derivation path; the
    /// signer-driven submission path then passes that path back to
    /// the same signer when constructing the consuming state
    /// transition.
    FromExistingAssetLock {
        out_point: OutPoint,
        /// Explicit authorization to consume an
        /// [`AssetLockFundingType::IdentityInvitation`]-typed lock — a
        /// DashPay invitation **bearer voucher** whose key was exported
        /// into a shared link. Only the invitation reclaim flow sets this;
        /// every generic resume/top-up path leaves it `false` and is
        /// refused invitation locks by the resolver, so a voucher can
        /// never be silently consumed into an unrelated local identity
        /// (which would invalidate the invitee's already-shared claim).
        consume_invitation_voucher: bool,
    },
}

/// Outcome of resolving an [`AssetLockFunding`] to a concrete
/// asset-lock proof + derivation path.
pub(crate) struct ResolvedFunding {
    pub(crate) proof: AssetLockProof,
    pub(crate) path: DerivationPath,
    pub(crate) tracked_out_point: Option<OutPoint>,
}

/// Outcome of [`AssetLockManager::resolve_funding_with_is_timeout_fallback`]:
/// either a fully-resolved funding triple, or an IS-timeout that the
/// caller can convert to a ChainLock retry using the recovered
/// outpoint.
pub(crate) enum FundingResolution {
    Resolved(ResolvedFunding),
    /// IS-lock didn't propagate within the asset-lock manager's wait
    /// window. The outpoint of the tracked-but-unproven lock is
    /// surfaced so the caller can drive an `upgrade_to_chain_lock_proof`
    /// retry without re-walking the tracked-asset-lock map.
    IsTimeout {
        out_point: OutPoint,
    },
}

pub(crate) fn out_point_from_proof(proof: &AssetLockProof) -> OutPoint {
    match proof {
        AssetLockProof::Instant(instant) => {
            OutPoint::new(instant.transaction().txid(), instant.output_index())
        }
        AssetLockProof::Chain(chain) => chain.out_point,
    }
}

impl<B: TransactionBroadcaster + ?Sized> AssetLockManager<B> {
    pub(crate) async fn reconcile_asset_lock_submit_result<T>(
        &self,
        result: Result<T, dash_sdk::Error>,
        out_point: &OutPoint,
        effective_proof: &AssetLockProof,
        chain_lock_timeout: Option<Duration>,
    ) -> Result<T, PlatformWalletError> {
        let error = match result {
            Ok(value) => return Ok(value),
            Err(error) => error,
        };
        if !is_asset_lock_already_consumed(&error, out_point) {
            return Err(PlatformWalletError::Sdk(error));
        }

        let chain_proof = match effective_proof {
            AssetLockProof::Chain(_) => Some(effective_proof.clone()),
            AssetLockProof::Instant(_) => {
                let bounded = chain_lock_timeout.or(Some(RECONCILIATION_CHAIN_LOCK_TIMEOUT));
                match self.upgrade_to_chain_lock_proof(out_point, bounded).await {
                    Ok(proof) => Some(proof),
                    Err(e) => {
                        tracing::warn!(
                            outpoint = %out_point,
                            error = %e,
                            timeout = ?bounded,
                            "could not obtain a ChainLock proof for an unauthenticated \
                             already-consumed report within the bound; reporting the lock \
                             as already consumed without retaining consumption-unknown state"
                        );
                        None
                    }
                }
            }
        };

        if let Some(chain_proof) = chain_proof {
            self.mark_asset_lock_consumption_unknown(out_point, chain_proof)
                .await?;
            tracing::warn!(
                outpoint = %out_point,
                "recorded unauthenticated already-consumed report as consumption unknown"
            );
        }

        Err(PlatformWalletError::AssetLockAlreadyConsumed(*out_point))
    }

    /// Submit `proof` through `submit` with the IS → ChainLock fallback every
    /// funding flow shares, returning the submit's result and the proof it
    /// carried.
    pub(crate) async fn submit_with_chain_lock_fallback<F, Fut, R>(
        &self,
        proof: AssetLockProof,
        settings: Option<PutSettings>,
        cl_wait: Option<Duration>,
        flow: &str,
        submit: F,
    ) -> Result<(Result<R, dash_sdk::Error>, AssetLockProof), PlatformWalletError>
    where
        F: Fn(AssetLockProof, Option<PutSettings>) -> Fut,
        Fut: Future<Output = Result<R, dash_sdk::Error>>,
    {
        let out_point = out_point_from_proof(&proof);
        let (result, effective_proof) =
            match submit_with_cl_height_retry(settings, |s| submit(proof.clone(), s)).await {
                Ok(submitted) => (Ok(submitted), proof),
                Err(e) if needs_chain_lock_proof(&e, &proof) => {
                    tracing::warn!(
                        "IS-lock proof unusable for {} (tx {}): {}; retrying with ChainLock proof",
                        flow,
                        out_point.txid,
                        e
                    );
                    let chain_proof = self
                        .upgrade_to_persisted_chain_lock_proof(&out_point, cl_wait)
                        .await?;
                    let result =
                        submit_with_cl_height_retry(settings, |s| submit(chain_proof.clone(), s))
                            .await;
                    (result, chain_proof)
                }
                Err(e) => (Err(e), proof),
            };
        if let Err(e) = &result {
            self.invalidate_rejected_chain_proof(&out_point, &effective_proof, e)
                .await;
        }
        Ok((result, effective_proof))
    }

    /// Rebuild a ChainLock proof for a lock whose IS-lock never propagated,
    /// **persist it**, and hand back the proof with the derivation path the
    /// caller needs to sign.
    pub(crate) async fn resolve_chain_proof_after_is_timeout(
        &self,
        out_point: &OutPoint,
        cl_wait: Option<Duration>,
    ) -> Result<(dpp::prelude::AssetLockProof, DerivationPath), PlatformWalletError> {
        let chain_proof = self
            .upgrade_to_persisted_chain_lock_proof(out_point, cl_wait)
            .await?;

        let (_, path) = self.resume_asset_lock(out_point, cl_wait).await?;
        Ok((chain_proof, path))
    }

    /// Resolve an [`AssetLockFunding`] to a concrete proof + path +
    /// (optional) tracked outpoint, capturing the IS-lock timeout case
    /// as a structured outcome so the caller can drive a CL retry.
    pub(crate) async fn resolve_funding_with_is_timeout_fallback<AS>(
        &self,
        funding: AssetLockFunding,
        funding_type: AssetLockFundingType,
        destination_index: u32,
        shielded_recipient: Option<ShieldedRecipientRaw>,
        asset_lock_signer: &AS,
        on_built: Option<&AssetLockBuiltObserver<'_>>,
    ) -> Result<FundingResolution, PlatformWalletError>
    where
        AS: ::key_wallet::signer::ExtendedPubKeySigner + Send + Sync,
    {
        match funding {
            AssetLockFunding::FromWalletBalance {
                amount_duffs,
                account_index,
            } => {
                match self
                    .create_funded_asset_lock_proof_observed(
                        amount_duffs,
                        account_index,
                        funding_type,
                        destination_index,
                        shielded_recipient,
                        asset_lock_signer,
                        on_built,
                    )
                    .await
                {
                    Ok((proof, path, out_point)) => {
                        Ok(FundingResolution::Resolved(ResolvedFunding {
                            proof,
                            path,
                            tracked_out_point: Some(out_point),
                        }))
                    }
                    Err(PlatformWalletError::FinalityTimeout(out_point)) => {
                        Ok(FundingResolution::IsTimeout { out_point })
                    }
                    Err(e) => Err(e),
                }
            }
            AssetLockFunding::DrainWalletBalance {
                account_index,
                minimum_lock_duffs,
                operation,
            } => {
                if funding_type != AssetLockFundingType::AssetLockShieldedAddressTopUp {
                    return Err(PlatformWalletError::AssetLockTransaction(
                        "pooled wallet drain is available only for shielded funding".into(),
                    ));
                }
                match self
                    .create_wallet_drain_asset_lock_proof(
                        account_index,
                        minimum_lock_duffs,
                        funding_type,
                        destination_index,
                        shielded_recipient,
                        asset_lock_signer,
                        &operation,
                        on_built,
                    )
                    .await
                {
                    Ok((proof, path, out_point)) => {
                        Ok(FundingResolution::Resolved(ResolvedFunding {
                            proof,
                            path,
                            tracked_out_point: Some(out_point),
                        }))
                    }
                    Err(PlatformWalletError::FinalityTimeout(out_point)) => {
                        Ok(FundingResolution::IsTimeout { out_point })
                    }
                    Err(error) => Err(error),
                }
            }
            AssetLockFunding::DrainAccountBalance {
                account,
                minimum_lock_duffs,
            } => {
                match self
                    .create_funded_asset_lock_proof_with_funding_observed(
                        AssetLockBuildAmount::DrainAll { minimum_lock_duffs },
                        account,
                        funding_type,
                        destination_index,
                        shielded_recipient,
                        asset_lock_signer,
                        on_built,
                    )
                    .await
                {
                    Ok((proof, path, out_point)) => {
                        Ok(FundingResolution::Resolved(ResolvedFunding {
                            proof,
                            path,
                            tracked_out_point: Some(out_point),
                        }))
                    }
                    Err(PlatformWalletError::FinalityTimeout(out_point)) => {
                        Ok(FundingResolution::IsTimeout { out_point })
                    }
                    Err(e) => Err(e),
                }
            }
            AssetLockFunding::FromExistingAssetLock {
                out_point,
                consume_invitation_voucher,
            } => {
                let (actual_funding_type, actual_identity_index, status) = self
                    .tracked_resume_metadata(&out_point)
                    .await
                    .ok_or(PlatformWalletError::AssetLockNotTracked(out_point))?;
                if status.is_consumed() {
                    return Err(PlatformWalletError::AssetLockAlreadyConsumed(out_point));
                }
                let invitation_reclaim = authorized_invitation_reclaim(
                    actual_funding_type,
                    funding_type,
                    consume_invitation_voucher,
                );
                if !invitation_reclaim {
                    validate_existing_asset_lock_role(
                        out_point,
                        funding_type,
                        destination_index,
                        actual_funding_type,
                        actual_identity_index,
                    )?;
                }
                match self
                    .resume_asset_lock(&out_point, Some(Duration::from_secs(300)))
                    .await
                {
                    Ok((proof, path)) => Ok(FundingResolution::Resolved(ResolvedFunding {
                        proof,
                        path,
                        tracked_out_point: Some(out_point),
                    })),
                    Err(PlatformWalletError::FinalityTimeout(timed_out)) => {
                        Ok(FundingResolution::IsTimeout {
                            out_point: timed_out,
                        })
                    }
                    Err(e) => Err(e),
                }
            }
        }
    }
}

fn authorized_invitation_reclaim(
    actual_funding_type: AssetLockFundingType,
    expected_funding_type: AssetLockFundingType,
    consume_invitation_voucher: bool,
) -> bool {
    actual_funding_type == AssetLockFundingType::IdentityInvitation
        && consume_invitation_voucher
        && matches!(
            expected_funding_type,
            AssetLockFundingType::IdentityRegistration | AssetLockFundingType::IdentityTopUp
        )
}

/// Authorize a tracked one-shot output for the operation that is about to
/// consume it. Identity registration and bound top-up paths must match their
/// identity index; an unbound top-up is deliberately eligible for any target.
/// Invitation vouchers never pass this generic validator—the explicit reclaim
/// authorization above is the only bypass.
fn validate_existing_asset_lock_role(
    out_point: OutPoint,
    expected_funding_type: AssetLockFundingType,
    expected_identity_index: u32,
    actual_funding_type: AssetLockFundingType,
    actual_identity_index: u32,
) -> Result<(), PlatformWalletError> {
    let eligible = match expected_funding_type {
        AssetLockFundingType::IdentityRegistration => {
            actual_funding_type == AssetLockFundingType::IdentityRegistration
                && actual_identity_index == expected_identity_index
        }
        AssetLockFundingType::IdentityTopUp => {
            (actual_funding_type == AssetLockFundingType::IdentityTopUp
                && actual_identity_index == expected_identity_index)
                || actual_funding_type == AssetLockFundingType::IdentityTopUpNotBound
        }
        _ => actual_funding_type == expected_funding_type,
    };
    if eligible {
        Ok(())
    } else {
        Err(PlatformWalletError::AssetLockFundingMismatch {
            out_point,
            expected_funding_type,
            expected_identity_index,
            actual_funding_type,
            actual_identity_index,
        })
    }
}

#[cfg(test)]
mod tests;
