//! Identity registration and top-up flows.

use crate::WalletResult;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};

use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
use dashcore::OutPoint;
use dpp::balances::credits::CREDITS_PER_DUFF;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::v0::IdentityV0;
use dpp::identity::Identity;
use dpp::identity::IdentityPublicKey;
use dpp::identity::KeyID;
use dpp::identity::Purpose;
use dpp::identity::SecurityLevel;
use dpp::prelude::{AssetLockProof, Identifier, UserFeeIncrease};
use dpp::state_transition::identity_create_transition::IdentityCreateTransition;
use dpp::version::PlatformVersion;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;

use dash_sdk::platform::transition::put_identity::PutIdentity;
use dash_sdk::platform::transition::put_settings::PutSettings;
use dash_sdk::platform::transition::top_up_identity::TopUpIdentityWithMetadata;
use dash_sdk::platform::Fetch;

use crate::changeset::AssetLockRecipient;
use crate::error::PlatformWalletError;
use crate::wallet::asset_lock::orchestration::{
    hold_resumable_lock, out_point_from_proof, FundingResolution, ResolvedFunding,
};
use crate::wallet::asset_lock::sync::tracking::not_an_unbound_top_up;
use crate::wallet::asset_lock::unfinished::{LockReconciliation, NewLockPayment};
use crate::wallet::asset_lock::{min_top_up_duffs, AssetLockBuiltObserver, AssetLockFunding};
use crate::wallet::identity::network::key_admission::refuse_keys_the_network_refuses_now;
use crate::wallet::identity::network::new_identity_keys::{
    identity_funding_minimum, IdentityKeySeedResolver,
};
use crate::wallet::identity::state::manager::NewIdentityKeyOrigin;
use crate::BlockTime;

use super::*;

/// A registered identity and the registration slot its keys are derived at.
#[derive(Debug, Clone, PartialEq)]
pub struct RegisteredAtSlot {
    pub identity: Identity,
    pub identity_index: u32,
}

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
    ///    for its amount. Before those checks a resume
    ///    (`AssetLockFunding::FromExistingAssetLock`) is refused, with nothing
    ///    relayed or signed, when `identity_index` is not the slot the tracked
    ///    registration lock was built for
    ///    ([`PlatformWalletError::AssetLockRegistrationSlotMismatch`]; an
    ///    invitation lock reclaimed with `consume_invitation_voucher` registers
    ///    at any slot, and a lock rebuilt from the chain, whose slot is not
    ///    known, at any slot neither the wallet nor Platform has an identity
    ///    at: the resume records that slot on the lock before it relays or
    ///    signs anything), and when a key of `keys_map` is not the key the wallet
    ///    derives at `identity_index` for its key id and type
    ///    ([`PlatformWalletError::IdentityKeysNotDerivedAtSlot`], the lock held).
    ///    A resume reads the seed through `key_seed` for that check, before
    ///    submitting, and is refused without one. Between the slot check and
    ///    the key check the lock is reconciled with what Platform proves about
    ///    it: when an earlier attempt already registered the identity, that
    ///    identity is taken into the wallet and returned, with nothing signed or
    ///    sent (its keys are the ones registered then, not `keys_map`), and a
    ///    lock used up otherwise is
    ///    [`PlatformWalletError::AssetLockAlreadyConsumed`]. When the lock is
    ///    proved used but its identity could not be read, the resume ends with
    ///    [`PlatformWalletError::IdentityLookupFailed`] and holds the lock, so
    ///    resuming it again asks for the identity again. A read of the lock that
    ///    fails, or that the network does not serve, changes nothing.
    ///
    ///    A new lock, last of these checks, is refused while any registration lock of this wallet
    ///    is unfinished, whatever its slot
    ///    ([`PlatformWalletError::UnfinishedAssetLocks`]): the earlier registration may still
    ///    execute, and then both pay. Platform is asked about those locks first, and `key_seed` is
    ///    read for each it proves used, to take the identity it registered into the wallet. The
    ///    lock is checked for once more where it is built, so of two registrations started at once
    ///    one is refused.
    /// 2. Resolve the [`AssetLockFunding`] to an asset-lock proof +
    ///    derivation path.
    /// 3. Switch to a ChainLock proof first if its estimate fits the lock
    ///    and the actual InstantSend proof would cost too much to archive. Submit via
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
    ///    registered key; for a new lock `key_seed` is asked for here, after
    ///    Platform accepted, and only when such a key is registered (a resume
    ///    asked for it once in step 1, and its check stands). A seed of another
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
    ///
    /// # The slot's hold
    ///
    /// A failure with nothing sent ends the hold a provisioning keeps on `identity_index`
    /// ([`Self::provision_new_identity_keys`]), so the slot can be provisioned again.
    #[allow(clippy::too_many_arguments)]
    pub async fn register_identity_with_funding<S, AS>(
        &self,
        funding: AssetLockFunding,
        identity_index: u32,
        keys_map: BTreeMap<u32, IdentityPublicKey>,
        identity_signer: &S,
        asset_lock_signer: &AS,
        key_seed: Option<IdentityKeySeedResolver<'_>>,
        settings: Option<PutSettings>,
    ) -> WalletResult<Identity>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        AS: ::key_wallet::signer::ExtendedPubKeySigner + Send + Sync,
    {
        self.register_identity_with_funding_and_slot(
            funding,
            identity_index,
            keys_map,
            identity_signer,
            asset_lock_signer,
            key_seed,
            settings,
        )
        .await
        .map(|registered| registered.identity)
    }

    /// [`Self::register_identity_with_funding`], returning the slot of the identity too: a resume
    /// can return one an earlier attempt registered, which the wallet holds at another slot than
    /// `identity_index` when its lock was rebuilt from the chain.
    #[allow(clippy::too_many_arguments)]
    pub async fn register_identity_with_funding_and_slot<S, AS>(
        &self,
        funding: AssetLockFunding,
        identity_index: u32,
        keys_map: BTreeMap<u32, IdentityPublicKey>,
        identity_signer: &S,
        asset_lock_signer: &AS,
        key_seed: Option<IdentityKeySeedResolver<'_>>,
        settings: Option<PutSettings>,
    ) -> WalletResult<RegisteredAtSlot>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        AS: ::key_wallet::signer::ExtendedPubKeySigner + Send + Sync,
    {
        let registered = self
            .register_identity_with_funding_at_slot(
                funding,
                identity_index,
                keys_map,
                identity_signer,
                asset_lock_signer,
                key_seed,
                settings,
            )
            .await;
        self.settle_identity_slot(identity_index, &registered);
        registered
    }

    #[allow(clippy::too_many_arguments)]
    async fn register_identity_with_funding_at_slot<S, AS>(
        &self,
        mut funding: AssetLockFunding,
        identity_index: u32,
        keys_map: BTreeMap<u32, IdentityPublicKey>,
        identity_signer: &S,
        asset_lock_signer: &AS,
        key_seed: Option<IdentityKeySeedResolver<'_>>,
        settings: Option<PutSettings>,
    ) -> WalletResult<RegisteredAtSlot>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        AS: ::key_wallet::signer::ExtendedPubKeySigner + Send + Sync,
    {
        // Refused before the funding is resolved: for a new lock nothing was built or sent
        // (`NotSent`, which also ends a provisioning's hold on the slot); a resumed lock keeps
        // its conservative class.
        if keys_map.is_empty() {
            return Err(
                funding.refused_before_funding(PlatformWalletError::InvalidIdentityData(
                    "keys_map must contain at least one identity public key".to_string(),
                )),
            );
        }
        {
            use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
            match keys_map.get(&0) {
                Some(k)
                    if k.security_level() == SecurityLevel::MASTER
                        && k.purpose() == Purpose::AUTHENTICATION => {}
                Some(_) => {
                    return Err(funding.refused_before_funding(
                        PlatformWalletError::InvalidIdentityData(
                            "keys_map[0] must be a MASTER-level AUTHENTICATION key \
                             (required to sign the IdentityCreate transition)"
                                .to_string(),
                        ),
                    ));
                }
                None => {
                    return Err(funding.refused_before_funding(
                        PlatformWalletError::InvalidIdentityData(
                            "keys_map must include key id=0 with MASTER security level".to_string(),
                        ),
                    ));
                }
            }
        }

        let user_fee_increase = settings
            .and_then(|settings| settings.user_fee_increase)
            .unwrap_or(0);
        let mut key_ids_checked_against_the_seed = None;
        let mut admission = None;
        match &funding {
            AssetLockFunding::FromExistingAssetLock {
                out_point,
                consume_invitation_voucher,
            } => {
                // The lock pays the registration of the slot it was built for, and the keys
                // must be the wallet's at that slot: both refused before anything is relayed
                // or signed, so a funded lock never registers the keys of another slot.
                self.asset_locks
                    .refuse_a_lock_another_registration_holds(
                        out_point,
                        identity_index,
                        *consume_invitation_voucher,
                    )
                    .await?;
                let Some(key_seed) = key_seed else {
                    return Err(self
                        .asset_locks
                        .funded_lock_error(
                            PlatformWalletError::InvalidParameter(
                                "a registration resumed from a tracked asset lock needs the \
                                 wallet's seed, to check that its keys are derived at the lock's \
                                 identity slot"
                                    .to_string(),
                            ),
                            Some(*out_point),
                        )
                        .await);
                };
                // An earlier attempt may have registered the identity with the write of it lost
                // here: then it is taken in, and nothing is signed or sent.
                match Box::pin(
                    self.reconcile_unfinished_lock(out_point, Some((identity_index, key_seed))),
                )
                .await
                {
                    Ok(LockReconciliation::Consumed {
                        identity: Some(identity),
                    }) => return Ok(identity),
                    Ok(LockReconciliation::Consumed { identity: None }) => {
                        return Err(PlatformWalletError::AssetLockAlreadyConsumed(*out_point))
                    }
                    Ok(
                        LockReconciliation::Unconsumed
                        | LockReconciliation::ReadFailed
                        | LockReconciliation::NotServed,
                    ) => {}
                    // The lock is proved used and the same resume can still take its identity in,
                    // so it is named as held whatever its row's status, `RecoveredFromChain`
                    // included.
                    Err(error @ PlatformWalletError::IdentityLookupFailed { .. }) => {
                        return Err(hold_resumable_lock(error, Some(*out_point)))
                    }
                    Err(error) => {
                        return Err(self
                            .asset_locks
                            .funded_lock_error(error, Some(*out_point))
                            .await)
                    }
                }
                // Read once: a host may ask its user for it.
                let seed = match key_seed() {
                    Ok(seed) => seed,
                    Err(error) => {
                        return Err(self
                            .asset_locks
                            .funded_lock_error(error, Some(*out_point))
                            .await)
                    }
                };
                match self
                    .refuse_keys_not_derived_at_slot(
                        &seed,
                        *out_point,
                        identity_index,
                        keys_map.values(),
                    )
                    .await
                {
                    Ok(checked) => key_ids_checked_against_the_seed = Some(checked),
                    Err(error) => {
                        return Err(self
                            .asset_locks
                            .funded_lock_error(error, Some(*out_point))
                            .await)
                    }
                }
                if let Some(amount_duffs) = self
                    .asset_locks
                    .amount_of_a_lock_a_resume_would_send(out_point)
                    .await
                {
                    let checked = async {
                        let network_version =
                            refuse_keys_the_network_refuses_now(&self.core.sdk, keys_map.values())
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
                // Last of the checks, so that a refused resume leaves the lock for any slot.
                if let Err(error) = self
                    .take_slot_for_lock(out_point, identity_index, &seed)
                    .await
                {
                    return Err(self
                        .asset_locks
                        .funded_lock_error(error, Some(*out_point))
                        .await);
                }
            }
            _ => {
                let network_version =
                    refuse_keys_the_network_refuses_now(&self.core.sdk, keys_map.values()).await?;
                funding = refuse_funding_below_the_keys_minimum(
                    funding,
                    keys_map.values(),
                    network_version,
                    user_fee_increase,
                )?;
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
                admission.as_ref(),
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
                let keys = placeholder.public_keys().values();
                let network =
                    refuse_keys_the_network_refuses_now(&self.core.sdk, keys.clone()).await?;
                let version = PlatformVersion::get(network).map_err(|_| {
                    PlatformWalletError::NetworkProtocolVersionUnsupported {
                        network,
                        latest_supported: PlatformVersion::latest().protocol_version,
                    }
                })?;
                let proof = self
                    .registration_proof(proof, keys, user_fee_increase, version)
                    .await?;
                let (submit_result, effective_proof) = self
                    .asset_locks
                    .submit_with_chain_lock_fallback(
                        proof,
                        settings,
                        None,
                        "identity registration",
                        asset_lock_signer,
                        |proof, s, asset_lock_signer| {
                            let (placeholder, path) = (&placeholder, &path);
                            async move {
                                placeholder
                                    .put_to_platform_and_wait_for_response_with_signer(
                                        &self.core.sdk,
                                        proof,
                                        path,
                                        &*asset_lock_signer,
                                        identity_signer,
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

        self.finish_accepted_registration(
            &identity,
            identity_index,
            tracked_out_point,
            key_seed,
            key_ids_checked_against_the_seed,
        )
        .await;

        Ok(RegisteredAtSlot {
            identity,
            identity_index,
        })
    }

    async fn registration_proof<'a>(
        &self,
        proof: AssetLockProof,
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
        let output = instant.output().ok_or_else(|| {
            PlatformWalletError::AssetLockTransaction("missing registration credit output".into())
        })?;
        let credits = output.value.checked_mul(CREDITS_PER_DUFF).ok_or_else(|| {
            PlatformWalletError::AssetLockTransaction(
                "registration lock value overflows credits".into(),
            )
        })?;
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

    async fn finish_accepted_registration(
        &self,
        identity: &Identity,
        identity_index: u32,
        tracked_out_point: Option<OutPoint>,
        key_seed: Option<IdentityKeySeedResolver<'_>>,
        key_ids_checked_against_the_seed: Option<BTreeSet<KeyID>>,
    ) {
        // A resume checked every key against the seed before submitting; only a new lock's
        // registration reads the seed here.
        let seed_verified = match key_ids_checked_against_the_seed {
            Some(checked) => checked,
            None => {
                self.seed_verified_key_ids_from(
                    key_seed,
                    identity_index,
                    identity.public_keys().values(),
                    "register_identity_with_funding",
                )
                .await
            }
        };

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
            match self.core.ledger().write().await {
                Ok(mut info) => info.identity_manager.record_new_identity(
                    identity.clone(),
                    identity_index,
                    self.core.wallet_id,
                    NewIdentityKeyOrigin::DerivedAtKeyId { seed_verified },
                    "register_identity_with_funding",
                    &self.persister,
                ),
                Err(_) => {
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
) -> WalletResult<u64> {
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
) -> WalletResult<AssetLockFunding> {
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

fn refuse_a_lock_below_the_keys_minimum<'a>(
    amount_duffs: u64,
    keys: impl IntoIterator<Item = &'a IdentityPublicKey>,
    network_version: u32,
    user_fee_increase: UserFeeIncrease,
) -> WalletResult<()> {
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
    ///    `IdentityManager`. Return `IdentityNotFound` if missing. For a new
    ///    lock, refuse while an unfinished lock of this wallet pays the same
    ///    identity ([`PlatformWalletError::UnfinishedAssetLocks`]): resume
    ///    that one, or acknowledge it to pay again.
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
    ) -> WalletResult<u64>
    where
        AS: ::key_wallet::signer::ExtendedPubKeySigner + Send + Sync,
    {
        let (_proved, recorded) = self
            .top_up_managed_identity_with_funding(identity_id, funding, asset_lock_signer, settings)
            .await?;
        Ok(recorded)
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
    ) -> WalletResult<(u64, u64)>
    where
        AS: ::key_wallet::signer::ExtendedPubKeySigner + Send + Sync,
    {
        let funding = apply_top_up_minimum(funding)?;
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
        let (proved, metadata) = self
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
        let recorded = self
            .record_core_top_up_balance(identity_id, proved, metadata)
            .await;
        Ok((proved, recorded))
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
    ///    resume that one, or acknowledge it to pay again.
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
    pub async fn top_up_external_identity_with_funding<AS>(
        &self,
        identity_id: &Identifier,
        funding: AssetLockFunding,
        asset_lock_signer: &AS,
        settings: Option<PutSettings>,
        on_built: Option<&AssetLockBuiltObserver<'_>>,
    ) -> WalletResult<u64>
    where
        AS: ::key_wallet::signer::ExtendedPubKeySigner + Send + Sync,
    {
        let funding = apply_top_up_minimum(funding)?;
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
        let (new_balance, metadata) = self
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
        self.record_core_top_up_balance(identity_id, new_balance, metadata)
            .await;
        Ok(new_balance)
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

    /// Fetch an identity this wallet may not manage, before anything pays it.
    async fn fetch_identity_to_pay(&self, identity_id: &Identifier) -> WalletResult<Identity> {
        Identity::fetch(&self.core.sdk, *identity_id)
            .await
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
    /// paid and its proved new balance. Any other lock is
    /// [`PlatformWalletError::AssetLockFundingMismatch`].
    pub async fn resume_identity_top_up_to_recorded_recipient<AS>(
        &self,
        out_point: dashcore::OutPoint,
        asset_lock_signer: &AS,
        settings: Option<PutSettings>,
    ) -> WalletResult<(Identifier, u64)>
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
        let new_balance = if managed {
            // The balance proved for this top-up, which this API promises,
            // not a newer one sync may already have recorded.
            self.top_up_managed_identity_with_funding(
                &identity_id,
                funding,
                asset_lock_signer,
                settings,
            )
            .await?
            .0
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
        Ok((identity_id, new_balance))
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
    /// reported). Returns the proved new balance and the response metadata.
    /// `on_built` receives the outpoint of a newly built lock.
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
    ) -> WalletResult<(u64, ResponseMetadata)>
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
        let (new_balance, metadata) = self
            .asset_locks
            .with_funded_lock(tracked_out_point, async {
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
                                    .top_up_identity_with_signer_with_metadata(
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
        Ok((new_balance, metadata))
    }
}

/// Hold a new top-up lock to [`min_top_up_duffs`] before anything is looked
/// up, built or broadcast. An amount below it is refused; an account drain
/// (`DrainAccountBalance`) gets it as its floor, which the builder enforces on
/// the built lock before tracking or broadcasting it. A pooled wallet drain
/// (`DrainWalletBalance`) gets the floor too, but the funding resolver refuses
/// that form for every funding type but shielded funding, so a top-up never
/// builds one. An existing lock's amount is already fixed.
fn apply_top_up_minimum(funding: AssetLockFunding) -> WalletResult<AssetLockFunding> {
    let min_duffs = min_top_up_duffs()?;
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
