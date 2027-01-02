//! Identity registration and top-up flows.

use crate::WalletResult;
use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};

use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
use dashcore::OutPoint;
use dpp::balances::credits::CREDITS_PER_DUFF;
use dpp::fee::Credits;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::hash::IdentityPublicKeyHashMethodsV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::Identity;
use dpp::identity::IdentityPublicKey;
use dpp::identity::KeyID;
use dpp::identity::Purpose;
use dpp::identity::SecurityLevel;
use dpp::prelude::{AssetLockProof, Identifier, UserFeeIncrease};
use dpp::state_transition::identity_create_transition::IdentityCreateTransition;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use futures::future::join_all;
use key_wallet::bip32::DerivationPath;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;

use dash_sdk::platform::transition::broadcast::TypedWaitResult;
use dash_sdk::platform::transition::put_settings::PutSettings;
use dash_sdk::platform::transition::top_up_identity::TopUpIdentityWithWaitResult;
use dash_sdk::platform::types::identity::PublicKeyHash;
use dash_sdk::platform::types::identity_with_keys::fetch_large_identity;

use crate::changeset::AssetLockRecipient;
use crate::error::PlatformWalletError;
use crate::outbox::kind::IdentityCreateOrigin;
use crate::outbox::record::Gate;
use crate::wallet::asset_lock::orchestration::{
    hold_resumable_lock, out_point_from_proof, FundingResolution, ResolvedFunding,
};
use crate::wallet::asset_lock::sync::tracking::not_an_unbound_top_up;
use crate::wallet::asset_lock::unfinished::{LockReconciliation, NewLockPayment};
use crate::wallet::asset_lock::{min_top_up_duffs, AssetLockBuiltObserver, AssetLockFunding};
use crate::wallet::identity::network::key_admission::refuse_keys_the_network_refuses_now;
use crate::wallet::identity::network::new_identity_keys::{
    identity_funding_minimum, new_lock_funding_minimum, IdentityKeySeedResolver,
};
use crate::write_evidence::{split_typed_wait, WriteEvidence, WriteStep, Written};
use crate::BlockTime;

use super::*;

/// A registered identity and the registration slot its keys are derived at.
#[derive(Debug, Clone, PartialEq)]
pub struct RegisteredAtSlot {
    pub identity: Identity,
    pub identity_index: u32,
}

/// What the funding of a registration came to ([`IdentityWallet::fund_registration`]).
pub(crate) enum RegistrationFunding {
    /// The lock is proved, and nothing of the registration is signed yet.
    Funded(FundedRegistration),
    /// An earlier attempt had registered the identity: nothing is left to sign.
    Registered(RegisteredAtSlot),
}

/// A proved asset lock, and what a registration it pays for records of it.
pub(crate) struct FundedRegistration {
    pub(crate) out_point: OutPoint,
    pub(crate) proof: AssetLockProof,
    /// The path of the key that signs for the lock.
    pub(crate) path: DerivationPath,
    /// What the lock was made for.
    pub(crate) origin: IdentityCreateOrigin,
    /// The keys checked against the wallet's seed.
    pub(crate) seed_verified: BTreeSet<KeyID>,
}

/// Refuses `keys` unless key 0 is the MASTER authentication key that signs an identity create.
pub(crate) fn refuse_keys_without_a_master(
    keys: &BTreeMap<KeyID, IdentityPublicKey>,
) -> WalletResult<()> {
    let refusal = match keys.get(&0) {
        Some(key)
            if key.security_level() == SecurityLevel::MASTER
                && key.purpose() == Purpose::AUTHENTICATION =>
        {
            return Ok(())
        }
        Some(_) => {
            "keys[0] must be a MASTER-level AUTHENTICATION key (required to sign the \
             IdentityCreate transition)"
        }
        None if keys.is_empty() => "keys must contain at least one identity public key",
        None => "keys must include key id=0 with MASTER security level",
    };
    Err(PlatformWalletError::InvalidIdentityData(
        refusal.to_string(),
    ))
}

impl IdentityWallet {
    /// A new lock for a registration is paid only when Platform proves that none of the keys the
    /// registration would register is registered. Refuses the registration of `keys` otherwise.
    ///
    /// Platform refuses a registration, and charges its lock, when the hash of any of its keys is in
    /// the index of the keys that belong to one identity alone
    /// (`validate_unique_identity_public_key_hashes_in_state`). [`PublicKeyHash`] looks a hash up in
    /// that index too, so every key is asked about, whatever its type, and the answer for each is
    /// the one Platform's own check would get. A key several identities may have, such as a
    /// hash-only or a key exchange one, is not in the index: an identity that shares only such keys
    /// with this registration refuses nothing, neither here nor there.
    ///
    /// The wallet may not hold the identity found: it was removed from the device, another device
    /// registered it, or no scan has found it since the wallet was restored. A key without an
    /// answer is not proved to be free, so it refuses the registration as well.
    async fn refuse_keys_registered_on_platform(
        &self,
        keys: &BTreeMap<KeyID, IdentityPublicKey>,
    ) -> WalletResult<()> {
        let hashes = keys
            .iter()
            .map(|(key_id, key)| Ok((*key_id, PublicKeyHash(key.public_key_hash()?))))
            .collect::<Result<Vec<_>, ProtocolError>>()
            .map_err(|error| PlatformWalletError::InvalidIdentityData(error.to_string()))?;
        let answers = join_all(hashes.into_iter().map(|(key_id, hash)| async move {
            let holder = fetch_large_identity(&self.core.sdk, hash, None).await;
            (key_id, holder)
        }))
        .await;
        let mut unanswered = None;
        for (key_id, holder) in answers {
            match holder {
                Ok((Some(identity), _)) => {
                    return Err(PlatformWalletError::InvalidParameter(format!(
                        "key {key_id} of this registration is already registered on Platform, by \
                         identity {}: nothing was paid. Load that identity if it is yours, or \
                         register at another identity slot",
                        identity.id()
                    )))
                }
                Ok((None, _)) => {}
                Err(error) => unanswered = Some(error),
            }
        }
        match unanswered {
            None => Ok(()),
            Some(error) => Err(PlatformWalletError::Sdk(error)),
        }
    }

    /// Gets the asset lock that pays for a registration at `identity_index` proved: builds it, or
    /// resumes the one `funding` names. Nothing of the registration itself is signed or sent. The
    /// steps, in order, are those [`PlatformWallet::register_identity_with_funding`] documents.
    ///
    /// [`PlatformWallet::register_identity_with_funding`]: crate::PlatformWallet::register_identity_with_funding
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn fund_registration<AS>(
        &self,
        funding: AssetLockFunding,
        identity_index: u32,
        keys: &BTreeMap<KeyID, IdentityPublicKey>,
        asset_lock_signer: &AS,
        key_seed: Option<IdentityKeySeedResolver<'_>>,
        user_fee_increase: UserFeeIncrease,
    ) -> WalletResult<RegistrationFunding>
    where
        AS: ::key_wallet::signer::ExtendedPubKeySigner + Send + Sync,
    {
        let mut admission = None;
        let (funding, origin, seed_verified) = match funding {
            AssetLockFunding::FromExistingAssetLock {
                out_point,
                consume_invitation_voucher,
            } => {
                // The lock pays the registration of the slot it was built for, and the keys
                // must be the wallet's at that slot: both refused before anything is relayed
                // or signed, so a funded lock never registers the keys of another slot.
                let origin = self
                    .asset_locks
                    .refuse_a_lock_another_registration_holds(
                        &out_point,
                        identity_index,
                        consume_invitation_voucher,
                    )
                    .await?;
                match self
                    .check_a_resumed_registration(
                        &out_point,
                        origin,
                        identity_index,
                        keys,
                        key_seed,
                        user_fee_increase,
                    )
                    .await
                {
                    Ok(ResumedLock::Unused { seed_verified }) => (funding, origin, seed_verified),
                    Ok(ResumedLock::Registered(registered)) => {
                        return Ok(RegistrationFunding::Registered(registered))
                    }
                    // The lock is proved used and the same resume can still take its identity in,
                    // so it is named as held whatever its row's status, `RecoveredFromChain`
                    // included.
                    Err(error @ PlatformWalletError::IdentityLookupFailed { .. }) => {
                        return Err(hold_resumable_lock(error, Some(out_point)))
                    }
                    Err(error) => {
                        return Err(self
                            .asset_locks
                            .funded_lock_error(error, Some(out_point))
                            .await)
                    }
                }
            }
            funding => {
                let network_version =
                    refuse_keys_the_network_refuses_now(&self.core.sdk, keys.values()).await?;
                let funding = refuse_funding_below_the_keys_minimum(
                    funding,
                    keys.values(),
                    network_version,
                    user_fee_increase,
                )?;
                self.refuse_slot_of_a_sent_registration(identity_index, None)
                    .await
                    .map_err(PlatformWalletError::before_dispatch)?;
                // Last of the checks: a host warns its user about this refusal, so the payment
                // has to be one that can go through.
                admission =
                    Some(
                        Box::pin(self.refuse_beside_an_unfinished_lock(
                            NewLockPayment::Registration,
                            key_seed,
                        ))
                        .await
                        .map_err(PlatformWalletError::before_dispatch)?,
                    );
                // Only now: the look at the earlier locks takes an identity one of them registered
                // with these keys into the wallet, and a refusal here would leave it out.
                self.refuse_keys_registered_on_platform(keys)
                    .await
                    .map_err(PlatformWalletError::before_dispatch)?;
                // The record of the registration names the keys that were checked, and it is
                // written before the keys are signed for.
                let seed_verified = self
                    .seed_verified_key_ids_from(
                        key_seed,
                        identity_index,
                        keys.values(),
                        "register_identity_with_funding",
                    )
                    .await;
                (funding, IdentityCreateOrigin::Registration, seed_verified)
            }
        };

        let resolution = self
            .asset_locks
            .resolve_funding_with_is_timeout_fallback(
                funding,
                AssetLockFundingType::IdentityRegistration,
                identity_index,
                None,
                admission.as_ref(),
                asset_lock_signer,
                None,
            )
            .await?;
        let (proof, path) = match resolution {
            FundingResolution::Resolved(ResolvedFunding { proof, path, .. }) => (proof, path),
            FundingResolution::IsTimeout { out_point } => {
                tracing::warn!(
                    "IS-lock did not propagate within 300s for funded identity registration \
                     (tx {}), falling back to ChainLock proof",
                    out_point.txid
                );
                self.asset_locks
                    .resolve_chain_proof_after_is_timeout(&out_point, None)
                    .await?
            }
        };
        Ok(RegistrationFunding::Funded(FundedRegistration {
            out_point: out_point_from_proof(&proof),
            proof,
            path,
            origin,
            seed_verified,
        }))
    }

    /// The checks a registration resumed from the tracked lock at `out_point`, which was made for
    /// `origin`, passes before the lock is relayed or anything is signed.
    async fn check_a_resumed_registration(
        &self,
        out_point: &OutPoint,
        origin: IdentityCreateOrigin,
        identity_index: u32,
        keys: &BTreeMap<KeyID, IdentityPublicKey>,
        key_seed: Option<IdentityKeySeedResolver<'_>>,
        user_fee_increase: UserFeeIncrease,
    ) -> WalletResult<ResumedLock> {
        let key_seed = key_seed.ok_or_else(|| {
            PlatformWalletError::InvalidParameter(
                "a registration resumed from a tracked asset lock needs the wallet's seed, to \
                 check that its keys are derived at the lock's identity slot"
                    .to_string(),
            )
        })?;
        // An earlier attempt may have registered the identity with the write of it lost here:
        // then it is taken in, and nothing is signed or sent.
        let reconciled =
            Box::pin(self.reconcile_unfinished_lock(out_point, Some((identity_index, key_seed))))
                .await;
        match reconciled {
            Ok(LockReconciliation::Consumed {
                identity: Some(identity),
            }) => return Ok(ResumedLock::Registered(identity)),
            Ok(LockReconciliation::Consumed { identity: None }) => {
                return Err(PlatformWalletError::AssetLockAlreadyConsumed(*out_point))
            }
            Ok(
                LockReconciliation::Unconsumed
                | LockReconciliation::ReadFailed
                | LockReconciliation::NotServed,
            ) => {}
            Err(error) => return Err(error),
        }
        // Read once: a host may ask its user for it.
        let seed = key_seed()?;
        let seed_verified = self
            .refuse_keys_not_derived_at_slot(&seed, *out_point, identity_index, keys.values())
            .await?;
        self.refuse_to_send_a_lock_below_the_keys_minimum(
            out_point,
            keys,
            user_fee_increase,
            refuse_keys_the_network_refuses_now(&self.core.sdk, keys.values()),
        )
        .await?;
        // Last of the checks, so that a refused resume leaves the lock for any slot.
        match origin {
            IdentityCreateOrigin::Registration => {
                self.take_slot_for_lock(out_point, identity_index, &seed)
                    .await?;
            }
            IdentityCreateOrigin::InvitationReclaim | IdentityCreateOrigin::InvitationClaim => {
                self.refuse_slot_of_a_sent_registration(identity_index, Some(out_point))
                    .await?;
            }
        }
        Ok(ResumedLock::Unused { seed_verified })
    }

    /// Refuses the lock at `out_point` when the resume would send it and it holds less than an
    /// identity registering `keys` needs. `network_version` asks the network, only for a lock the
    /// resume would send, which protocol version it runs, and refuses keys it does not take.
    async fn refuse_to_send_a_lock_below_the_keys_minimum(
        &self,
        out_point: &OutPoint,
        keys: &BTreeMap<KeyID, IdentityPublicKey>,
        user_fee_increase: UserFeeIncrease,
        network_version: impl Future<Output = WalletResult<u32>>,
    ) -> WalletResult<()> {
        let amount_to_send = || {
            self.asset_locks
                .amount_of_a_lock_a_resume_would_send(out_point)
        };
        if amount_to_send().await.is_none() {
            return Ok(());
        }
        let network_version = network_version.await?;
        // Asked again: an earlier send may have been proved final while the network answered, and
        // the resume then sends nothing. The other way round needs no check: a lock that loses its
        // ChainLock proof is on the chain already.
        match amount_to_send().await {
            Some(amount_duffs) => refuse_a_lock_below_the_keys_minimum(
                amount_duffs,
                keys.values(),
                network_version,
                user_fee_increase,
            ),
            None => Ok(()),
        }
    }

    /// `proof`, or a ChainLock proof of the same lock when `proof` costs more to archive than the
    /// lock can pay for and a ChainLock proof does not. `rest` is what Platform proved is left of
    /// a lock that a failed attempt has charged; without it the lock holds its whole value.
    pub(crate) async fn registration_proof<'a>(
        &self,
        proof: AssetLockProof,
        rest: Option<Credits>,
        keys: impl Iterator<Item = &'a IdentityPublicKey> + Clone,
        user_fee_increase: UserFeeIncrease,
        platform_version: &PlatformVersion,
    ) -> Result<AssetLockProof, PlatformWalletError> {
        let AssetLockProof::Instant(instant) = &proof else {
            return Ok(proof);
        };
        if platform_version.dpp.methods.archive_fee.is_none() {
            return Ok(proof);
        }
        let credits = match rest {
            Some(rest) => rest,
            None => {
                let output = instant.output().ok_or_else(|| {
                    PlatformWalletError::AssetLockTransaction(
                        "missing registration credit output".into(),
                    )
                })?;
                output.value.checked_mul(CREDITS_PER_DUFF).ok_or_else(|| {
                    PlatformWalletError::AssetLockTransaction(
                        "registration lock value overflows credits".into(),
                    )
                })?
            }
        };
        let proof_bytes = proof
            .serialized_len_in_state_transition()
            .map_err(dash_sdk::Error::Protocol)? as u64;
        let required = IdentityCreateTransition::estimated_funding_for_keys_with_proof_bytes(
            keys.clone(),
            proof_bytes,
            user_fee_increase,
            platform_version,
        )
        .map_err(dash_sdk::Error::Protocol)?;
        // Wait only when the compact proof brings the estimate within budget.
        // A conservative estimate alone must never strand a funded lock.
        if credits < required
            && credits
                >= IdentityCreateTransition::estimated_funding_for_keys(
                    keys,
                    user_fee_increase,
                    platform_version,
                )
                .map_err(dash_sdk::Error::Protocol)?
        {
            return self
                .asset_locks
                .upgrade_to_persisted_chain_lock_proof(&out_point_from_proof(&proof), None)
                .await;
        }
        Ok(proof)
    }
}

/// What the checks of a resumed registration found of its lock.
enum ResumedLock {
    /// Nothing shows that the lock is used up.
    Unused { seed_verified: BTreeSet<KeyID> },
    /// The lock had registered this identity.
    Registered(RegisteredAtSlot),
}

/// Holds a new lock funding an identity create that registers `keys`, submitted with
/// `user_fee_increase`, to what it must hold at the network's protocol version `network_version`
/// ([`new_lock_funding_minimum`]), rounded up to whole duffs.
fn refuse_funding_below_the_keys_minimum<'a>(
    funding: AssetLockFunding,
    keys: impl IntoIterator<Item = &'a IdentityPublicKey>,
    network_version: u32,
    user_fee_increase: UserFeeIncrease,
) -> WalletResult<AssetLockFunding> {
    let minimum_duffs = new_lock_funding_minimum(keys, network_version, user_fee_increase)?
        .div_ceil(CREDITS_PER_DUFF);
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
            minimum_recipient_credits,
            minimum_lock_duffs,
            operation,
        } => Ok(AssetLockFunding::DrainWalletBalance {
            account_index,
            minimum_recipient_credits,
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

/// Refuses a lock a resume would send that cannot pay for the first submission of the create
/// ([`identity_funding_minimum`]). Its amount is fixed, so unlike a new one it is not asked for the
/// room further attempts may need: it can still succeed without one.
fn refuse_a_lock_below_the_keys_minimum<'a>(
    amount_duffs: u64,
    keys: impl IntoIterator<Item = &'a IdentityPublicKey>,
    network_version: u32,
    user_fee_increase: UserFeeIncrease,
) -> WalletResult<()> {
    let minimum_duffs = identity_funding_minimum(keys, network_version, user_fee_increase)?
        .div_ceil(CREDITS_PER_DUFF);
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
    /// The counterpart, for top-ups, of
    /// [`register_identity_with_funding`](crate::PlatformWallet::register_identity_with_funding):
    ///
    /// 1. Look up the identity by `identity_id` in the local
    ///    `IdentityManager`. Return `IdentityNotFound` if missing. For a new
    ///    lock, refuse while an unfinished lock of this wallet pays the same
    ///    identity ([`PlatformWalletError::UnfinishedAssetLocks`]): resume
    ///    that one, or acknowledge it to pay again. One that this look
    ///    proves used refuses the call once, with the identity's balance
    ///    read again ([`PlatformWalletError::EarlierAssetLocksUsed`]).
    /// 2. Resolve the [`AssetLockFunding`] to an asset-lock proof. An
    ///    invitation taken back is then refused, with its lock held, while a
    ///    registration from the same lock may still execute
    ///    ([`PlatformWalletError::PendingOperationInProgress`]).
    /// 3. Submit via `Identity::top_up_identity_with_signer` inside
    ///    `submit_with_cl_height_retry`, with IS→CL fallback on
    ///    Core-side timeout and Platform-side rejection.
    /// 4. Persist the new credit balance + remove the tracked asset
    ///    lock. Best-effort: Platform has already accepted, so a local
    ///    bookkeeping failure is logged, not propagated.
    ///
    /// Returns the recorded balance with what the wait for the top-up established
    /// ([`WriteStep::IdentityTopUp`]).
    pub async fn top_up_identity_with_funding<AS>(
        &self,
        identity_id: &Identifier,
        funding: AssetLockFunding,
        asset_lock_signer: &AS,
        settings: Option<PutSettings>,
    ) -> WalletResult<Written<u64>>
    where
        AS: ::key_wallet::signer::ExtendedPubKeySigner + Send + Sync,
    {
        let topped_up = self
            .top_up_managed_identity_with_funding(identity_id, funding, asset_lock_signer, settings)
            .await?;
        Ok(topped_up.map(|(_proved, recorded)| recorded))
    }

    /// [`Self::top_up_identity_with_funding`], returning both the balance
    /// Platform proved for this top-up and the one recorded on the identity
    /// (which keeps a newer balance sync already stored). The managed API
    /// reports the recorded one; a resume reports the proved one.
    async fn top_up_managed_identity_with_funding<AS>(
        &self,
        identity_id: &Identifier,
        funding: AssetLockFunding,
        asset_lock_signer: &AS,
        settings: Option<PutSettings>,
    ) -> WalletResult<Written<(u64, u64)>>
    where
        AS: ::key_wallet::signer::ExtendedPubKeySigner + Send + Sync,
    {
        let funding = apply_top_up_minimum(funding, settings)?;
        let looked_up = {
            self.core
                .ledger()
                .read()
                .await
                .map_err(|_| {
                    PlatformWalletError::WalletNotFound(
                        "Wallet info not found in wallet manager".to_string(),
                    )
                })
                .and_then(|info| {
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
        };
        let (identity, identity_index) = match looked_up {
            Ok(found) => found,
            Err(error) => return Err(self.pre_submit_top_up_error(error, &funding).await),
        };

        // Steps 2–3. A resumed unbound top-up lock pays this identity only if
        // its row recorded it; a new lock is bound and records nothing.
        let waited = self
            .submit_top_up_with_funding(
                &identity,
                funding,
                AssetLockFundingType::IdentityTopUp,
                identity_index,
                asset_lock_signer,
                settings,
                None,
            )
            .await?;

        // Step 4 (best-effort): persist the new balance. The tracked lock was
        // already consumed in step 3.
        Ok(self.settle_core_top_up(identity_id, waited).await)
    }

    /// Records the balance a Core-funded top-up's wait proved on the identity, if this wallet
    /// holds it ([`Self::record_core_top_up_balance`]), and hands back the proved balance and
    /// the one to report, with what that wait established.
    pub(crate) async fn settle_core_top_up(
        &self,
        identity_id: &Identifier,
        waited: TypedWaitResult<u64>,
    ) -> Written<(u64, u64)> {
        let (proved, wait) = split_typed_wait(waited);
        let recorded = self
            .record_core_top_up_balance(identity_id, proved, wait.metadata.clone())
            .await;
        Written {
            value: (proved, recorded),
            evidence: WriteEvidence::waited(WriteStep::IdentityTopUp, wait),
        }
    }

    /// Top up someone else's identity — one this wallet does not manage —
    /// from the wallet's Core balance.
    ///
    /// 1. Fetch the identity from Platform (proved) instead of the local
    ///    `IdentityManager`. An identity Platform does not know is
    ///    [`PlatformWalletError::IdentityNotFound`], and a lookup that
    ///    fails (transport or proof) is
    ///    [`PlatformWalletError::IdentityLookupFailed`]; nothing is built.
    ///    Nor is a new lock while an unfinished lock of this wallet pays the
    ///    same identity ([`PlatformWalletError::UnfinishedAssetLocks`]):
    ///    resume that one, or acknowledge it to pay again. One that this look
    ///    proves used refuses the call once
    ///    ([`PlatformWalletError::EarlierAssetLocksUsed`]).
    /// 2. Fund the lock from the wallet's unbound top-up account
    ///    (`IdentityTopUpNotBound`, DIP-9), which needs no registration
    ///    index. The lock's row records `identity_id` and is stored before
    ///    the lock is broadcast, so an interrupted top-up resumes to this
    ///    identity and to no other (see
    ///    [`Self::resume_identity_top_up_to_recorded_recipient`]). Requires a
    ///    persister declaring `IDENTITY_RECIPIENT_TOP_UP` (atomic changesets,
    ///    funding indices and identity recipients).
    /// 3. Submit the `IdentityTopUp` with the same IS→CL fallbacks as the
    ///    managed top-up, and return the identity's proved new balance.
    /// 4. Consume the tracked lock. Nothing is added to the identity
    ///    manager; if the wallet does hold this identity, its local balance
    ///    is updated as on the managed route.
    ///
    /// `funding` may also be an existing unbound lock that recorded this
    /// identity; a lock recording another identity is refused.
    ///
    /// `on_built` receives the outpoint of a newly built lock before its row
    /// is stored or the lock is broadcast (see [`AssetLockBuiltObserver`]).
    /// Once it ran, a failed call may have left that lock tracked and
    /// resumable to `identity_id`: resume it by that outpoint rather than
    /// building another, or the identity may be paid twice. It does not run
    /// when the call fails before anything is built (an unknown identity, a
    /// failed lookup, an unfinished lock that pays the identity, a persister
    /// that cannot record the recipient) or for an existing lock.
    ///
    /// Returns the proved balance with what the wait for the top-up established
    /// ([`WriteStep::IdentityTopUp`]).
    pub async fn top_up_external_identity_with_funding<AS>(
        &self,
        identity_id: &Identifier,
        funding: AssetLockFunding,
        asset_lock_signer: &AS,
        settings: Option<PutSettings>,
        on_built: Option<&AssetLockBuiltObserver<'_>>,
    ) -> WalletResult<Written<u64>>
    where
        AS: ::key_wallet::signer::ExtendedPubKeySigner + Send + Sync,
    {
        let funding = apply_top_up_minimum(funding, settings)?;
        // A failed lookup is classed by `pre_submit_top_up_error`.
        let identity = match self.fetch_identity_to_pay(identity_id).await {
            Ok(identity) => identity,
            Err(error) => return Err(self.pre_submit_top_up_error(error, &funding).await),
        };

        // A new unbound lock reports its outpoint before its row is stored or
        // anything is sent, so a failure before the report sent nothing: it
        // is `NotSent` even when its variant alone would read as maybe sent
        // (a missing persister capability, a wallet gone during the build).
        let new_lock = funding.funds_a_new_lock();
        let built = AtomicBool::new(false);
        let observe_built = |out_point| {
            built.store(true, Ordering::Relaxed);
            if let Some(on_built) = on_built {
                on_built(out_point);
            }
        };
        let waited = self
            .submit_top_up_with_funding(
                &identity,
                funding,
                AssetLockFundingType::IdentityTopUpNotBound,
                0,
                asset_lock_signer,
                settings,
                Some(&observe_built),
            )
            .await
            .map_err(|error| {
                if new_lock && !built.load(Ordering::Relaxed) {
                    error.before_dispatch()
                } else {
                    error
                }
            })?;
        // The caller may name an identity this wallet holds after all; its
        // local balance then follows Platform's, as on the managed route. The
        // proved balance is what this route reports, not the local one: on
        // metadata no newer than the cached balance's, the local record keeps
        // the cached value, which can predate this top-up.
        Ok(self
            .settle_core_top_up(identity_id, waited)
            .await
            .map(|(proved, _recorded)| proved))
    }

    /// Assign the identity an unassigned unbound top-up lock pays
    /// ([`TrackedAssetLock::is_unassigned_identity_top_up`]), after checking
    /// that Platform knows it: an assignment is permanent, so a mistyped id
    /// would otherwise strand the lock. An unknown identity is
    /// [`PlatformWalletError::IdentityNotFound`], a failed lookup
    /// [`PlatformWalletError::IdentityLookupFailed`], and nothing is assigned.
    /// Afterwards a resume pays this identity and refuses any other.
    ///
    /// Also refused on a backend that cannot keep the assignment
    /// (`PersistenceCapabilities::IDENTITY_RECIPIENT_TOP_UP`), for a lock
    /// that is not an unbound top-up, for a consumed lock
    /// ([`PlatformWalletError::AssetLockAlreadyConsumed`]), and for a lock
    /// recording another identity
    /// ([`PlatformWalletError::AssetLockIdentityRecipientMismatch`]). A lock
    /// that records no recipient was not built with one (it was rebuilt from
    /// the chain or recovered from a host's record), so Platform may already
    /// have used it: it is assigned only with `acknowledge_unknown_consumption`,
    /// and is
    /// [`PlatformWalletError::AssetLockConsumptionUnknown`] otherwise: Platform
    /// uses an outpoint once, so if it already used this one the resume is
    /// refused there and reports the lock consumed, and nothing is paid twice.
    ///
    /// The backend records the recipient alone, and only once that is
    /// committed does a resume see it. A refused backend write
    /// ([`PlatformWalletError::Persistence`]) stores nothing of this call, but
    /// the backend may already record another recipient (it refuses to
    /// overwrite one). Another error does not establish that the lock is still
    /// unassigned either: the backend may have committed before a sweep, a
    /// consumption or another recipient on the row was found. After any error,
    /// read the tracked lock before offering another identity. A lock the backend no
    /// longer stores, or one swept meanwhile, is refused. A wallet removed or
    /// re-created under its id while the identity was looked up is
    /// [`PlatformWalletError::WalletRemovedBeforeSend`], with nothing
    /// assigned.
    ///
    /// [`TrackedAssetLock::is_unassigned_identity_top_up`]: crate::wallet::asset_lock::tracked::TrackedAssetLock::is_unassigned_identity_top_up
    pub async fn assign_identity_top_up_recipient(
        &self,
        out_point: &dashcore::OutPoint,
        identity_id: &Identifier,
        acknowledge_unknown_consumption: bool,
    ) -> WalletResult<()> {
        self.fetch_identity_to_pay(identity_id).await?;
        self.asset_locks
            .assign_identity_top_up_recipient(
                out_point,
                *identity_id,
                acknowledge_unknown_consumption,
                self.core.generation(),
            )
            .await
    }

    /// The class of a top-up's failure before its funding is resolved (the
    /// identity lookup). For a tracked existing lock it is a funded lock's:
    /// the lock went out before this call, so it is named as held while a
    /// resume can take it on, and otherwise (recovered from the chain,
    /// consumed) the error is `MaybeSent`, never a `NotSent` that invites
    /// funding another lock. A new lock, or an outpoint the wallet does not
    /// track, has sent nothing yet.
    async fn pre_submit_top_up_error(
        &self,
        error: PlatformWalletError,
        funding: &AssetLockFunding,
    ) -> PlatformWalletError {
        match funding {
            AssetLockFunding::FromExistingAssetLock { out_point, .. }
                if self
                    .asset_locks
                    .tracked_resume_metadata(out_point)
                    .await
                    .is_some() =>
            {
                self.asset_locks
                    .funded_lock_error(error, Some(*out_point))
                    .await
            }
            AssetLockFunding::FromExistingAssetLock { .. } => error,
            AssetLockFunding::FromWalletBalance { .. }
            | AssetLockFunding::DrainWalletBalance { .. }
            | AssetLockFunding::DrainAccountBalance { .. } => error.before_dispatch(),
        }
    }

    /// Fetch an identity this wallet may not manage, before anything pays it. A lock already
    /// funded can pay no other identity, so the number of keys its owner gave it must not stop
    /// the payment: it is read as [`fetch_large_identity`] does.
    async fn fetch_identity_to_pay(&self, identity_id: &Identifier) -> WalletResult<Identity> {
        fetch_large_identity(&self.core.sdk, *identity_id, None)
            .await
            .map(|(identity, _)| identity)
            .map_err(|source| PlatformWalletError::IdentityLookupFailed {
                identity_id: *identity_id,
                source,
            })?
            .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))
    }

    /// Resume an interrupted identity top-up to the identity its lock pays.
    /// The caller names no identity, so a host's recovery cannot redirect
    /// someone else's top-up into one of its own identities, and needs no
    /// classifier of its own: this one call resumes any top-up lock.
    ///
    /// - A bound top-up lock (`IdentityTopUp`) pays the wallet's identity at
    ///   its registration index, read from the lock's derivation path. If
    ///   the wallet does not hold that identity yet, the result is
    ///   [`PlatformWalletError::AssetLockIdentityNotLoaded`].
    /// - An unbound top-up lock (`IdentityTopUpNotBound`) pays the identity
    ///   its row recorded. One that records none (rebuilt from the chain) is
    ///   [`PlatformWalletError::AssetLockRecipientUnknown`] until the user
    ///   assigns one.
    ///
    /// An identity this wallet holds is topped up through
    /// [`Self::top_up_identity_with_funding`] (which also updates its local
    /// balance); any other through
    /// [`Self::top_up_external_identity_with_funding`]. Returns the identity
    /// paid and its proved new balance, with what the wait for the top-up
    /// established ([`WriteStep::IdentityTopUp`]). Any other lock is
    /// [`PlatformWalletError::AssetLockFundingMismatch`].
    pub async fn resume_identity_top_up_to_recorded_recipient<AS>(
        &self,
        out_point: dashcore::OutPoint,
        asset_lock_signer: &AS,
        settings: Option<PutSettings>,
    ) -> WalletResult<Written<(Identifier, u64)>>
    where
        AS: ::key_wallet::signer::ExtendedPubKeySigner + Send + Sync,
    {
        let lock = self
            .asset_locks
            .tracked_resume_metadata(&out_point)
            .await
            .ok_or(PlatformWalletError::AssetLockNotTracked(out_point))?;
        // A consumed lock pays no one, whatever identity it is for; say so
        // first, as the unassigned listing and assignment do.
        if lock.status.is_consumed()
            && matches!(
                lock.funding_type,
                AssetLockFundingType::IdentityTopUp | AssetLockFundingType::IdentityTopUpNotBound
            )
        {
            return Err(PlatformWalletError::AssetLockAlreadyConsumed(out_point));
        }
        let recipient = {
            let state = self.core.ledger().read().await.ok();
            let identities = state.as_ref().map(|info| &info.identity_manager);
            match lock.funding_type {
                AssetLockFundingType::IdentityTopUp => identities
                    .and_then(|manager| manager.wallet_identities.get(&self.core.wallet_id))
                    .and_then(|by_index| by_index.get(&lock.identity_index))
                    .map(|managed| managed.identity.id())
                    .ok_or(PlatformWalletError::AssetLockIdentityNotLoaded {
                        out_point,
                        identity_index: lock.identity_index,
                    })
                    .map(|identity_id| (identity_id, true)),
                AssetLockFundingType::IdentityTopUpNotBound => lock
                    .identity_recipient
                    .ok_or(PlatformWalletError::AssetLockRecipientUnknown(out_point))
                    .map(|identity_id| {
                        // Only a signing-capable identity of this wallet takes
                        // the managed route: an observed one has no index.
                        let managed = identities.is_some_and(|manager| {
                            manager
                                .wallet_identity(&self.core.wallet_id, &identity_id)
                                .is_some()
                        });
                        (identity_id, managed)
                    }),
                _ => {
                    return Err(not_an_unbound_top_up(
                        out_point,
                        lock.funding_type,
                        lock.identity_index,
                    ))
                }
            }
        };
        let (identity_id, managed) = match recipient {
            Ok(recipient) => recipient,
            // No one to pay now, but a lock Platform has already used needs no recipient. With one,
            // the resume below makes this check.
            Err(error) => {
                return Err(
                    match Box::pin(self.asset_locks.reconcile_with_outpoint(&out_point)).await {
                        Ok(LockReconciliation::Consumed { .. }) => {
                            PlatformWalletError::AssetLockAlreadyConsumed(out_point)
                        }
                        // Classed by the row as the read left it.
                        _ => self.asset_locks.resume_error(error, &out_point).await,
                    },
                );
            }
        };
        let funding = AssetLockFunding::FromExistingAssetLock {
            out_point,
            consume_invitation_voucher: false,
        };
        let topped_up = if managed {
            // The balance proved for this top-up, which this API promises,
            // not a newer one sync may already have recorded.
            self.top_up_managed_identity_with_funding(
                &identity_id,
                funding,
                asset_lock_signer,
                settings,
            )
            .await?
            .map(|(proved, _recorded)| proved)
        } else {
            // An existing lock: nothing is built, so nothing to observe.
            self.top_up_external_identity_with_funding(
                &identity_id,
                funding,
                asset_lock_signer,
                settings,
                None,
            )
            .await?
        };
        Ok(topped_up.map(|new_balance| (identity_id, new_balance)))
    }

    /// Record a top-up's proved new balance on the identity, if this wallet
    /// holds it, and return the balance to report. Best-effort: Platform has
    /// ALREADY accepted the top-up, so a missing local wallet must NOT
    /// propagate as `Err` (the caller would report failure for credits that
    /// exist on chain). The stale local balance self-heals on the next
    /// identity re-sync. Same posture as register's step 4.
    async fn record_core_top_up_balance(
        &self,
        identity_id: &Identifier,
        new_balance: u64,
        metadata: ResponseMetadata,
    ) -> u64 {
        match self.core.ledger().write().await {
            Ok(mut info) => info
                .identity_manager
                .managed_identity_mut(identity_id)
                .map_or(new_balance, |managed| {
                    managed.persist_confirmed_balance(
                        new_balance,
                        BlockTime::from(metadata),
                        &self.persister,
                    )
                }),
            Err(_) => {
                tracing::warn!(
                    identity = %identity_id,
                    "identity top-up accepted on Platform but wallet info was not found \
                     locally; skipping balance persistence"
                );
                new_balance
            }
        }
    }

    /// Steps 2–3 of a Core-funded top-up, shared by the managed
    /// ([`Self::top_up_identity_with_funding`]) and external
    /// ([`Self::top_up_external_identity_with_funding`]) routes: resolve the
    /// funding to a proof (with the IS→CL fallback), submit the
    /// `IdentityTopUp` for `identity`, and reconcile the result. The lock pays
    /// `identity`: a new unbound lock records it, and an existing unbound
    /// lock must have recorded it. Once Platform has accepted the top-up the
    /// tracked lock is consumed (best-effort: a cleanup failure is logged, not
    /// reported). Returns the proved new balance with what the wait
    /// established. `on_built` receives the outpoint of a newly built lock.
    #[allow(clippy::too_many_arguments)]
    async fn submit_top_up_with_funding<AS>(
        &self,
        identity: &Identity,
        funding: AssetLockFunding,
        funding_type: AssetLockFundingType,
        identity_index: u32,
        asset_lock_signer: &AS,
        settings: Option<PutSettings>,
        on_built: Option<&AssetLockBuiltObserver<'_>>,
    ) -> WalletResult<TypedWaitResult<u64>>
    where
        AS: ::key_wallet::signer::ExtendedPubKeySigner + Send + Sync,
    {
        let admission = if funding.funds_a_new_lock() {
            // The build refuses this too. Asked here first, so that no host warns its user about a
            // payment that cannot go through.
            if funding_type == AssetLockFundingType::IdentityTopUpNotBound {
                self.asset_locks
                    .require_identity_recipient_persistence()
                    .map_err(PlatformWalletError::before_dispatch)?;
            }
            let payment = NewLockPayment::TopUp {
                identity_id: identity.id(),
            };
            Some(
                Box::pin(self.refuse_beside_an_unfinished_lock(payment, None))
                    .await
                    .map_err(PlatformWalletError::before_dispatch)?,
            )
        } else {
            None
        };
        let ResolvedFunding {
            proof,
            path,
            tracked_out_point,
        } = match self
            .asset_locks
            .resolve_funding_with_is_timeout_fallback(
                funding,
                funding_type,
                identity_index,
                Some(AssetLockRecipient::Identity(identity.id())),
                admission.as_ref(),
                asset_lock_signer,
                on_built,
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
                    .resolve_top_up_chain_proof_after_is_timeout(&out_point, None, identity.id())
                    .await?;
                ResolvedFunding {
                    proof: chain_proof,
                    path,
                    tracked_out_point: Some(out_point),
                }
            }
        };

        let proof_out_point = out_point_from_proof(&proof);
        let waited = self
            .asset_locks
            .with_funded_lock(tracked_out_point, async {
                // Last, as the proof may have taken long.
                if let Some(out_point) = tracked_out_point {
                    self.refuse_beside_an_operation_of(out_point)?;
                }
                let (submit_result, effective_proof) = self
                    .asset_locks
                    .submit_with_chain_lock_fallback(
                        proof,
                        settings,
                        None,
                        "identity top-up",
                        asset_lock_signer,
                        |proof, s, asset_lock_signer| {
                            let path = &path;
                            async move {
                                identity
                                    .top_up_identity_with_signer_with_wait_result(
                                        &self.core.sdk,
                                        proof,
                                        path,
                                        &*asset_lock_signer,
                                        s,
                                    )
                                    .await
                            }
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
        if let Some(out_point) = tracked_out_point {
            // Cleanup failure here can only mean WalletNotFound (the wallet
            // handle that just topped up the identity vanished). Platform has
            // accepted the top-up, so reporting it as an error would mislead.
            if let Err(e) = self.asset_locks.consume_asset_lock(&out_point).await {
                tracing::warn!(
                    outpoint = %out_point,
                    error = %e,
                    "consume_asset_lock failed after successful Platform submit"
                );
            }
        }
        Ok(waited)
    }

    /// Refuse a top-up from the lock at `out_point` while a pending operation that this lock pays
    /// for may still execute ([`PlatformWalletError::PendingOperationInProgress`]). An invitation
    /// taken back pays for a new identity or for a top-up, whichever Platform sees first, so the
    /// user would not know which of the two the voucher went to.
    fn refuse_beside_an_operation_of(&self, out_point: OutPoint) -> WalletResult<()> {
        let gate = Gate::AssetLockOutPoint(out_point);
        Ok(self
            .core
            .outbox
            .ensure_gates_free(self.core.wallet_id, &[gate])?)
    }
}

/// Hold a new top-up lock to [`min_top_up_duffs`] at the fee increase of
/// `settings`, before anything is looked up, built or broadcast. An amount
/// below it is refused; an account drain
/// (`DrainAccountBalance`) gets it as its floor, which the builder enforces on
/// the built lock before tracking or broadcasting it. A pooled wallet drain
/// (`DrainWalletBalance`) gets the floor too, but the funding resolver refuses
/// that form for every funding type but shielded funding, so a top-up never
/// builds one. An existing lock's amount is already fixed.
fn apply_top_up_minimum(
    funding: AssetLockFunding,
    settings: Option<PutSettings>,
) -> WalletResult<AssetLockFunding> {
    let min_duffs = min_top_up_duffs(PutSettings::effective_user_fee_increase(settings.as_ref()))?;
    let floor = |minimum: Option<u64>| Some(minimum.unwrap_or(0).max(min_duffs));
    match funding {
        AssetLockFunding::FromWalletBalance { amount_duffs, .. } if amount_duffs < min_duffs => {
            Err(PlatformWalletError::InvalidParameter(format!(
                "a top-up of {amount_duffs} duffs is below the minimum top-up asset-lock \
                 balance of {min_duffs} duffs"
            )))
        }
        AssetLockFunding::DrainAccountBalance {
            account,
            minimum_lock_duffs,
        } => Ok(AssetLockFunding::DrainAccountBalance {
            account,
            minimum_lock_duffs: floor(minimum_lock_duffs),
        }),
        AssetLockFunding::DrainWalletBalance {
            account_index,
            minimum_recipient_credits,
            minimum_lock_duffs,
            operation,
        } => Ok(AssetLockFunding::DrainWalletBalance {
            account_index,
            minimum_recipient_credits,
            minimum_lock_duffs: floor(minimum_lock_duffs),
            operation,
        }),
        funding => Ok(funding),
    }
}

#[cfg(test)]
mod tests;
