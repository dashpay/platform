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

use dashcore::OutPoint;
use dpp::balances::credits::CREDITS_PER_DUFF;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::v0::IdentityV0;
use dpp::identity::Identity;
use dpp::identity::IdentityPublicKey;
use dpp::identity::Purpose;
use dpp::identity::SecurityLevel;
use dpp::prelude::{Identifier, UserFeeIncrease};
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;

use dash_sdk::platform::dashpay::identity_id_for_out_point;
use dash_sdk::platform::transition::put_identity::PutIdentity;
use dash_sdk::platform::transition::put_settings::PutSettings;
use dash_sdk::platform::transition::top_up_identity::TopUpIdentityWithMetadata;

use crate::error::{is_asset_lock_already_consumed, PlatformWalletError};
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

use super::registration_recovery::{HeldIndex, LockSettlement};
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
    ///
    /// # A lock that already created its identity
    ///
    /// The identity is recorded only once Platform's answer arrives, so a
    /// process that dies during the wait leaves an identity on Platform that
    /// the wallet does not hold. A resume of that lock asks Platform for the
    /// identity the lock created before it submits anything, and again when
    /// Platform reports the lock already consumed: that identity, when it
    /// carries `keys_map[0]`, is recorded and returned as the registration's
    /// result ([`Self::adopt_identity_created_by_lock`]). Without a resume,
    /// [`Self::recover_registered_identities`] does the same for every such
    /// lock.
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
        // A resumed lock may already have created its identity: an earlier submit Platform
        // accepted whose answer never reached the wallet (the process died while it waited).
        // That identity is the registration's result, recorded now, and nothing is submitted.
        if let (AssetLockFunding::FromExistingAssetLock { out_point, .. }, Some(master_key)) =
            (&funding, keys_map.get(&0))
        {
            if let Some(identity) = self
                .adopt_identity_created_by_lock(*out_point, identity_index, master_key, key_seed)
                .await?
            {
                return Ok(identity);
            }
        }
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
        let resumed_lock = match &funding {
            AssetLockFunding::FromExistingAssetLock { out_point, .. } => {
                keys_map.get(&0).map(|master_key| (*out_point, master_key))
            }
            _ => None,
        };
        // Both stages of the resolution as one result: either may find the lock consumed.
        let resolved = async {
            match self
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
                FundingResolution::Resolved(rf) => Ok(rf),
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
                    Ok(ResolvedFunding {
                        proof: chain_proof,
                        path,
                        tracked_out_point: Some(out_point),
                    })
                }
            }
        }
        .await;
        let ResolvedFunding {
            proof,
            path,
            tracked_out_point,
        } = match resolved {
            Ok(resolved) => resolved,
            // The launch pass may have settled this lock since the check above, also while
            // this resume waited for the lock's proof: the identity the wallet now holds
            // for it is the registration's result.
            Err(error) => {
                let Some((out_point, master_key)) =
                    resumed_lock.filter(|(out_point, _)| reports_lock_consumed(&error, out_point))
                else {
                    return Err(error);
                };
                return match self
                    .adopt_identity_created_by_lock(out_point, identity_index, master_key, key_seed)
                    .await
                {
                    Ok(Some(identity)) => Ok(identity),
                    Ok(None) => Err(error),
                    Err(settlement) => Err(settlement),
                };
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
        // Platform's own "already consumed" answer, kept apart from what reconciling it
        // returns: a failure to record the answer replaces the error, not the fact.
        let platform_reported_consumed = AtomicBool::new(false);
        let submitted = self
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
                if submit_result
                    .as_ref()
                    .is_err_and(|error| is_asset_lock_already_consumed(error, &proof_out_point))
                {
                    platform_reported_consumed.store(true, Ordering::Relaxed);
                }
                self.asset_locks
                    .reconcile_asset_lock_submit_result(
                        submit_result,
                        &proof_out_point,
                        &effective_proof,
                        None,
                    )
                    .await
            })
            .await;
        let identity = match submitted {
            Ok(identity) => identity,
            // Platform reports this lock spent. When the identity it created is this
            // registration's (an earlier submit of this lock landed after the check above),
            // that identity is the result. One that cannot be confirmed leaves the error as
            // it is; one confirmed that the wallet could not put on file reports that.
            Err(error) => {
                let Some(master_key) = placeholder.public_keys().get(&0).filter(|_| {
                    platform_reported_consumed.load(Ordering::Relaxed)
                        || reports_lock_consumed(&error, &proof_out_point)
                }) else {
                    return Err(error);
                };
                return match self
                    .adopt_identity_created_by_lock(
                        proof_out_point,
                        identity_index,
                        master_key,
                        key_seed,
                    )
                    .await
                {
                    Ok(Some(identity)) => Ok(identity),
                    Ok(None) => Err(error),
                    Err(settlement) => Err(settlement),
                };
            }
        };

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

    /// The identity the registration lock at `out_point` already created, on file in the
    /// wallet at `identity_index` with the lock marked consumed
    /// ([`Self::settle_registration_lock`]). `Ok(None)`, with nothing changed, when there is
    /// none to adopt; an error when there is one and the wallet could not put it on file, in
    /// which case the lock is left as it was for [`Self::recover_registered_identities`].
    ///
    /// Platform derives a new identity's id from the outpoint of the lock that funds it, so an
    /// identity at that id was created by this lock and by nothing else. It is adopted only
    /// when its key 0 is `master_key`, the MASTER key this registration registers at
    /// `identity_index`: an identity created with other keys is not this registration's.
    /// Its keys are the ones Platform holds now, which may be more than the registration's,
    /// so each takes a derivation breadcrumb only when the wallet's seed derives it
    /// ([`Self::derive_key_breadcrumbs`]). A wallet that holds no private key in process
    /// needs `key_seed` for that; without it the call fails once Platform has shown the
    /// identity exists, since submitting again could not succeed.
    ///
    /// Only a lock tracked for a registration at `identity_index` is asked about, whatever
    /// its status on file short of consumed (a status shows what reached the store, not
    /// whether an earlier process submitted). An identity the wallet already holds at the
    /// index is returned without asking Platform, also when another pass has marked the
    /// lock consumed meanwhile. A lookup Platform does not answer adopts nothing; the caller
    /// goes on as it would have.
    pub(super) async fn adopt_identity_created_by_lock(
        &self,
        out_point: OutPoint,
        identity_index: u32,
        master_key: &IdentityPublicKey,
        key_seed: Option<IdentityKeySeedResolver<'_>>,
    ) -> Result<Option<Identity>, PlatformWalletError> {
        let status = match self.asset_locks.tracked_resume_metadata(&out_point).await {
            Some((AssetLockFundingType::IdentityRegistration, tracked_index, status, _))
                if tracked_index == identity_index =>
            {
                status
            }
            _ => return Ok(None),
        };
        let identity_id = identity_id_for_out_point(out_point);
        if status.is_consumed() {
            // Settled already (the launch pass got there first): the identity on file is
            // the result when it is this registration's.
            return Ok(self
                .held_identity_at(&identity_id, identity_index)
                .await
                .filter(|identity| {
                    identity.public_keys().get(&0).is_some_and(|key| {
                        key.key_type() == master_key.key_type() && key.data() == master_key.data()
                    })
                }));
        }
        let lock_identity = match self.fetch_lock_identity(out_point, None).await {
            Ok(Some(lock_identity)) => lock_identity,
            Ok(None) => return Ok(None),
            Err(error) => {
                tracing::warn!(
                    %out_point,
                    %error,
                    "could not ask Platform whether a registration lock created its identity"
                );
                return Ok(None);
            }
        };
        let registered_here = lock_identity
            .identity
            .public_keys()
            .get(&0)
            .is_some_and(|key| {
                key.key_type() == master_key.key_type() && key.data() == master_key.data()
            });
        if !registered_here {
            tracing::warn!(
                %out_point,
                identity_index,
                "a registration lock created an identity whose master key is not the one \
                 this registration registers; it is not recorded at this index"
            );
            return Ok(None);
        }
        let (keys_in_process, network) = {
            let wm = self.wallet_manager.read().await;
            let (wallet, _) = self
                .current_wallet_and_info(&wm)
                .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?;
            (
                !(wallet.is_external_signable() || wallet.is_watch_only()),
                wallet.network,
            )
        };
        // The seed lives for the derivation only: no request is made while it is held.
        let key_decisions = {
            let seed = if keys_in_process {
                None
            } else {
                match self.resolve_recovery_seed(key_seed).await {
                    Some(seed) => Some(seed),
                    // Platform holds this registration's identity: submitting again
                    // cannot succeed, so the resume stops here with the lock as it was.
                    None => {
                        return Err(PlatformWalletError::InvalidIdentityData(format!(
                            "the registration lock {out_point} already created identity \
                             {identity_id}; the wallet's seed is needed to put it on file \
                             and was not available"
                        )))
                    }
                }
            };
            self.derive_key_breadcrumbs(
                &lock_identity.identity,
                identity_index,
                network,
                seed.as_deref(),
            )
            .await?
        };
        tracing::info!(
            %out_point,
            %identity_id,
            identity_index,
            "a registration lock had already created its identity; recording it"
        );
        match self
            .settle_registration_lock(
                out_point,
                identity_index,
                lock_identity,
                key_decisions,
                HeldIndex::LeaveLock,
            )
            .await?
        {
            LockSettlement::Held(identity) => Ok(Some(identity)),
            LockSettlement::IndexHeldByAnother => {
                Err(PlatformWalletError::InvalidIdentityData(format!(
                    "the registration lock {out_point} created identity {identity_id}, but \
                     identity index {identity_index} of this wallet holds another identity"
                )))
            }
        }
    }
}

/// Whether `error`, a failed submit of the registration funded by the lock at `out_point`,
/// carries Platform's report that the lock is already consumed: the refusal itself
/// ([`PlatformWalletError::AssetLockAlreadyConsumed`]), or the same verdict arriving from the
/// result stream of a submit whose outcome is unconfirmed, which the SDK does not read as a
/// refusal. Either is a reason to look the lock's identity up, and no more than that.
fn reports_lock_consumed(error: &PlatformWalletError, out_point: &OutPoint) -> bool {
    match error.dispatched_source() {
        PlatformWalletError::AssetLockAlreadyConsumed(consumed) => consumed == out_point,
        PlatformWalletError::Sdk(dash_sdk::Error::StateTransitionResultUnconfirmed(inner)) => {
            is_asset_lock_already_consumed(inner, out_point)
        }
        _ => false,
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
        // Step 1: retrieve the identity + its HD index.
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

        // Step 3: submit. Two Platform-side fallback layers (matches
        // `register_identity_with_funding`): CL-height-too-low retries
        // bump `user_fee_increase` to bypass Tenderdash's invalid-tx
        // cache, and an unusable IS proof triggers an IS→CL upgrade on
        // the same outpoint.
        // Every failure until Platform accepts goes through the funded-lock
        // seam, as in `register_identity_with_funding`.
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

        Ok(new_balance)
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
    use super::super::master_key_lookup::test_support as lookup_support;
    use super::super::signing_key::tests::{wallet_with_signing_keys_on, CapturingStore};
    use super::*;
    use crate::changeset::IdentityKeyDerivationIndices;
    use crate::changeset::{
        ClientStartState, PersistenceError, PlatformWalletChangeSet, PlatformWalletPersistence,
    };
    use crate::error::is_instant_lock_timeout;
    use crate::test_support::WalletSigner;
    use crate::wallet::asset_lock::tracked::{AssetLockStatus, TrackedAssetLock};
    use crate::wallet::identity::network::new_identity_keys;
    use crate::wallet::platform_wallet::WalletId;
    use crate::PlatformWallet;
    use dashcore::{Transaction, Txid};
    use dpp::address_funds::AddressWitness;
    use dpp::consensus::basic::identity::IdentityAssetLockTransactionOutPointAlreadyConsumedError;
    use dpp::identity::accessors::IdentitySettersV0;
    use dpp::identity::identity_public_key::accessors::v0::{
        IdentityPublicKeyGettersV0, IdentityPublicKeySettersV0,
    };
    use dpp::identity::KeyType;
    use dpp::platform_value::BinaryData;
    use dpp::version::PlatformVersion;
    use dpp::ProtocolError;
    use key_wallet::Network;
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

    /// A wallet restored from [`WALLET_SEED`] that tracks a registration lock built for
    /// identity index 1 in `status`, with the lock's outpoint and the store its changesets
    /// reach.
    async fn wallet_tracking_a_registration_lock(
        sdk: dash_sdk::Sdk,
        status: AssetLockStatus,
    ) -> (Arc<PlatformWallet>, OutPoint, Arc<CapturingStore>) {
        let (wallet, store) =
            lookup_support::restored_wallet(sdk, &RESTORED_SEED, Network::Testnet).await;
        let (transaction, out_point) = registration_lock();
        {
            let mut wm = wallet.identity().wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet.wallet_id()).unwrap();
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
                    status,
                    proof: None,
                    shielded_recipient: None,
                },
            );
        }
        (wallet, out_point, store)
    }

    /// The seed of the wallet [`wallet_tracking_a_registration_lock`] restores.
    const RESTORED_SEED: [u8; 64] = [7; 64];

    /// The host's resolver of that wallet's seed.
    fn restored_seed() -> Result<Zeroizing<[u8; 64]>, PlatformWalletError> {
        Ok(Zeroizing::new(RESTORED_SEED))
    }

    fn registration_lock() -> (Transaction, OutPoint) {
        let transaction = Transaction {
            version: 3,
            lock_time: 0,
            input: vec![],
            output: vec![],
            special_transaction_payload: None,
        };
        let out_point = OutPoint::new(transaction.txid(), 0);
        (transaction, out_point)
    }

    /// The identity the wallet registers at identity index 1, as the lock at `out_point`
    /// creates it.
    fn identity_created_by(out_point: OutPoint) -> Identity {
        let mut identity = lookup_support::bip32_identity(&RESTORED_SEED, Network::Testnet, 1, 0);
        identity.set_id(identity_id_for_out_point(out_point));
        identity
    }

    async fn tracked_status(wallet: &PlatformWallet, out_point: &OutPoint) -> AssetLockStatus {
        let wm = wallet.identity().wallet_manager.read().await;
        wm.get_wallet_info(&wallet.wallet_id())
            .unwrap()
            .tracked_asset_locks[out_point]
            .status
            .clone()
    }

    /// The process died while an earlier registration waited for Platform's answer, and
    /// the user resumes the lock: the identity it created is the registration's result. It
    /// is recorded at the lock's index and the lock is consumed, instead of the resume
    /// ending in "already consumed" with the paid-for identity missing from the wallet.
    #[tokio::test]
    async fn should_adopt_the_identity_a_resumed_registration_lock_already_created() {
        let (_, out_point) = registration_lock();
        let on_chain = identity_created_by(out_point);
        let mut sdk = dash_sdk::SdkBuilder::new_mock().build().unwrap();
        sdk.mock()
            .expect_fetch(on_chain.id(), Some(on_chain.clone()))
            .await
            .unwrap();
        let (wallet, out_point, store) =
            wallet_tracking_a_registration_lock(sdk, AssetLockStatus::RecoveredFromChain).await;
        let master_key = on_chain.public_keys()[&0].clone();

        let adopted = wallet
            .identity()
            .adopt_identity_created_by_lock(out_point, 1, &master_key, Some(&restored_seed))
            .await
            .unwrap()
            .expect("the lock's identity is adopted");

        assert_eq!(adopted.id(), on_chain.id());
        {
            let wm = wallet.identity().wallet_manager.read().await;
            let info = wm.get_wallet_info(&wallet.wallet_id()).unwrap();
            assert_eq!(
                info.identity_manager
                    .identity_id_at_index(&wallet.wallet_id(), 1),
                Some(on_chain.id())
            );
        }
        assert_eq!(
            tracked_status(&wallet, &out_point).await,
            AssetLockStatus::Consumed
        );
        assert_eq!(
            store
                .stored_key(on_chain.id(), 0)
                .expect("the key reaches the store")
                .derivation_indices,
            Some(IdentityKeyDerivationIndices {
                identity_index: 1,
                key_index: 0,
            })
        );
    }

    /// An identity at the lock's id registered with another MASTER key is not this
    /// registration's: nothing is recorded and the lock stays as it was.
    #[tokio::test]
    async fn should_not_adopt_an_identity_registered_with_another_master_key() {
        let (_, out_point) = registration_lock();
        let on_chain = identity_created_by(out_point);
        let mut sdk = dash_sdk::SdkBuilder::new_mock().build().unwrap();
        sdk.mock()
            .expect_fetch(on_chain.id(), Some(on_chain.clone()))
            .await
            .unwrap();
        let (wallet, out_point, _) =
            wallet_tracking_a_registration_lock(sdk, AssetLockStatus::ChainLocked).await;
        let other_master_key =
            lookup_support::bip32_identity(&RESTORED_SEED, Network::Testnet, 2, 0).public_keys()
                [&0]
                .clone();

        let adopted = wallet
            .identity()
            .adopt_identity_created_by_lock(out_point, 1, &other_master_key, Some(&restored_seed))
            .await
            .unwrap();

        assert!(adopted.is_none());
        assert_eq!(
            tracked_status(&wallet, &out_point).await,
            AssetLockStatus::ChainLocked
        );
    }

    /// Nothing is adopted, and the lock stays as it was, when Platform has no identity for
    /// the lock or does not answer (the mock has no answer for the second wallet's lookup).
    #[tokio::test]
    async fn should_adopt_nothing_when_the_lock_created_no_identity_or_platform_is_silent() {
        let (_, out_point) = registration_lock();
        let on_chain = identity_created_by(out_point);
        let master_key = on_chain.public_keys()[&0].clone();

        let mut sdk = dash_sdk::SdkBuilder::new_mock().build().unwrap();
        sdk.mock()
            .expect_fetch(on_chain.id(), None::<Identity>)
            .await
            .unwrap();
        let silent = dash_sdk::SdkBuilder::new_mock().build().unwrap();
        for sdk in [sdk, silent] {
            let (wallet, out_point, _) =
                wallet_tracking_a_registration_lock(sdk, AssetLockStatus::InstantSendLocked).await;
            let adopted = wallet
                .identity()
                .adopt_identity_created_by_lock(out_point, 1, &master_key, Some(&restored_seed))
                .await
                .unwrap();
            assert!(adopted.is_none());
            assert_eq!(
                tracked_status(&wallet, &out_point).await,
                AssetLockStatus::InstantSendLocked
            );
        }
    }

    /// A lock tracked for another identity index is not this registration's: it is not
    /// asked about, and the identity the mock would answer with is not adopted.
    #[tokio::test]
    async fn should_not_ask_about_a_lock_tracked_for_another_identity_index() {
        let (_, out_point) = registration_lock();
        let on_chain = identity_created_by(out_point);
        let master_key = on_chain.public_keys()[&0].clone();
        let mut sdk = dash_sdk::SdkBuilder::new_mock().build().unwrap();
        sdk.mock()
            .expect_fetch(on_chain.id(), Some(on_chain.clone()))
            .await
            .unwrap();
        let (wallet, out_point, _) =
            wallet_tracking_a_registration_lock(sdk, AssetLockStatus::ChainLocked).await;

        let adopted = wallet
            .identity()
            .adopt_identity_created_by_lock(out_point, 2, &master_key, Some(&restored_seed))
            .await
            .unwrap();

        assert!(adopted.is_none());
        assert_eq!(
            tracked_status(&wallet, &out_point).await,
            AssetLockStatus::ChainLocked
        );
    }

    /// A status on file shows what reached the store, not whether the process that wrote
    /// it went on to submit: a lock whose row still says `Built` is asked about too, and
    /// the identity it created is adopted.
    #[tokio::test]
    async fn should_adopt_the_identity_of_a_lock_whose_row_still_says_built() {
        let (_, out_point) = registration_lock();
        let on_chain = identity_created_by(out_point);
        let master_key = on_chain.public_keys()[&0].clone();
        let mut sdk = dash_sdk::SdkBuilder::new_mock().build().unwrap();
        sdk.mock()
            .expect_fetch(on_chain.id(), Some(on_chain.clone()))
            .await
            .unwrap();
        let (wallet, out_point, _) =
            wallet_tracking_a_registration_lock(sdk, AssetLockStatus::Built).await;

        let adopted = wallet
            .identity()
            .adopt_identity_created_by_lock(out_point, 1, &master_key, Some(&restored_seed))
            .await
            .unwrap();

        assert_eq!(adopted.map(|identity| identity.id()), Some(on_chain.id()));
        assert_eq!(
            tracked_status(&wallet, &out_point).await,
            AssetLockStatus::Consumed
        );
    }

    /// The identity Platform holds may carry keys added after the registration. One the
    /// wallet's seed does not derive at its slot is stored without a derivation breadcrumb:
    /// a breadcrumb would have the host derive, and sign with, another key.
    #[tokio::test]
    async fn should_give_no_breadcrumb_to_a_later_key_the_wallet_does_not_derive() {
        let (_, out_point) = registration_lock();
        let mut on_chain = identity_created_by(out_point);
        let mut added_elsewhere =
            lookup_support::bip32_identity(&RESTORED_SEED, Network::Testnet, 9, 0).public_keys()
                [&0]
                .clone();
        added_elsewhere.set_id(1);
        added_elsewhere.set_security_level(SecurityLevel::HIGH);
        on_chain.add_public_key(added_elsewhere);
        let master_key = on_chain.public_keys()[&0].clone();
        let mut sdk = dash_sdk::SdkBuilder::new_mock().build().unwrap();
        sdk.mock()
            .expect_fetch(on_chain.id(), Some(on_chain.clone()))
            .await
            .unwrap();
        let (wallet, out_point, store) =
            wallet_tracking_a_registration_lock(sdk, AssetLockStatus::ChainLocked).await;

        wallet
            .identity()
            .adopt_identity_created_by_lock(out_point, 1, &master_key, Some(&restored_seed))
            .await
            .unwrap()
            .expect("the lock's identity is adopted");

        assert_eq!(
            store
                .stored_key(on_chain.id(), 0)
                .expect("the master key reaches the store")
                .derivation_indices,
            Some(IdentityKeyDerivationIndices {
                identity_index: 1,
                key_index: 0,
            })
        );
        assert_eq!(
            store
                .stored_key(on_chain.id(), 1)
                .expect("the later key reaches the store")
                .derivation_indices,
            None
        );
    }

    /// An identity signer a resume that adopts must never reach.
    #[derive(Debug)]
    struct UnreachedSigner;

    #[async_trait::async_trait]
    impl Signer<IdentityPublicKey> for UnreachedSigner {
        async fn sign(
            &self,
            _key: &IdentityPublicKey,
            _data: &[u8],
        ) -> Result<BinaryData, ProtocolError> {
            panic!("a resume that found its identity signs nothing")
        }

        async fn sign_create_witness(
            &self,
            _key: &IdentityPublicKey,
            _data: &[u8],
        ) -> Result<AddressWitness, ProtocolError> {
            panic!("a resume that found its identity signs nothing")
        }

        fn can_sign_with(&self, _key: &IdentityPublicKey) -> bool {
            true
        }
    }

    /// The wallet's asset-lock signer, which such a resume never reaches either.
    async fn lock_signer(wallet: &PlatformWallet) -> WalletSigner {
        let wm = wallet.identity().wallet_manager.read().await;
        WalletSigner::for_wallet(wm.get_wallet(&wallet.wallet_id()).unwrap().clone())
    }

    /// Through the public call: a resume of a lock whose identity Platform already holds
    /// returns that identity, on file with the lock consumed, before any funding is
    /// resolved or anything is signed.
    #[tokio::test]
    async fn should_return_the_identity_a_resumed_lock_already_created_without_submitting() {
        let (_, out_point) = registration_lock();
        let on_chain = identity_created_by(out_point);
        let mut sdk = dash_sdk::SdkBuilder::new_mock().build().unwrap();
        sdk.mock()
            .expect_fetch(on_chain.id(), Some(on_chain.clone()))
            .await
            .unwrap();
        let (wallet, out_point, _) =
            wallet_tracking_a_registration_lock(sdk, AssetLockStatus::ChainLocked).await;
        let asset_lock_signer = lock_signer(&wallet).await;

        let identity = wallet
            .identity()
            .register_identity_with_funding(
                AssetLockFunding::FromExistingAssetLock {
                    out_point,
                    consume_invitation_voucher: false,
                },
                1,
                on_chain.public_keys().clone(),
                &UnreachedSigner,
                &asset_lock_signer,
                Some(&restored_seed),
                None,
            )
            .await
            .expect("the identity the lock created");

        assert_eq!(identity.id(), on_chain.id());
        assert_eq!(
            tracked_status(&wallet, &out_point).await,
            AssetLockStatus::Consumed
        );
    }

    /// Through the public call: once Platform has shown the lock's identity, a wallet that
    /// cannot read its seed to put it on file fails there. It does not go on to resolve
    /// funding and submit again, and the lock stays as it was.
    #[tokio::test]
    async fn should_stop_a_resume_that_cannot_put_its_confirmed_identity_on_file() {
        let (_, out_point) = registration_lock();
        let on_chain = identity_created_by(out_point);
        let mut sdk = dash_sdk::SdkBuilder::new_mock().build().unwrap();
        sdk.mock()
            .expect_fetch(on_chain.id(), Some(on_chain.clone()))
            .await
            .unwrap();
        let (wallet, out_point, store) =
            wallet_tracking_a_registration_lock(sdk, AssetLockStatus::ChainLocked).await;
        let asset_lock_signer = lock_signer(&wallet).await;

        let error = wallet
            .identity()
            .register_identity_with_funding(
                AssetLockFunding::FromExistingAssetLock {
                    out_point,
                    consume_invitation_voucher: false,
                },
                1,
                on_chain.public_keys().clone(),
                &UnreachedSigner,
                &asset_lock_signer,
                None,
                None,
            )
            .await
            .expect_err("the seed is not available");

        assert!(
            matches!(error, PlatformWalletError::InvalidIdentityData(_)),
            "{error:?}"
        );
        assert_eq!(
            tracked_status(&wallet, &out_point).await,
            AssetLockStatus::ChainLocked
        );
        assert!(store.take().is_empty(), "nothing is stored");
    }

    /// A wallet that holds no private key in process cannot check the identity's keys
    /// without its seed: nothing is adopted and the lock stays as it was.
    #[tokio::test]
    async fn should_adopt_nothing_without_the_seed_of_a_wallet_that_holds_no_key() {
        let (_, out_point) = registration_lock();
        let on_chain = identity_created_by(out_point);
        let master_key = on_chain.public_keys()[&0].clone();
        let mut sdk = dash_sdk::SdkBuilder::new_mock().build().unwrap();
        sdk.mock()
            .expect_fetch(on_chain.id(), Some(on_chain.clone()))
            .await
            .unwrap();
        let (wallet, out_point, store) =
            wallet_tracking_a_registration_lock(sdk, AssetLockStatus::ChainLocked).await;

        let adopted = wallet
            .identity()
            .adopt_identity_created_by_lock(out_point, 1, &master_key, None)
            .await;

        assert!(
            matches!(adopted, Err(PlatformWalletError::InvalidIdentityData(_))),
            "the resume stops instead of submitting again: {adopted:?}"
        );
        assert_eq!(
            tracked_status(&wallet, &out_point).await,
            AssetLockStatus::ChainLocked
        );
        assert!(store.take().is_empty(), "nothing is stored");
    }

    /// The identity the wallet holds for the lock was registered with another master key
    /// than this resume registers: it is not this registration's result, as it would not
    /// be when fetched.
    #[tokio::test]
    async fn should_not_return_a_held_identity_registered_with_another_master_key() {
        let (_, out_point) = registration_lock();
        let on_chain = identity_created_by(out_point);
        let mut other_master = on_chain.public_keys()[&0].clone();
        other_master.set_data(vec![7u8; 33].into());
        let (wallet, out_point, _) = wallet_tracking_a_registration_lock(
            dash_sdk::SdkBuilder::new_mock().build().unwrap(),
            AssetLockStatus::Consumed,
        )
        .await;
        {
            let mut wm = wallet.identity().wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet.wallet_id()).unwrap();
            info.identity_manager
                .add_identity_unstored(on_chain.clone(), 1, wallet.wallet_id())
                .unwrap();
        }

        let adopted = wallet
            .identity()
            .adopt_identity_created_by_lock(out_point, 1, &other_master, None)
            .await
            .unwrap();

        assert!(adopted.is_none());
    }

    /// A resume that lost a race with the launch pass finds its lock consumed and the
    /// identity in the wallet: that identity is its result, without asking Platform (the
    /// mock has no answer), not an "already consumed" refusal.
    #[tokio::test]
    async fn should_return_the_identity_the_wallet_holds_for_a_lock_already_consumed() {
        let (_, out_point) = registration_lock();
        let on_chain = identity_created_by(out_point);
        let master_key = on_chain.public_keys()[&0].clone();
        let (wallet, out_point, _) = wallet_tracking_a_registration_lock(
            dash_sdk::SdkBuilder::new_mock().build().unwrap(),
            AssetLockStatus::Consumed,
        )
        .await;
        {
            let mut wm = wallet.identity().wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet.wallet_id()).unwrap();
            info.identity_manager
                .add_identity_unstored(on_chain.clone(), 1, wallet.wallet_id())
                .unwrap();
        }

        let adopted = wallet
            .identity()
            .adopt_identity_created_by_lock(out_point, 1, &master_key, None)
            .await
            .unwrap();

        assert_eq!(adopted.map(|identity| identity.id()), Some(on_chain.id()));
    }

    /// Platform's report that the lock is consumed is recognised as the refusal itself and
    /// as the verdict of an unconfirmed submit's result stream, for this lock only.
    #[test]
    fn should_recognise_a_consumed_lock_reported_by_an_unconfirmed_result() {
        let (_, out_point) = registration_lock();
        let other = OutPoint::new(out_point.txid, 1);
        let consumed = |out_point: OutPoint| {
            dash_sdk::Error::Protocol(dpp::ProtocolError::ConsensusError(Box::new(
                IdentityAssetLockTransactionOutPointAlreadyConsumedError::new(
                    out_point.txid,
                    out_point.vout as usize,
                )
                .into(),
            )))
        };
        let unconfirmed = |out_point: OutPoint| {
            PlatformWalletError::Sdk(dash_sdk::Error::StateTransitionResultUnconfirmed(Box::new(
                consumed(out_point),
            )))
        };

        assert!(reports_lock_consumed(
            &PlatformWalletError::AssetLockAlreadyConsumed(out_point),
            &out_point
        ));
        assert!(reports_lock_consumed(&unconfirmed(out_point), &out_point));
        assert!(reports_lock_consumed(
            &PlatformWalletError::PaymentAlreadyDispatched {
                held_lock: None,
                source: Box::new(unconfirmed(out_point)),
            },
            &out_point
        ));
        assert!(!reports_lock_consumed(&unconfirmed(other), &out_point));
        assert!(!reports_lock_consumed(
            &PlatformWalletError::AssetLockAlreadyConsumed(other),
            &out_point
        ));
        assert!(!reports_lock_consumed(
            &PlatformWalletError::Sdk(dash_sdk::Error::StateTransitionResultUnconfirmed(Box::new(
                dash_sdk::Error::Generic("timed out".into())
            ))),
            &out_point
        ));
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
