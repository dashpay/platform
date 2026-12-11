//! Identity registration and top-up flows.
//!
//! Two public entry points — one to register, one to top up:
//!
//! - [`register_identity_with_funding`](IdentityWallet::register_identity_with_funding)
//! - [`top_up_identity_with_funding`](IdentityWallet::top_up_identity_with_funding)
//!
//! Each handles pre-flight, funding resolution, submission with
//! Platform-side retries, IS→CL fallback, and IdentityManager
//! bookkeeping. The SDK's `_with_signer` calls are issued inline
//! at the submission site — no thin "primitive" wrappers, since
//! a primitive that bypasses the recovery layers has no caller in
//! this codebase. If a single-shot use case ever materialises
//! (e.g. an external tool managing its own submission policy),
//! factor it out then; cheaper to add a method than to maintain a
//! dead one.
//!
//! ## Platform-side recovery layers
//!
//! Both methods wrap the SDK submission in two retry layers, in
//! this order:
//!
//! 1. **CL-height-too-low** (`InvalidAssetLockProofCoreChainHeightError`,
//!    consensus code 10506) — Platform's observed Core tip is briefly
//!    behind the wallet's SPV-verified CL. Bump
//!    `PutSettings::user_fee_increase` (changes ST signable bytes →
//!    different ST hash → bypasses Tenderdash's 24h invalid-tx cache)
//!    and resubmit the same proof. See
//!    [`submit_with_cl_height_retry`].
//!
//! 2. **Unusable IS proof** — Drive rejected the IS lock because its
//!    signing quorum has rotated out
//!    (`InvalidInstantAssetLockProofSignatureError`), or the IS proof made
//!    the transition larger than `max_state_transition_size`
//!    (`StateTransitionMaxSizeExceededError`, refused by the SDK before
//!    broadcast), or its funding transaction has more inputs than an IS
//!    proof may carry (`IdentityAssetLockTransactionTooManyInputsError`;
//!    from protocol 15 a ChainLock proof is not held to that cap). Detected via
//!    [`needs_chain_lock_proof`]. Upgrade IS→CL via
//!    `upgrade_to_persisted_chain_lock_proof`, which attaches the proof to
//!    the tracked row first, and retry. The CL retry is itself wrapped in
//!    the CL-height-too-low loop, and a ChainLock proof Platform rejects
//!    for its height comes off the row (`invalidate_rejected_chain_proof`).
//!
//! On the funding-build side, a third recovery handles the
//! Core-side IS timeout:
//!
//! 3. **IS-lock build-time timeout** —
//!    [`create_funded_asset_lock_proof`](crate::wallet::asset_lock::manager::AssetLockManager::create_funded_asset_lock_proof)
//!    returns `PlatformWalletError::FinalityTimeout` because the
//!    IS-lock didn't propagate within 300s. Resolved by
//!    `resolve_chain_proof_after_is_timeout`: build the ChainLock proof,
//!    attach it to the row, then resume for the credit-output path.
//!
//! All recovery paths share the same outpoint-keyed cleanup —
//! [`consume_asset_lock`](crate::wallet::asset_lock::manager::AssetLockManager::consume_asset_lock)
//! — once Platform finally accepts the submission.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};

use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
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
use dash_sdk::platform::Fetch;

use crate::changeset::AssetLockRecipient;
use crate::error::PlatformWalletError;
use crate::wallet::asset_lock::orchestration::{
    out_point_from_proof, FundingResolution, ResolvedFunding,
};
use crate::wallet::asset_lock::sync::tracking::not_an_unbound_top_up;
use crate::wallet::asset_lock::{min_top_up_duffs, AssetLockBuiltObserver, AssetLockFunding};
use crate::wallet::identity::network::key_admission::refuse_keys_the_network_refuses_now;
use crate::wallet::identity::network::new_identity_keys::{
    identity_funding_minimum, IdentityKeySeedResolver,
};
use crate::wallet::identity::state::manager::NewIdentityKeyOrigin;
use crate::BlockTime;

use super::*;

// ---------------------------------------------------------------------------
// register
// ---------------------------------------------------------------------------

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
    /// The Core-side timeout fallback is the architectural fix this
    /// iter introduces. Before, `create_funded_asset_lock_proof`'s
    /// 300s IS-lock timeout was terminal: a chain-locked but
    /// IS-unlocked asset-lock would leave the funded DASH stranded.
    /// The fix uses the **same** asset-lock signer for the CL retry —
    /// no priv-key materialisation Rust-side — so the "no private keys
    /// outside Swift, even briefly between operations" architectural
    /// invariant is preserved.
    ///
    /// # Idempotency note
    ///
    /// The IS→CL retry waits for the ChainLock without a bound (a
    /// broadcast lock is pending, never failed). If the CL retry itself
    /// fails, the asset-lock stays tracked (cleanup only runs on Platform
    /// success), carrying the ChainLock proof, so subsequent registration
    /// attempts can resume via `FromExistingAssetLock`.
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
        // Step 1: pre-flight on the caller-supplied keys map.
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

        // Platform's admission rules for the keys at the protocol version the network proves
        // now, before a lock is relayed: a registration whose keys it refuses is charged to
        // the lock. From protocol version 16 it refuses a lasting classical master key. A lock
        // about to be relayed must also hold what the keys need at that version, with the fee
        // increase the create is submitted with, which Drive applies to the processing before
        // it checks that the lock can pay.
        // - A new lock is checked for both before it is built
        //   (`refuse_funding_below_the_keys_minimum`).
        // - A resumed lock that this resume would relay with no finality proof (its row still
        //   needs a send and its record does not prove it final) is checked for both, its
        //   recorded amount included (`refuse_a_lock_below_the_keys_minimum`), before the
        //   resume relays it, whatever its recorded status: a `Broadcast` row records an
        //   attempt, not a delivery, and the first relay that gets through commits it. Neither
        //   status proves the lock never reached the network, so a refusal names the lock as
        //   held: it stays tracked, and an earlier send may still confirm.
        // - A resumed lock the record proves final goes on without a relay; its keys are
        //   checked below, inside the funded-lock phase, where a refusal leaves it held as well,
        //   and its amount is what it is.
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

        // Step 2: resolve funding to a proof + derivation path. The
        // resolver catches IS-lock timeouts and surfaces them as a
        // structured outcome carrying the tracked outpoint, so the
        // CL retry uses the SAME credit output (no new asset lock).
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

        // Build the placeholder identity ONCE so both the primary
        // attempt and the IS→CL retry submit the same key set
        // without a `keys_map` deep clone on the retry path.
        let placeholder = Identity::V0(IdentityV0 {
            id: Identifier::default(),
            public_keys: keys_map,
            balance: 0,
            revision: 0,
        });

        // Step 3: submit, with two layers of Platform-side fallback:
        //   - **CL-height-too-low** (transient): bump `user_fee_increase`
        //     and retry the same proof. See [`submit_with_cl_height_retry`].
        //   - **Unusable IS proof** (quorum rotated, the IS proof made the
        //     transition too large, or its funding transaction is over the
        //     input cap): upgrade IS→CL on the same
        //     credit-output outpoint — no new asset lock built, no new
        //     funding-tx broadcast.
        //
        // Both retries share the original `placeholder` Identity; the
        // CL-height retry also iterates inside the IS→CL fallback branch
        // so a freshly-upgraded CL proof gets the same patience.
        //
        // The Core lock exists from here on (broadcast by the resolution, or
        // the resumed one), so every failure until Platform accepts goes
        // through the funded-lock seam: never `NotSent`, and the lock is
        // named as held only for a refusal that proves nothing reached
        // Platform.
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

        // Steps 4 and 5: Platform has accepted the registration; what is
        // still owed locally never fails it.
        self.finish_accepted_registration(&identity, identity_index, tracked_out_point, key_seed)
            .await;

        Ok(identity)
    }

    /// Steps 4 and 5 of [`Self::register_identity_with_funding`]: what the
    /// wallet still owes locally once Platform has accepted the registration.
    /// Returns nothing: the identity exists on chain, so nothing here may
    /// fail the registration, and the lock is consumed whether or not the
    /// identity could be stored.
    async fn finish_accepted_registration(
        &self,
        identity: &Identity,
        identity_index: u32,
        tracked_out_point: Option<OutPoint>,
        key_seed: Option<IdentityKeySeedResolver<'_>>,
    ) {
        // The keys whose type takes no breadcrumb by itself are checked against
        // the seed, once it is shown to be this wallet's, before the wallet
        // manager is locked: reading the seed may call into the host, and
        // deriving a post-quantum key is not free.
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

        // Step 5: clean up the tracked asset lock — Platform has
        // accepted the registration and the credit output is now
        // consumed. Both `AssetLockFunding` variants produce a tracked
        // lock so `tracked_out_point` is always `Some` today; the
        // `Option` is retained for future variants that may not have
        // wallet-owned lifecycle.
        if let Some(out_point) = tracked_out_point {
            // Cleanup failure here can only mean WalletNotFound
            // (the wallet handle that just registered an identity
            // vanished). Surface as a warn — the identity DID
            // register successfully on Platform, so propagating the
            // error to the caller would be misleading.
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

/// `funding` for a new lock funding an identity create that registers `keys`, submitted with
/// `user_fee_increase`, at the network's protocol version `network_version`: refused, as
/// [`PlatformWalletError::IdentityFundingBelowMinimum`] marked as made before anything was
/// dispatched, when it asks for a lock of a fixed amount below the estimate of what the create
/// needs ([`keys_minimum_duffs`]). A drain's lock is known only once built, so its floor is
/// raised to that minimum instead: the builder refuses an undersized drain before anything is
/// tracked or broadcast. A resumed lock is returned as it is.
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

/// Refuses a resumed lock of `amount_duffs` that the resume would relay with no finality proof,
/// when it holds less than an identity create that registers `keys`, submitted with
/// `user_fee_increase`, needs at the network's protocol version `network_version`
/// ([`keys_minimum_duffs`]): as [`PlatformWalletError::IdentityFundingBelowMinimum`], marked as
/// made before anything was dispatched. The caller classes it for the lock it holds.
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

// ---------------------------------------------------------------------------
// top-up
// ---------------------------------------------------------------------------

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
    ) -> Result<(u64, u64), PlatformWalletError>
    where
        AS: ::key_wallet::signer::ExtendedPubKeySigner + Send + Sync,
    {
        let funding = apply_top_up_minimum(funding)?;
        // Step 1: retrieve the identity + its HD index.
        let looked_up = {
            let wm = self.wallet_manager.read().await;
            wm.get_wallet_info(&self.wallet_id)
                .ok_or_else(|| {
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
    /// failed lookup, a persister that cannot record the recipient) or for an
    /// existing lock.
    pub async fn top_up_external_identity_with_funding<AS>(
        &self,
        identity_id: &Identifier,
        funding: AssetLockFunding,
        asset_lock_signer: &AS,
        settings: Option<PutSettings>,
        on_built: Option<&AssetLockBuiltObserver<'_>>,
    ) -> Result<u64, PlatformWalletError>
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
        let new_lock = !matches!(funding, AssetLockFunding::FromExistingAssetLock { .. });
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
    ) -> Result<(), PlatformWalletError> {
        self.fetch_identity_to_pay(identity_id).await?;
        self.asset_locks
            .assign_identity_top_up_recipient(
                out_point,
                *identity_id,
                acknowledge_unknown_consumption,
                &self.generation,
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
            _ => error,
        }
    }

    /// Fetch an identity this wallet may not manage, before anything pays it.
    async fn fetch_identity_to_pay(
        &self,
        identity_id: &Identifier,
    ) -> Result<Identity, PlatformWalletError> {
        Identity::fetch(&self.sdk, *identity_id)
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
    ) -> Result<(Identifier, u64), PlatformWalletError>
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
        let (identity_id, managed) = {
            let wm = self.wallet_manager.read().await;
            let identities = wm
                .get_wallet_info(&self.wallet_id)
                .map(|info| &info.identity_manager);
            match lock.funding_type {
                AssetLockFundingType::IdentityTopUp => {
                    let identity_id = identities
                        .and_then(|manager| manager.wallet_identities.get(&self.wallet_id))
                        .and_then(|by_index| by_index.get(&lock.identity_index))
                        .map(|managed| managed.identity.id())
                        .ok_or_else(|| {
                            let error = PlatformWalletError::AssetLockIdentityNotLoaded {
                                out_point,
                                identity_index: lock.identity_index,
                            };
                            // Held only while a resume can take the lock on:
                            // one recovered from the chain may already have
                            // paid, so it names no lock to resume.
                            if lock.status.is_resumable() {
                                error
                            } else {
                                error.without_held_lock()
                            }
                        })?;
                    (identity_id, true)
                }
                AssetLockFundingType::IdentityTopUpNotBound => {
                    let identity_id = lock
                        .identity_recipient
                        .ok_or(PlatformWalletError::AssetLockRecipientUnknown(out_point))?;
                    // Only a signing-capable identity of this wallet takes
                    // the managed route: an observed one has no index.
                    let managed = identities.is_some_and(|manager| {
                        manager
                            .wallet_identity(&self.wallet_id, &identity_id)
                            .is_some()
                    });
                    (identity_id, managed)
                }
                _ => {
                    return Err(not_an_unbound_top_up(
                        out_point,
                        lock.funding_type,
                        lock.identity_index,
                    ))
                }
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
        let mut wm = self.wallet_manager.write().await;
        match wm.get_wallet_info_mut(&self.wallet_id) {
            Some(info) => info
                .identity_manager
                .managed_identity_mut(identity_id)
                .map_or(new_balance, |managed| {
                    managed.persist_confirmed_balance(
                        new_balance,
                        BlockTime::from(metadata),
                        &self.persister,
                    )
                }),
            None => {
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
    ) -> Result<(u64, ResponseMetadata), PlatformWalletError>
    where
        AS: ::key_wallet::signer::ExtendedPubKeySigner + Send + Sync,
    {
        // Step 2: resolve funding. Same IS→CL fallback shape as
        // `register_identity_with_funding` — see that method for the
        // architectural rationale.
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

        // Step 3: submit. Two Platform-side fallback layers (matches
        // `register_identity_with_funding`): CL-height-too-low retries
        // bump `user_fee_increase` to bypass Tenderdash's invalid-tx
        // cache, and an unusable IS proof triggers an IS→CL upgrade on
        // the same outpoint.
        // Every failure until Platform accepts goes through the funded-lock
        // seam, as in `register_identity_with_funding`.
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
fn apply_top_up_minimum(
    funding: AssetLockFunding,
) -> Result<AssetLockFunding, PlatformWalletError> {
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
            minimum_lock_duffs,
            operation,
        } => Ok(AssetLockFunding::DrainWalletBalance {
            account_index,
            minimum_lock_duffs: floor(minimum_lock_duffs),
            operation,
        }),
        funding => Ok(funding),
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

// `PlatformWalletError::FinalityTimeout` carries the full `OutPoint`, so
// the IS→CL fallback reads the outpoint directly off the error payload —
// no BTreeMap walk by `(funding_type, identity_index)` is needed, which
// also closes the non-determinism gap when multiple unproven locks share
// that key.

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::super::signing_key::tests::wallet_with_signing_keys_on;
    use super::*;
    use crate::changeset::IdentityKeyDerivationIndices;
    use crate::changeset::{
        ClientStartState, PersistenceError, PlatformWalletChangeSet, PlatformWalletPersistence,
    };
    use crate::error::is_instant_lock_timeout;
    use crate::wallet::asset_lock::tracked::{AssetLockStatus, TrackedAssetLock};
    use crate::wallet::identity::network::new_identity_keys;
    use crate::wallet::platform_wallet::WalletId;
    use crate::PaymentDelivery;
    use dashcore::{Transaction, Txid};
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
    use dpp::identity::KeyType;
    use dpp::version::PlatformVersion;
    use std::sync::{Arc, Mutex};
    use zeroize::Zeroizing;

    /// Refuses every changeset that carries an identity and records the rest.
    #[derive(Default)]
    struct IdentityRefusingStore(Mutex<Vec<PlatformWalletChangeSet>>);

    impl PlatformWalletPersistence for IdentityRefusingStore {
        fn store(
            &self,
            _: WalletId,
            changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            if changeset.identities.is_some() || changeset.identity_keys.is_some() {
                return Err(PersistenceError::backend("identity rows refused"));
            }
            self.0.lock().unwrap().push(changeset);
            Ok(())
        }
        fn flush(&self, _: WalletId) -> Result<(), PersistenceError> {
            Ok(())
        }
        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            Ok(ClientStartState::default())
        }
    }

    /// Platform accepted the registration, so the lock is spent. A store
    /// that refuses the identity must not leave the lock resumable: it is
    /// consumed in memory and in what reaches the store, and the identity
    /// is held for the session.
    #[tokio::test]
    async fn should_consume_the_asset_lock_when_the_accepted_identity_cannot_be_stored() {
        let store = Arc::new(IdentityRefusingStore::default());
        let wallet = wallet_with_signing_keys_on(
            dash_sdk::SdkBuilder::new_mock().build().unwrap(),
            store.clone(),
        )
        .await;
        let wallet = wallet.identity();
        let transaction = Transaction {
            version: 3,
            lock_time: 0,
            input: vec![],
            output: vec![],
            special_transaction_payload: None,
        };
        let out_point = OutPoint::new(transaction.txid(), 0);
        {
            let mut wm = wallet.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet.wallet_id).unwrap();
            info.tracked_asset_locks.insert(
                out_point,
                TrackedAssetLock {
                    platform_address_recipients: None,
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
                    identity_recipient: None,
                },
            );
        }
        let identity = Identity::V0(IdentityV0 {
            id: Identifier::from([0xA1; 32]),
            public_keys: BTreeMap::new(),
            balance: 0,
            revision: 0,
        });
        store.0.lock().unwrap().clear();

        wallet
            .finish_accepted_registration(&identity, 1, Some(out_point), None)
            .await;

        let wm = wallet.wallet_manager.read().await;
        let info = wm.get_wallet_info(&wallet.wallet_id).unwrap();
        assert!(info.identity_manager.identity(&identity.id()).is_some());
        assert_eq!(
            info.tracked_asset_locks[&out_point].status,
            AssetLockStatus::Consumed
        );
        let stored = store.0.lock().unwrap();
        let consumed = stored
            .iter()
            .filter_map(|changeset| changeset.asset_locks.as_ref())
            .find_map(|locks| locks.asset_locks.get(&out_point))
            .expect("the consumed lock reaches the store");
        assert_eq!(consumed.status, AssetLockStatus::Consumed);
    }

    use crate::test_support::{
        funded_wallet_manager, platform_wallet_in, platform_wallet_with_sdk, WalletSigner,
    };
    use crate::wallet::platform_wallet::PlatformWallet;
    use key_wallet::account::account_type::StandardAccountType;

    /// A funded wallet over a mock SDK whose identity fetch for `id` answers
    /// `answer` (`None`: Platform does not know it).
    async fn wallet_where_platform_answers(
        id: Identifier,
        answer: Option<Identity>,
    ) -> (PlatformWallet, WalletSigner) {
        let (wallet_manager, wallet_id, _generation, signer) =
            funded_wallet_manager(StandardAccountType::BIP44Account).await;
        let network = {
            let wm = wallet_manager.read().await;
            wm.get_wallet_and_info(&wallet_id).unwrap().0.network
        };
        let mut sdk = dash_sdk::SdkBuilder::new_mock()
            .with_network(network)
            .with_version(dpp::version::PlatformVersion::latest())
            .build()
            .expect("mock sdk");
        sdk.mock()
            .expect_fetch(id, answer)
            .await
            .expect("identity expectation");
        (
            platform_wallet_with_sdk(wallet_manager, wallet_id, sdk).await,
            signer,
        )
    }

    /// Track a proof-less lock of `funding_type` recording `recorded`.
    async fn track_lock(
        wallet: &PlatformWallet,
        vout: u32,
        funding_type: AssetLockFundingType,
        recorded: Option<Identifier>,
    ) -> OutPoint {
        let transaction = dashcore::Transaction {
            version: 3,
            lock_time: 0,
            input: vec![],
            output: vec![],
            special_transaction_payload: None,
        };
        let out_point = OutPoint::new(Txid::from([0x61u8; 32]), vout);
        let mut wm = wallet.identity().wallet_manager.write().await;
        wm.get_wallet_info_mut(&wallet.wallet_id())
            .unwrap()
            .tracked_asset_locks
            .insert(
                out_point,
                TrackedAssetLock {
                    platform_address_recipients: None,
                    operation_id: None,
                    out_point,
                    transaction,
                    account_index: 0,
                    funding_type,
                    identity_index: 0,
                    amount: 1_000_000,
                    status: AssetLockStatus::Broadcast,
                    proof: None,
                    shielded_recipient: None,
                    identity_recipient: recorded,
                },
            );
        out_point
    }

    /// An identity Platform does not know is refused before any lock is
    /// built: nothing is tracked afterwards.
    #[tokio::test]
    async fn should_refuse_an_external_top_up_of_an_identity_platform_does_not_know() {
        let unknown = Identifier::from([0x62u8; 32]);
        let (wallet, signer) = wallet_where_platform_answers(unknown, None).await;
        let built = std::sync::Mutex::new(Vec::new());
        let observer = |out_point: OutPoint| built.lock().unwrap().push(out_point);

        let result = wallet
            .identity()
            .top_up_external_identity_with_funding(
                &unknown,
                AssetLockFunding::FromWalletBalance {
                    amount_duffs: 1_000_000,
                    account_index: 0,
                    max_fee_duffs: None,
                },
                &signer,
                None,
                Some(&observer),
            )
            .await;

        assert!(
            matches!(result, Err(PlatformWalletError::IdentityNotFound(id)) if id == unknown),
            "{result:?}"
        );
        assert!(wallet.asset_locks().list_tracked_locks().await.is_empty());
        assert!(
            built.lock().unwrap().is_empty(),
            "nothing was built, so no outpoint is reported"
        );
    }

    /// A lookup Platform cannot answer (here the mock has no answer for the
    /// identity) is the not-sent lookup failure, not the SDK's error, on both
    /// the external top-up and the assignment: nothing is built or assigned,
    /// so the call may be retried as it is.
    #[tokio::test]
    async fn should_report_a_failed_identity_lookup_before_building_or_assigning() {
        let answered = Identifier::from([0x63u8; 32]);
        let target = Identifier::from([0x64u8; 32]);
        let (wallet, signer) = wallet_where_platform_answers(answered, None).await;
        let out_point = track_lock(
            &wallet,
            0,
            AssetLockFundingType::IdentityTopUpNotBound,
            None,
        )
        .await;

        let top_up = wallet
            .identity()
            .top_up_external_identity_with_funding(
                &target,
                AssetLockFunding::FromWalletBalance {
                    amount_duffs: 1_000_000,
                    account_index: 0,
                    max_fee_duffs: None,
                },
                &signer,
                None,
                None,
            )
            .await;
        let assign = wallet
            .identity()
            .assign_identity_top_up_recipient(&out_point, &target, false)
            .await;

        assert!(
            matches!(&top_up, Err(PlatformWalletError::IdentityLookupFailed { identity_id, .. })
                if *identity_id == target),
            "{top_up:?}"
        );
        assert!(
            matches!(&assign, Err(PlatformWalletError::IdentityLookupFailed { identity_id, .. })
                if *identity_id == target),
            "{assign:?}"
        );
        let tracked = wallet.asset_locks().list_tracked_locks().await;
        assert_eq!(tracked.len(), 1, "only the pre-tracked lock exists");
        assert!(tracked[0].is_unassigned_identity_top_up());
    }

    /// A known identity is still refused before any lock is built when the
    /// host's persister cannot keep the lock's recipient across a restart.
    #[tokio::test]
    async fn should_refuse_an_external_top_up_a_persister_cannot_record() {
        let known = Identifier::from([0x64u8; 32]);
        let identity = Identity::V0(IdentityV0 {
            id: known,
            public_keys: BTreeMap::new(),
            balance: 5,
            revision: 0,
        });
        let (wallet, signer) = wallet_where_platform_answers(known, Some(identity)).await;

        let result = wallet
            .identity()
            .top_up_external_identity_with_funding(
                &known,
                AssetLockFunding::FromWalletBalance {
                    amount_duffs: 1_000_000,
                    account_index: 0,
                    max_fee_duffs: None,
                },
                &signer,
                None,
                None,
            )
            .await;

        let error = result.expect_err("the persister cannot record the recipient");
        assert!(
            matches!(error.dispatched_source(), PlatformWalletError::Persistence(message)
                if message.contains("asset_lock_identity_recipients")),
            "{error:?}"
        );
        // Nothing was built, so nothing was sent: never "maybe sent".
        assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
        assert!(wallet.asset_locks().list_tracked_locks().await.is_empty());
    }

    /// The managed top-up of a tracked lock names the lock as held when the
    /// identity lookup fails: the lock went out before this call, so the
    /// failure is never `NotSent`.
    #[tokio::test]
    async fn should_hold_a_tracked_lock_when_a_managed_top_up_cannot_find_its_identity() {
        let unknown = Identifier::from([0x67u8; 32]);
        let (wallet, signer) = wallet_where_platform_answers(unknown, None).await;
        let lock = track_lock(&wallet, 7, AssetLockFundingType::IdentityTopUp, None).await;

        let error = wallet
            .identity()
            .top_up_identity_with_funding(
                &unknown,
                AssetLockFunding::FromExistingAssetLock {
                    out_point: lock,
                    consume_invitation_voucher: false,
                },
                &signer,
                None,
            )
            .await
            .expect_err("the wallet does not hold the identity");
        assert!(
            matches!(
                error.dispatched_source(),
                PlatformWalletError::IdentityNotFound(id) if *id == unknown
            ),
            "{error:?}"
        );
        assert_eq!(error.payment_delivery(), PaymentDelivery::LockHeld(lock));
    }

    /// Records nothing, but declares that it keeps an unbound top-up's
    /// identity recipient, so an external top-up builds its lock.
    struct RecipientRecordingPersister;

    impl crate::changeset::PlatformWalletPersistence for RecipientRecordingPersister {
        fn store(
            &self,
            _wallet_id: key_wallet_manager::WalletId,
            _changeset: crate::changeset::PlatformWalletChangeSet,
        ) -> Result<(), crate::changeset::PersistenceError> {
            Ok(())
        }

        fn flush(
            &self,
            _wallet_id: key_wallet_manager::WalletId,
        ) -> Result<(), crate::changeset::PersistenceError> {
            Ok(())
        }

        fn load(
            &self,
        ) -> Result<crate::changeset::ClientStartState, crate::changeset::PersistenceError>
        {
            Ok(crate::changeset::ClientStartState::default())
        }

        fn persistence_capabilities(&self) -> crate::changeset::PersistenceCapabilities {
            crate::changeset::PersistenceCapabilities::IDENTITY_RECIPIENT_TOP_UP
        }
    }

    /// The external top-up hands the built lock's outpoint to `on_built`, so
    /// a caller can tell "nothing was built" from "this lock was built" and
    /// resume that lock instead of paying the identity again. Here the
    /// unstarted SPV client rejects the broadcast: the observer saw the lock,
    /// and the definite rejection removed it again.
    #[tokio::test]
    async fn should_report_the_built_lock_of_an_external_top_up_to_on_built() {
        let known = Identifier::from([0x67u8; 32]);
        let (wallet_manager, wallet_id, _generation, signer) =
            funded_wallet_manager(StandardAccountType::BIP44Account).await;
        let network = {
            let wm = wallet_manager.read().await;
            wm.get_wallet_and_info(&wallet_id).unwrap().0.network
        };
        let mut sdk = dash_sdk::SdkBuilder::new_mock()
            .with_network(network)
            .with_version(dpp::version::PlatformVersion::latest())
            .build()
            .expect("mock sdk");
        sdk.mock()
            .expect_fetch(
                known,
                Some(Identity::V0(IdentityV0 {
                    id: known,
                    public_keys: BTreeMap::new(),
                    balance: 5,
                    revision: 0,
                })),
            )
            .await
            .expect("identity expectation");
        let wallet = crate::test_support::platform_wallet_with_sdk_and_persister(
            wallet_manager,
            wallet_id,
            sdk,
            std::sync::Arc::new(RecipientRecordingPersister),
        )
        .await;
        let built = std::sync::Mutex::new(Vec::new());
        let observer = |out_point: OutPoint| built.lock().unwrap().push(out_point);

        let result = wallet
            .identity()
            .top_up_external_identity_with_funding(
                &known,
                AssetLockFunding::FromWalletBalance {
                    amount_duffs: 1_000_000,
                    account_index: 0,
                    max_fee_duffs: None,
                },
                &signer,
                None,
                Some(&observer),
            )
            .await;

        assert!(
            matches!(result, Err(PlatformWalletError::TransactionBroadcast(_))),
            "{result:?}"
        );
        let built = built.into_inner().unwrap();
        assert_eq!(built.len(), 1, "the built lock is reported once");
        assert_ne!(built[0], OutPoint::null());
        assert!(wallet.asset_locks().list_tracked_locks().await.is_empty());
    }

    /// A new top-up lock below the minimum is refused on both routes before
    /// the identity is looked up or anything is built.
    #[tokio::test]
    async fn should_refuse_a_top_up_below_the_minimum_on_both_routes() {
        let id = Identifier::from([0x65u8; 32]);
        // No fetch expectation: reaching Platform would fail differently.
        let (wallet_manager, wallet_id, _generation, signer) =
            funded_wallet_manager(StandardAccountType::BIP44Account).await;
        let wallet = platform_wallet_in(wallet_manager, wallet_id).await;
        let below = min_top_up_duffs().unwrap() - 1;
        let funding = || AssetLockFunding::FromWalletBalance {
            amount_duffs: below,
            account_index: 0,
            max_fee_duffs: None,
        };
        let identity = wallet.identity();
        for result in [
            identity
                .top_up_identity_with_funding(&id, funding(), &signer, None)
                .await,
            identity
                .top_up_external_identity_with_funding(&id, funding(), &signer, None, None)
                .await,
        ] {
            assert!(
                matches!(result, Err(PlatformWalletError::InvalidParameter(_))),
                "{result:?}"
            );
        }
        assert!(wallet.asset_locks().list_tracked_locks().await.is_empty());
    }

    /// A drain cannot build a top-up lock below the minimum either: its floor
    /// is raised to [`min_top_up_duffs`], a higher floor is kept, and an amount
    /// at the minimum passes unchanged.
    #[test]
    fn should_hold_every_new_top_up_funding_to_the_minimum() {
        use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingAccount;
        use key_wallet::ChildIndex;

        let min = min_top_up_duffs().unwrap();
        let drain = |minimum_lock_duffs| AssetLockFunding::DrainAccountBalance {
            account: AssetLockFundingAccount::Bip44 {
                account_index: ChildIndex::ZERO,
            },
            minimum_lock_duffs,
        };
        let floor_of = |funding| match apply_top_up_minimum(funding) {
            Ok(AssetLockFunding::DrainAccountBalance {
                minimum_lock_duffs, ..
            }) => minimum_lock_duffs,
            other => panic!("a drain stays a drain: {other:?}"),
        };
        assert_eq!(floor_of(drain(None)), Some(min));
        assert_eq!(floor_of(drain(Some(1))), Some(min));
        assert_eq!(floor_of(drain(Some(min + 1))), Some(min + 1));
        assert!(matches!(
            apply_top_up_minimum(
                AssetLockFunding::FromWalletBalance {
                    amount_duffs: min,
                    account_index: 0,
                    max_fee_duffs: None,
                },
            ),
            Ok(AssetLockFunding::FromWalletBalance { amount_duffs, .. })
                if amount_duffs == min
        ));
    }

    /// A top-up's proved balance lands on the identity when this wallet holds
    /// it, on either route; an identity it does not hold is left alone.
    #[tokio::test]
    async fn should_record_a_top_up_balance_on_an_identity_the_wallet_holds() {
        let (wallet_manager, wallet_id, _generation, _signer) =
            funded_wallet_manager(StandardAccountType::BIP44Account).await;
        let wallet = platform_wallet_in(wallet_manager, wallet_id).await;
        let own = Identifier::from([0x67u8; 32]);
        {
            let mut wm = wallet.identity().wallet_manager.write().await;
            wm.get_wallet_info_mut(&wallet.wallet_id())
                .unwrap()
                .identity_manager
                .add_identity_unstored(
                    Identity::V0(IdentityV0 {
                        id: own,
                        public_keys: BTreeMap::new(),
                        balance: 0,
                        revision: 0,
                    }),
                    0,
                    wallet.wallet_id(),
                )
                .unwrap();
        }

        let reported = wallet
            .identity()
            .record_core_top_up_balance(&own, 7_000_000, ResponseMetadata::default())
            .await;
        assert_eq!(reported, 7_000_000);
        let wm = wallet.identity().wallet_manager.read().await;
        let identities = &wm
            .get_wallet_info(&wallet.wallet_id())
            .unwrap()
            .identity_manager;
        assert_eq!(
            identities.identity(&own).unwrap().identity.balance(),
            7_000_000
        );
        drop(wm);

        let stranger = Identifier::from([0x68u8; 32]);
        assert_eq!(
            wallet
                .identity()
                .record_core_top_up_balance(&stranger, 5, ResponseMetadata::default())
                .await,
            5
        );
    }

    /// An assignment is permanent, so an identity Platform does not know is
    /// refused before anything is recorded: the lock stays unassigned.
    #[tokio::test]
    async fn should_refuse_to_assign_an_identity_platform_does_not_know() {
        let unknown = Identifier::from([0x66u8; 32]);
        let (wallet, _signer) = wallet_where_platform_answers(unknown, None).await;
        let out_point = track_lock(
            &wallet,
            0,
            AssetLockFundingType::IdentityTopUpNotBound,
            None,
        )
        .await;

        let result = wallet
            .identity()
            .assign_identity_top_up_recipient(&out_point, &unknown, false)
            .await;

        assert!(
            matches!(result, Err(PlatformWalletError::IdentityNotFound(id)) if id == unknown),
            "{result:?}"
        );
        let tracked = wallet.asset_locks().list_tracked_locks().await;
        assert!(tracked[0].is_unassigned_identity_top_up());
    }

    /// The resume names no identity: it pays the one the lock recorded (or,
    /// for a bound lock, the wallet's identity at its index), or nobody. A
    /// lock that is not a top-up, a bound lock whose identity is not loaded,
    /// and an unbound lock recording no identity are refused; a recorded identity this wallet does not manage takes the
    /// external route (here Platform does not know it, so nothing is paid).
    /// Every refused lock stays tracked.
    #[tokio::test]
    async fn should_resume_a_top_up_lock_only_to_the_identity_it_pays() {
        let recorded = Identifier::from([0x63u8; 32]);
        let (wallet, signer) = wallet_where_platform_answers(recorded, None).await;
        let resume = |out_point| {
            wallet
                .identity()
                .resume_identity_top_up_to_recorded_recipient(out_point, &signer, None)
        };

        let missing = OutPoint::new(Txid::from([0x60u8; 32]), 0);
        assert!(matches!(
            resume(missing).await,
            Err(PlatformWalletError::AssetLockNotTracked(o)) if o == missing
        ));

        let registration =
            track_lock(&wallet, 4, AssetLockFundingType::IdentityRegistration, None).await;
        assert!(matches!(
            resume(registration).await,
            Err(PlatformWalletError::AssetLockFundingMismatch { .. })
        ));

        // A bound lock pays the wallet's identity at its index: none is
        // loaded at index 0, so nothing is paid.
        let bound = track_lock(&wallet, 0, AssetLockFundingType::IdentityTopUp, None).await;
        assert!(matches!(
            resume(bound).await,
            Err(PlatformWalletError::AssetLockIdentityNotLoaded { out_point, identity_index: 0 })
                if out_point == bound
        ));
        let error = resume(bound).await.expect_err("no identity at index 0");
        assert_eq!(error.payment_delivery(), PaymentDelivery::LockHeld(bound));
        // Recovered from the chain, Platform may already have used it: still
        // not loaded, but no longer held for a resume.
        wallet
            .identity()
            .wallet_manager
            .write()
            .await
            .get_wallet_info_mut(&wallet.wallet_id())
            .unwrap()
            .tracked_asset_locks
            .get_mut(&bound)
            .unwrap()
            .status = AssetLockStatus::RecoveredFromChain;
        let error = resume(bound).await.expect_err("no identity at index 0");
        assert!(
            matches!(
                error.dispatched_source(),
                PlatformWalletError::AssetLockIdentityNotLoaded { out_point, .. } if *out_point == bound
            ),
            "{error:?}"
        );
        assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
        assert!(!error.is_retryable());
        // Once consumed it is spent whether or not its identity is loaded
        // (a removed identity leaves its consumed lock tracked): never
        // offered as a lock to resume.
        let bound_consumed =
            track_lock(&wallet, 6, AssetLockFundingType::IdentityTopUp, None).await;
        wallet
            .identity()
            .wallet_manager
            .write()
            .await
            .get_wallet_info_mut(&wallet.wallet_id())
            .unwrap()
            .tracked_asset_locks
            .get_mut(&bound_consumed)
            .unwrap()
            .status = AssetLockStatus::Consumed;
        assert!(matches!(
            resume(bound_consumed).await,
            Err(PlatformWalletError::AssetLockAlreadyConsumed(o)) if o == bound_consumed
        ));
        // With an identity loaded at the lock's index, the lock resolves to
        // it and takes the managed route, which refuses a consumed lock.
        let own = Identifier::from([0x64u8; 32]);
        let bound_to_own = track_lock(&wallet, 5, AssetLockFundingType::IdentityTopUp, None).await;
        {
            let mut wm = wallet.identity().wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet.wallet_id()).unwrap();
            info.identity_manager
                .add_identity_unstored(
                    Identity::V0(IdentityV0 {
                        id: own,
                        public_keys: BTreeMap::new(),
                        balance: 0,
                        revision: 0,
                    }),
                    3,
                    wallet.wallet_id(),
                )
                .unwrap();
            let lock = info.tracked_asset_locks.get_mut(&bound_to_own).unwrap();
            lock.identity_index = 3;
            lock.status = AssetLockStatus::Consumed;
        }
        assert!(matches!(
            resume(bound_to_own).await,
            Err(PlatformWalletError::AssetLockAlreadyConsumed(o)) if o == bound_to_own
        ));

        let unassigned = track_lock(
            &wallet,
            1,
            AssetLockFundingType::IdentityTopUpNotBound,
            None,
        )
        .await;
        assert!(matches!(
            resume(unassigned).await,
            Err(PlatformWalletError::AssetLockRecipientUnknown(o)) if o == unassigned
        ));
        // Once consumed it pays no one: that is the answer, not the missing
        // recipient, as listing and assignment already say.
        wallet
            .identity()
            .wallet_manager
            .write()
            .await
            .get_wallet_info_mut(&wallet.wallet_id())
            .unwrap()
            .tracked_asset_locks
            .get_mut(&unassigned)
            .unwrap()
            .status = AssetLockStatus::Consumed;
        assert!(matches!(
            resume(unassigned).await,
            Err(PlatformWalletError::AssetLockAlreadyConsumed(o)) if o == unassigned
        ));

        let external = track_lock(
            &wallet,
            2,
            AssetLockFundingType::IdentityTopUpNotBound,
            Some(recorded),
        )
        .await;
        // The lookup runs after the lock went out, so its failure names
        // the lock as held: the payment goes on by resuming it.
        let error = resume(external)
            .await
            .expect_err("Platform does not know it");
        assert!(
            matches!(error.dispatched_source(), PlatformWalletError::IdentityNotFound(id) if *id == recorded),
            "{error:?}"
        );
        assert_eq!(
            error.payment_delivery(),
            PaymentDelivery::LockHeld(external)
        );
        // Recovered from the chain, the lock is no longer one a resume takes
        // on, and Platform may already have used it: the failed lookup is
        // `MaybeSent` and names no lock, never a retryable `NotSent`.
        wallet
            .identity()
            .wallet_manager
            .write()
            .await
            .get_wallet_info_mut(&wallet.wallet_id())
            .unwrap()
            .tracked_asset_locks
            .get_mut(&external)
            .unwrap()
            .status = AssetLockStatus::RecoveredFromChain;
        let error = resume(external)
            .await
            .expect_err("Platform does not know it");
        assert!(
            matches!(error.dispatched_source(), PlatformWalletError::IdentityNotFound(id) if *id == recorded),
            "{error:?}"
        );
        assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
        assert!(!error.is_retryable());

        assert_eq!(wallet.asset_locks().list_tracked_locks().await.len(), 6);
    }

    /// An existing lock recording another identity is refused, and is named
    /// as held only while a resume can take it on: recovered from the chain,
    /// Platform may already have used it, so the refusal names no lock.
    #[tokio::test]
    async fn should_name_a_mismatched_lock_as_held_only_while_it_is_resumable() {
        let requested = Identifier::from([0x65u8; 32]);
        let recorded = Identifier::from([0x66u8; 32]);
        let known = Identity::V0(IdentityV0 {
            id: requested,
            public_keys: BTreeMap::new(),
            balance: 0,
            revision: 0,
        });
        let (wallet, signer) = wallet_where_platform_answers(requested, Some(known)).await;
        let lock = track_lock(
            &wallet,
            7,
            AssetLockFundingType::IdentityTopUpNotBound,
            Some(recorded),
        )
        .await;
        let top_up = || {
            wallet.identity().top_up_external_identity_with_funding(
                &requested,
                AssetLockFunding::FromExistingAssetLock {
                    out_point: lock,
                    consume_invitation_voucher: false,
                },
                &signer,
                None,
                None,
            )
        };

        let error = top_up().await.expect_err("the lock pays another identity");
        assert!(
            matches!(
                error.dispatched_source(),
                PlatformWalletError::AssetLockIdentityRecipientMismatch { out_point, .. }
                    if *out_point == lock
            ),
            "{error:?}"
        );
        assert_eq!(error.payment_delivery(), PaymentDelivery::LockHeld(lock));

        wallet
            .identity()
            .wallet_manager
            .write()
            .await
            .get_wallet_info_mut(&wallet.wallet_id())
            .unwrap()
            .tracked_asset_locks
            .get_mut(&lock)
            .unwrap()
            .status = AssetLockStatus::RecoveredFromChain;
        let error = top_up().await.expect_err("the lock pays another identity");
        assert!(
            matches!(
                error.dispatched_source(),
                PlatformWalletError::AssetLockIdentityRecipientMismatch { out_point, .. }
                    if *out_point == lock
            ),
            "{error:?}"
        );
        assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    }

    /// Records every changeset stored.
    #[derive(Default)]
    struct RecordingStore(Mutex<Vec<PlatformWalletChangeSet>>);

    impl PlatformWalletPersistence for RecordingStore {
        fn store(
            &self,
            _: WalletId,
            changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            self.0.lock().unwrap().push(changeset);
            Ok(())
        }
        fn flush(&self, _: WalletId) -> Result<(), PersistenceError> {
            Ok(())
        }
        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            Ok(ClientStartState::default())
        }
    }

    /// The seed of the wallet `wallet_with_signing_keys_on` creates.
    const WALLET_SEED: [u8; 64] = [7; 64];

    /// The breadcrumb of the last row stored for `key_id` of `identity_id`.
    fn stored_breadcrumb(
        store: &RecordingStore,
        identity_id: Identifier,
        key_id: u32,
    ) -> Option<IdentityKeyDerivationIndices> {
        store
            .0
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find_map(|changeset| {
                changeset
                    .identity_keys
                    .as_ref()?
                    .upserts
                    .get(&(identity_id, key_id))
            })
            .expect("the key is stored")
            .derivation_indices
    }

    /// Platform accepted a new identity registering the `ML_DSA_65` keys the wallet makes
    /// at the latest protocol version. With the wallet's seed to check them against, each key
    /// the wallet derives at its slot takes its breadcrumb; without it, none does, and the keys
    /// are stored all the same.
    #[tokio::test]
    async fn should_give_the_post_quantum_keys_of_an_accepted_identity_checked_breadcrumbs() {
        const IDENTITY_INDEX: u32 = 1;
        for with_seed in [true, false] {
            let store = Arc::new(RecordingStore::default());
            let wallet = wallet_with_signing_keys_on(
                dash_sdk::SdkBuilder::new_mock().build().unwrap(),
                store.clone(),
            )
            .await;
            let wallet = wallet.identity();
            let keys = new_identity_keys(
                &WALLET_SEED,
                wallet.sdk.network,
                IDENTITY_INDEX,
                PlatformVersion::latest().protocol_version,
            )
            .expect("the new identity's keys")
            .keys;
            assert!(keys
                .iter()
                .all(|key| key.key.key_type() == KeyType::ML_DSA_65));
            let identity = Identity::V0(IdentityV0 {
                id: Identifier::from([0xB2; 32]),
                public_keys: keys
                    .iter()
                    .map(|key| (key.key.id(), key.key.clone()))
                    .collect(),
                balance: 0,
                revision: 0,
            });
            let resolve = || -> Result<Zeroizing<[u8; 64]>, PlatformWalletError> {
                Ok(Zeroizing::new(WALLET_SEED))
            };
            store.0.lock().unwrap().clear();

            wallet
                .finish_accepted_registration(
                    &identity,
                    IDENTITY_INDEX,
                    None,
                    with_seed.then_some(&resolve as IdentityKeySeedResolver<'_>),
                )
                .await;

            for key in &keys {
                let key_id = key.key.id();
                let expected = with_seed.then_some(IdentityKeyDerivationIndices {
                    identity_index: IDENTITY_INDEX,
                    key_index: key_id,
                });
                assert_eq!(
                    stored_breadcrumb(&store, identity.id(), key_id),
                    expected,
                    "key {key_id}, with seed: {with_seed}"
                );
            }
        }
    }

    /// A seed that is not the one the keys came from verifies none of them: no breadcrumb is
    /// stored for a key the wallet cannot derive.
    #[tokio::test]
    async fn should_give_no_breadcrumb_to_a_post_quantum_key_another_seed_derived() {
        const IDENTITY_INDEX: u32 = 1;
        let store = Arc::new(RecordingStore::default());
        let wallet = wallet_with_signing_keys_on(
            dash_sdk::SdkBuilder::new_mock().build().unwrap(),
            store.clone(),
        )
        .await;
        let wallet = wallet.identity();
        let keys = new_identity_keys(
            &[0x33; 64],
            wallet.sdk.network,
            IDENTITY_INDEX,
            PlatformVersion::latest().protocol_version,
        )
        .expect("the new identity's keys")
        .keys;
        let identity = Identity::V0(IdentityV0 {
            id: Identifier::from([0xB3; 32]),
            public_keys: keys
                .iter()
                .map(|key| (key.key.id(), key.key.clone()))
                .collect(),
            balance: 0,
            revision: 0,
        });
        let resolve = || -> Result<Zeroizing<[u8; 64]>, PlatformWalletError> {
            Ok(Zeroizing::new(WALLET_SEED))
        };

        wallet
            .finish_accepted_registration(&identity, IDENTITY_INDEX, None, Some(&resolve))
            .await;

        for key in &keys {
            assert_eq!(stored_breadcrumb(&store, identity.id(), key.key.id()), None);
        }
    }

    /// A resolver mapped to the wrong wallet gives another wallet's seed, one that derives the
    /// accepted identity's keys: it is not this wallet's, so it counts as no seed. The identity
    /// is still recorded, and none of its keys takes a breadcrumb.
    #[tokio::test]
    async fn should_give_no_breadcrumb_from_the_seed_of_another_wallet() {
        const IDENTITY_INDEX: u32 = 1;
        const OTHER_WALLET_SEED: [u8; 64] = [0x33; 64];
        let store = Arc::new(RecordingStore::default());
        let wallet = wallet_with_signing_keys_on(
            dash_sdk::SdkBuilder::new_mock().build().unwrap(),
            store.clone(),
        )
        .await;
        let wallet = wallet.identity();
        let keys = new_identity_keys(
            &OTHER_WALLET_SEED,
            wallet.sdk.network,
            IDENTITY_INDEX,
            PlatformVersion::latest().protocol_version,
        )
        .expect("the new identity's keys")
        .keys;
        let identity = Identity::V0(IdentityV0 {
            id: Identifier::from([0xB4; 32]),
            public_keys: keys
                .iter()
                .map(|key| (key.key.id(), key.key.clone()))
                .collect(),
            balance: 0,
            revision: 0,
        });
        let resolve = || -> Result<Zeroizing<[u8; 64]>, PlatformWalletError> {
            Ok(Zeroizing::new(OTHER_WALLET_SEED))
        };

        wallet
            .finish_accepted_registration(&identity, IDENTITY_INDEX, None, Some(&resolve))
            .await;

        {
            let wm = wallet.wallet_manager.read().await;
            let info = wm.get_wallet_info(&wallet.wallet_id).unwrap();
            assert!(
                info.identity_manager.identity(&identity.id()).is_some(),
                "the accepted identity is recorded"
            );
        }
        for key in &keys {
            assert_eq!(stored_breadcrumb(&store, identity.id(), key.key.id()), None);
        }
    }

    /// A new lock is checked against the estimate for the keys it funds, at the network's
    /// version, rounded up to whole duffs: one duff below is refused, typed and before anything
    /// was dispatched; the minimum itself passes. A drain's floor is raised to the minimum, and a
    /// resumed lock is returned as it is.
    #[test]
    fn should_refuse_a_new_lock_below_the_estimate_for_its_keys() {
        use dpp::state_transition::identity_create_transition::IdentityCreateTransition;
        use key_wallet::bip32::ChildIndex;
        use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingAccount;

        let latest = PlatformVersion::latest();
        let keys = new_identity_keys(
            &[0x5A; 64],
            dashcore::Network::Testnet,
            0,
            latest.protocol_version,
        )
        .expect("keys")
        .keys;
        let public_keys: Vec<IdentityPublicKey> = keys.iter().map(|key| key.key.clone()).collect();
        let minimum_duffs =
            IdentityCreateTransition::estimated_funding_for_keys(&public_keys, 0, latest)
                .expect("an estimate")
                .div_ceil(CREDITS_PER_DUFF);
        let from_wallet = |amount_duffs| AssetLockFunding::FromWalletBalance {
            amount_duffs,
            account_index: 0,
            max_fee_duffs: None,
        };

        let refused = refuse_funding_below_the_keys_minimum(
            from_wallet(minimum_duffs - 1),
            &public_keys,
            latest.protocol_version,
            0,
        )
        .expect_err("one duff short");
        assert!(
            matches!(
                refused.dispatched_source(),
                PlatformWalletError::IdentityFundingBelowMinimum { funding_duffs, minimum_duffs: minimum }
                    if *funding_duffs == minimum_duffs - 1 && *minimum == minimum_duffs
            ),
            "{refused:?}"
        );
        assert_eq!(refused.payment_delivery(), crate::PaymentDelivery::NotSent);
        assert!(!refused.is_retryable());

        assert!(matches!(
            refuse_funding_below_the_keys_minimum(
                from_wallet(minimum_duffs),
                &public_keys,
                latest.protocol_version,
                0,
            ),
            Ok(AssetLockFunding::FromWalletBalance { amount_duffs, .. }) if amount_duffs == minimum_duffs
        ));

        for floor in [None, Some(1), Some(minimum_duffs + 7)] {
            let raised = refuse_funding_below_the_keys_minimum(
                AssetLockFunding::DrainAccountBalance {
                    account: AssetLockFundingAccount::Bip44 {
                        account_index: ChildIndex::ZERO,
                    },
                    minimum_lock_duffs: floor,
                },
                &public_keys,
                latest.protocol_version,
                0,
            )
            .expect("a drain is not refused");
            assert!(matches!(
                raised,
                AssetLockFunding::DrainAccountBalance { minimum_lock_duffs: Some(raised), .. }
                    if raised == floor.unwrap_or(0).max(minimum_duffs)
            ));
        }

        let out_point = OutPoint::new(Txid::from_byte_array([9; 32]), 0);
        assert!(matches!(
            refuse_funding_below_the_keys_minimum(
                AssetLockFunding::FromExistingAssetLock {
                    out_point,
                    consume_invitation_voucher: false,
                },
                &public_keys,
                latest.protocol_version,
                0,
            ),
            Ok(AssetLockFunding::FromExistingAssetLock { out_point: resumed, .. }) if resumed == out_point
        ));
    }

    /// A user fee increase raises what a lock must hold, as Drive raises the processing before
    /// it checks the lock can pay: at 2,000 percent, the default minimum is refused before
    /// anything is funded, with the raised minimum, which itself passes; a drain's floor is
    /// raised to it. A resumed lock about to be relayed unproven is held to the same raised
    /// minimum.
    #[test]
    fn should_hold_a_lock_to_the_minimum_its_fee_increase_raises() {
        use dpp::state_transition::identity_create_transition::IdentityCreateTransition;
        use key_wallet::bip32::ChildIndex;
        use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingAccount;

        const INCREASE: UserFeeIncrease = 2_000;
        let latest = PlatformVersion::latest();
        let public_keys: Vec<IdentityPublicKey> = new_identity_keys(
            &[0x5A; 64],
            dashcore::Network::Testnet,
            0,
            latest.protocol_version,
        )
        .expect("keys")
        .keys
        .into_iter()
        .map(|key| key.key)
        .collect();
        let minimum_at = |user_fee_increase| {
            IdentityCreateTransition::estimated_funding_for_keys(
                &public_keys,
                user_fee_increase,
                latest,
            )
            .expect("an estimate")
            .div_ceil(CREDITS_PER_DUFF)
        };
        let default_minimum = minimum_at(0);
        let raised_minimum = minimum_at(INCREASE);
        assert!(raised_minimum > default_minimum);

        let refused = refuse_funding_below_the_keys_minimum(
            AssetLockFunding::FromWalletBalance {
                amount_duffs: default_minimum,
                account_index: 0,
                max_fee_duffs: None,
            },
            &public_keys,
            latest.protocol_version,
            INCREASE,
        )
        .expect_err("enough at default pricing, short at the increase");
        assert!(
            matches!(
                refused.dispatched_source(),
                PlatformWalletError::IdentityFundingBelowMinimum { funding_duffs, minimum_duffs }
                    if *funding_duffs == default_minimum && *minimum_duffs == raised_minimum
            ),
            "{refused:?}"
        );
        assert_eq!(refused.payment_delivery(), crate::PaymentDelivery::NotSent);

        assert!(refuse_funding_below_the_keys_minimum(
            AssetLockFunding::FromWalletBalance {
                amount_duffs: raised_minimum,
                account_index: 0,
                max_fee_duffs: None,
            },
            &public_keys,
            latest.protocol_version,
            INCREASE,
        )
        .is_ok());
        assert!(matches!(
            refuse_funding_below_the_keys_minimum(
                AssetLockFunding::DrainAccountBalance {
                    account: AssetLockFundingAccount::Bip44 {
                        account_index: ChildIndex::ZERO,
                    },
                    minimum_lock_duffs: None,
                },
                &public_keys,
                latest.protocol_version,
                INCREASE,
            ),
            Ok(AssetLockFunding::DrainAccountBalance { minimum_lock_duffs: Some(raised), .. })
                if raised == raised_minimum
        ));

        let refused = refuse_a_lock_below_the_keys_minimum(
            raised_minimum - 1,
            &public_keys,
            latest.protocol_version,
            INCREASE,
        )
        .expect_err("a resumed lock one duff short");
        assert!(
            matches!(
                refused.dispatched_source(),
                PlatformWalletError::IdentityFundingBelowMinimum { minimum_duffs, .. }
                    if *minimum_duffs == raised_minimum
            ),
            "{refused:?}"
        );
        assert!(refuse_a_lock_below_the_keys_minimum(
            raised_minimum,
            &public_keys,
            latest.protocol_version,
            INCREASE,
        )
        .is_ok());
    }

    /// Pins the IS-timeout discriminator: only `FinalityTimeout`
    /// matches, so the IS→CL fallback arms route exactly the cases
    /// we expect. Companion to `is_instant_lock_proof_invalid`
    /// (which discriminates SDK errors at the Platform-rejection
    /// boundary).
    #[test]
    fn is_instant_lock_timeout_only_matches_finality_timeout() {
        let timeout = PlatformWalletError::FinalityTimeout(OutPoint {
            txid: Txid::from([0u8; 32]),
            vout: 0,
        });
        assert!(
            is_instant_lock_timeout(&timeout),
            "FinalityTimeout must route to IS→CL fallback"
        );

        // Adjacent error shapes that share the asset-lock domain but
        // are NOT timeouts — must NOT trigger the fallback.
        let expired = PlatformWalletError::AssetLockExpired("CL not yet available".to_string());
        assert!(
            !is_instant_lock_timeout(&expired),
            "AssetLockExpired must NOT trigger IS→CL fallback \
             (the lock is already past the CL grace window)"
        );

        let not_cl = PlatformWalletError::AssetLockNotChainLocked {
            message: "missing".to_string(),
            after_broadcast: false,
        };
        assert!(
            !is_instant_lock_timeout(&not_cl),
            "AssetLockNotChainLocked must NOT trigger IS→CL fallback"
        );

        let wait_err = PlatformWalletError::AssetLockProofWait("not tracked".to_string());
        assert!(
            !is_instant_lock_timeout(&wait_err),
            "AssetLockProofWait must NOT trigger IS→CL fallback \
             (wallet-state mismatch is a hard failure)"
        );
    }
}
