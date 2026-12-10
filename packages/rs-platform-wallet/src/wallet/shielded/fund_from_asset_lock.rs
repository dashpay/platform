//! Orchestrated shielded funding from a Core asset lock.
//!
//! Mirrors `wallet/platform_addresses/fund_from_asset_lock.rs` but
//! credits the *shielded* pool (Type 18 `ShieldFromAssetLock`) instead
//! of platform addresses (Type 14 `AddressFundingFromAssetLock`).
//!
//! ## Pipeline
//!
//! 1. **Pre-flight** — exactly-one recipient today (the multi-shape
//!    `Vec<(OrchardAddress, Credits)>` API is in place so the caller
//!    signature doesn't change when DPP grows multi-output Orchard
//!    bundles for Type 18; see [`validate_shielded_recipients`]).
//! 2. **Resolve funding** — delegate to the shared
//!    `AssetLockManager::resolve_funding_observing_out_point`.
//!    The Orchard bundle commits to the locked outpoint, not to the lock
//!    proof, so it is proved on the blocking pool as soon as the outpoint
//!    is known (the lock is ready for dispatch, or a resumed lock passes
//!    its checks), while network acceptance and the InstantSend lock are awaited.
//! 3. **Submit** — wrap the build-and-broadcast in
//!    `submit_with_cl_height_retry`; each attempt wraps the proved bundle
//!    with [`ProvedShieldFromAssetLockBundle::build_transition_with_signer`]
//!    so the asset-lock-proof signature is routed through the external
//!    `key_wallet::signer::Signer` (the host never sees the raw key).
//!    IS→CL fallback fires when `needs_chain_lock_proof` matches:
//!    Platform rejected the IS signature, the InstantSend proof
//!    made the transition too large (the SDK refuses that before
//!    broadcast with a typed error), or its funding transaction has
//!    more inputs than an InstantSend proof may carry. Every attempt re-signs
//!    the one proved bundle rather than proving again.
//! 4. **Finalize lock state** — a verified submit completes a wallet drain
//!    (`DrainCompleted`) or consumes a generic lock. A resumed drain that
//!    Platform rejects because its exact outpoint was already consumed is
//!    completed too: only this wallet can spend the lock, so an earlier
//!    attempt landed. For a generic lock an unauthenticated "already
//!    consumed" rejection is recorded only as nonterminal
//!    consumption-unknown state after Core ChainLock finality; it never
//!    creates a terminal `Consumed` tombstone.

use dash_sdk::platform::transition::broadcast::BroadcastStateTransition;
use dash_sdk::platform::transition::put_settings::PutSettings;
use dashcore::OutPoint;
use dpp::address_funds::{OrchardAddress, PlatformAddress, ORCHARD_ADDRESS_SIZE};

use crate::changeset::{ShieldedRecipientRaw, SHIELDED_RECIPIENT_SIZE};
use dpp::asset_lock::StoredAssetLockInfo;
use dpp::balances::credits::CREDITS_PER_DUFF;
use dpp::fee::Credits;
use dpp::prelude::AssetLockProof;
use dpp::shielded::builder::{OrchardProver, ProvedShieldFromAssetLockBundle};
use dpp::shielded::{
    compute_minimum_shielded_fee, max_shield_from_asset_lock_actions,
    max_shielded_actions_per_transition,
};
use dpp::state_transition::proof_result::StateTransitionProofResult;
use dpp::state_transition::StateTransitionType;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;

use crate::wallet::asset_lock::tracked::AssetLockStatus;
use crate::wallet::asset_lock::AssetLockOperationState;

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;
use tokio_util::task::AbortOnDropHandle;

use crate::broadcaster::TransactionBroadcaster;
use crate::error::is_asset_lock_already_consumed;
use crate::wallet::asset_lock::manager::AssetLockManager;
use crate::wallet::asset_lock::orchestration::{
    out_point_from_proof, AssetLockFunding, FundingResolution, ResolvedFunding,
};
use crate::wallet::asset_lock::AssetLockBuiltObserver;
use crate::wallet::shielded::activity::{
    ShieldedActivityEntry, ShieldedActivityKind, ShieldedActivityStatus, ShieldedDirection,
};
use crate::wallet::shielded::activity_recorder::{
    build_pending_entry, visible_output_cmxs, with_status, LiveEntryParams,
};
use crate::wallet::shielded::operations::queue_shielded_activity;
use crate::wallet::shielded::SubwalletId;
use crate::wallet::PlatformWallet;
use crate::PlatformWalletError;

/// On-wire Orchard action count for a `ShieldFromAssetLock` bundle with
/// `dummy_outputs` anonymity-set fillers appended after the single real
/// output.
///
/// `build_output_only_bundle` configures Orchard's
/// `BundleType::Transactional { flags: SPENDS_DISABLED, bundle_required: false }`.
/// For `1 + dummy_outputs` outputs and zero spends, Orchard's `num_actions`
/// is `max(1 + dummy_outputs, MIN_ACTIONS)` where `MIN_ACTIONS == 2`. Consensus
/// prices the flat shielded fee from the on-wire `actions.len()`
/// (`transform_into_action` Step 3b), so the wallet's fee reservation MUST be
/// computed from this exact count or the transition is rejected — see the
/// `validate_structure` / `transform_into_action` checks in rs-dpp / rs-drive-abci.
///
/// With `dummy_outputs == 0` this returns `2`, the historical single-output count.
pub(crate) fn shield_from_asset_lock_num_actions(dummy_outputs: usize) -> usize {
    dummy_outputs.saturating_add(1).max(2)
}

/// Refuse a `ShieldFromAssetLock` batch of `num_actions` that no proof can carry: above
/// [`max_shielded_actions_per_transition`] even the ChainLock proof's transition exceeds
/// `max_state_transition_size`, or, from protocol version 16, the bundle exceeds
/// `max_shielded_transition_actions`. The batch is never shrunk to fit (that would change the
/// fee and the payout); it is refused before any Core funds are committed or any proof is
/// awaited.
pub(crate) fn ensure_shield_batch_fits(
    num_actions: usize,
    platform_version: &dpp::version::PlatformVersion,
) -> Result<(), PlatformWalletError> {
    let max_actions = max_shielded_actions_per_transition(platform_version);
    if num_actions > usize::from(max_actions) {
        return Err(PlatformWalletError::ShieldedBuildError(format!(
            "a ShieldFromAssetLock of {num_actions} actions does not fit one transition at \
             protocol version {} (at most {max_actions}); request fewer anonymity fillers",
            platform_version.protocol_version
        )));
    }
    Ok(())
}

/// What the funded phase of [`PlatformWallet::shielded_fund_from_asset_lock`]
/// hands to the bookkeeping that follows Platform's acceptance.
struct FundedShield<T> {
    landed: T,
    drain_operation_id: Option<[u8; 16]>,
    proof_out_point: OutPoint,
    asset_lock_value_credits: Credits,
    pool_fee_credits: Credits,
}

impl<B: TransactionBroadcaster + ?Sized> AssetLockManager<B> {
    /// Drain-aware form of [`Self::reconcile_asset_lock_submit_result`].
    ///
    /// A drain's lock is single-use and only this wallet holds its key, so
    /// Platform's exact-outpoint "already consumed" verdict on an
    /// operation-tagged lock means an earlier Type18 for the same lock landed:
    /// the drain is completed and `Ok(None)` is returned (nothing landed in
    /// THIS call, so the caller records no history; the scan surfaces the
    /// note). Every other outcome, and every lock without an operation,
    /// defers to the generic reconciliation unchanged.
    async fn settle_asset_lock_submit_result<T>(
        &self,
        result: Result<T, dash_sdk::Error>,
        out_point: &OutPoint,
        effective_proof: &AssetLockProof,
        chain_lock_timeout: Option<Duration>,
        drain_operation_id: Option<[u8; 16]>,
    ) -> Result<Option<T>, PlatformWalletError> {
        if let (Err(error), Some(operation_id)) = (&result, drain_operation_id) {
            if is_asset_lock_already_consumed(error, out_point) {
                // Platform consumed the lock: whatever fails while recording
                // that is never `NotSent`, and the lock is not the way on.
                self.complete_wallet_drain(*out_point, operation_id)
                    .await
                    .map_err(|e| e.after_dispatch().without_held_lock())?;
                return Ok(None);
            }
        }
        self.reconcile_asset_lock_submit_result(
            result,
            out_point,
            effective_proof,
            chain_lock_timeout,
        )
        .await
        .map(Some)
    }
}

impl PlatformWallet {
    /// Fund the shielded pool from a Core L1 asset lock, with the
    /// asset-lock proof signed by an external
    /// `key_wallet::signer::Signer` (atomic derive + sign + zeroise
    /// inside the signer's trust boundary).
    ///
    /// # Arguments
    ///
    /// * `funding` — How to source the asset lock. `FromWalletBalance`
    ///   builds a fresh asset lock from Core UTXOs; `FromExistingAssetLock`
    ///   resumes from a tracked outpoint (after relaunch or a stuck
    ///   broadcast).
    /// * `recipients` — Recipient list, shape
    ///   `Vec<(OrchardAddress, Option<Credits>)>` mirroring the
    ///   platform-address Type 14 API. Today the pre-flight enforces
    ///   exactly one recipient with `None` credits — that recipient
    ///   receives the lock value minus the flat `pool_fee`
    ///   (`compute_minimum_shielded_fee(2) + asset_lock_base_cost`).
    ///
    ///   When DPP grows multi-output Orchard bundles for Type 18,
    ///   `Some(_)` values will be honored (explicit credit amounts
    ///   pass through; the single `None` bucket — if any — receives
    ///   the residual). Keeping the multi-shape signature now means
    ///   no caller migration is needed at that point.
    ///
    ///   Unlike Type 14, Type 18 has no protocol-side
    ///   `AddressFundsFeeStrategy` — the Orchard `value_balance`
    ///   (= recipient credits) is baked into the Halo 2 proof at
    ///   build time. The wallet handles the math here so callers
    ///   don't have to know about protocol-level fee constants.
    /// * `asset_lock_signer` — External signer for the outer ECDSA
    ///   signature on the state transition. The raw key never crosses
    ///   the FFI boundary.
    /// * `prover` — Orchard prover (holds the Halo 2 proving key).
    ///   `Copy + 'static` because the proof runs on tokio's blocking pool
    ///   while the InstantSend lock is awaited. Pass `&CachedOrchardProver`.
    /// * `surplus_output` — Optional platform address that receives the
    ///   asset-lock surplus (`lock_value − shield_amount − pool_fee`).
    ///
    ///   In this orchestrated single-recipient "remainder" flow the
    ///   surplus is structurally **zero**: `shield_amount` is derived as
    ///   `lock_value − pool_fee` (see Step 3), so the consensus surplus
    ///   `lock_value − shield_amount − pool_fee == 0`. With a zero
    ///   surplus, `None` is always consensus-valid (`0 ≤
    ///   shielded_implicit_fee_cap`) and any `surplus_output` the caller
    ///   supplies simply receives 0 credits.
    ///
    ///   It is threaded through to the DPP builder for API completeness
    ///   and forward-compatibility (multi-output / explicit-amount
    ///   bundles, where a real surplus can arise). Because `shield_amount`
    ///   is re-derived deterministically from the on-chain lock value and
    ///   the versioned fee constants, a fresh build and any subsequent
    ///   resume commit to the same `shield_amount` (hence the same zero
    ///   surplus) regardless of the resume call's `surplus_output` — so
    ///   the surplus destination cannot desync the in-flight operation
    ///   even though each attempt re-signs the bundle with fresh randomness.
    ///
    ///   It must be an address Platform may credit: of a type the network's
    ///   protocol version has (a post-quantum one from 16), and accepted by
    ///   dpp's `validate_credited_address_types` (from protocol version 16
    ///   not a P2PKH or a P2SH address). Another is refused before any
    ///   funding is resolved, with the consensus error Platform gives, as
    ///   [`PlatformWalletError::Sdk`], classed as the batch refusal below
    ///   is. The rule is asked at the SDK's version, and, when the call may
    ///   put a Core lock on the network (a fresh lock, or a resume of one
    ///   still `Built` or `Broadcast`) and the network's version can decide
    ///   the answer (any address of a type this build has: a P2PKH or P2SH
    ///   address is refused from 16, a post-quantum one exists only from
    ///   16), both are asked at the version a verified answer obtained for
    ///   this call shows the network runs, whatever the SDK's own version,
    ///   at the cost of one proved query. When that query fails the request
    ///   is refused as well, with the SDK's error as
    ///   [`PlatformWalletError::Sdk`], classed the same way.
    /// * `settings` — Optional `PutSettings`; `user_fee_increase` is
    ///   bumped by the CL-height retry wrapper on consensus 10506.
    /// * `cl_wait` — ChainLock-fallback wait policy (`Option<Duration>`).
    ///   User-facing funding passes `None` to wait for the ChainLock
    ///   **indefinitely** (a broadcast lock is pending, never failed). The
    ///   shielded seed pool passes `Some(CL_FALLBACK_TIMEOUT)` so a
    ///   `FinalityTimeout` surfaces as its unconfirmed-ancestor pacing
    ///   signal (see `seed_pool.rs`).
    /// * `on_asset_lock_built` — Receives the outpoint of a newly built
    ///   asset lock before its row is persisted or it is broadcast; see
    ///   [`AssetLockBuiltObserver`]. Not called on resume.
    ///
    /// A batch no proof can carry is refused before anything is funded. On a
    /// fresh lock (wallet balance, account or wallet drain) that refusal is
    /// `NotSent` and arrives wrapped in
    /// [`PlatformWalletError::RefusedBeforeDispatch`]: match the diagnostic on
    /// [`PlatformWalletError::dispatched_source`], and read delivery and retry
    /// from the outer error. On a resumed lock it keeps its own class and is
    /// never `NotSent`, since an earlier attempt may have sent or used the
    /// lock.
    #[cfg(feature = "shielded")]
    #[allow(clippy::too_many_arguments)]
    pub async fn shielded_fund_from_asset_lock<AS, P>(
        &self,
        funding: AssetLockFunding,
        recipients: Vec<(OrchardAddress, Option<Credits>)>,
        asset_lock_signer: &AS,
        prover: P,
        surplus_output: Option<PlatformAddress>,
        dummy_outputs: usize,
        settings: Option<PutSettings>,
        cl_wait: Option<Duration>,
        on_asset_lock_built: Option<&AssetLockBuiltObserver<'_>>,
    ) -> Result<(), PlatformWalletError>
    where
        AS: ::key_wallet::signer::ExtendedPubKeySigner + Send + Sync,
        P: OrchardProver + Copy + Send + 'static,
    {
        // The context is retained by the FFI caller across panic unwinding.
        // Register under the same guard as every shield-class operation, so a
        // reused UUID never races a fresh build or a generic resume.
        let operation = match &funding {
            AssetLockFunding::DrainWalletBalance { operation, .. } => Some(operation.clone()),
            _ => None,
        };
        let _operation_registration = operation
            .as_ref()
            .map(|operation| self.register_wallet_drain_operation(operation.clone()));
        let _shield_guard = self.shield_guard.lock().await;
        // The removal marks the wallet detached under `shield_guard`, held to
        // the funding's end: a removed wallet resumes no drain into a
        // replacement's asset-lock rows and funds nothing. Refused before the
        // outcome bookkeeping below, so a retry's unchecked outcome stays
        // unknown rather than not sent.
        self.ensure_shielded_attached()?;
        let funding = if let Some(operation) = &operation {
            match self.asset_locks.begin_wallet_drain(operation).await? {
                Some(out_point) => AssetLockFunding::FromExistingAssetLock {
                    out_point,
                    consume_invitation_voucher: false,
                },
                None => funding,
            }
        } else {
            funding
        };
        let result = self
            .shielded_fund_from_asset_lock_inner(
                funding,
                recipients,
                asset_lock_signer,
                prover,
                surplus_output,
                dummy_outputs,
                settings,
                cl_wait,
                on_asset_lock_built,
            )
            .await;
        if let Some(operation) = operation {
            let snapshot = operation.snapshot();
            match result {
                Ok(()) => {
                    operation.set(AssetLockOperationState::Completed, snapshot.out_point);
                    Ok(())
                }
                Err(error) if snapshot.out_point.is_none() => {
                    // Every possibly durable or dispatched lock records its
                    // outpoint first. A returned pre-build error proves no send,
                    // so the error says `NotSent` too, as the operation does.
                    operation.set(AssetLockOperationState::NotSent, None);
                    Err(error.before_dispatch())
                }
                // The operation stays Pending on its lock, so its error is
                // never `NotSent`: the lock is named as held only for a
                // refusal that proves nothing reached Platform while it is
                // resumable, `MaybeSent` otherwise.
                Err(error) => Err(self
                    .asset_locks
                    .funded_lock_error(error, snapshot.out_point)
                    .await),
            }
        } else {
            result
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn shielded_fund_from_asset_lock_inner<AS, P>(
        &self,
        funding: AssetLockFunding,
        recipients: Vec<(OrchardAddress, Option<Credits>)>,
        asset_lock_signer: &AS,
        prover: P,
        surplus_output: Option<PlatformAddress>,
        dummy_outputs: usize,
        settings: Option<PutSettings>,
        cl_wait: Option<Duration>,
        on_asset_lock_built: Option<&AssetLockBuiltObserver<'_>>,
    ) -> Result<(), PlatformWalletError>
    where
        AS: ::key_wallet::signer::ExtendedPubKeySigner + Send + Sync,
        P: OrchardProver + Copy + Send + 'static,
    {
        // On-wire Orchard action count = max(1 real + dummy_outputs, 2). Consensus
        // prices the flat shielded fee from this count, so the wallet's fee
        // reservation below is derived from the SAME value (any mismatch is rejected).
        let num_actions = shield_from_asset_lock_num_actions(dummy_outputs);
        // A batch no proof can carry is refused first: on every funding path (wallet balance,
        // account or wallet drain, resume) nothing is funded, reserved or awaited for it.
        // For a fresh lock that proves nothing was sent; a resumed lock may have been used
        // by an earlier attempt, so its refusal keeps the conservative class.
        ensure_shield_batch_fits(num_actions, self.sdk.version())
            .map_err(|error| funding.refused_before_funding(error))?;
        // Step 1: pre-flight. Failing fast here avoids broadcasting
        // an unfundable asset-lock tx (or paying for an Orchard proof
        // build, ~30s, only to reject downstream).
        validate_shielded_recipients(&recipients)
            .map_err(|error| funding.refused_before_funding(error))?;
        // Nothing is broadcast without a shielded store to receive the
        // funding, or while a Clear's host wipe is pending, which refuses the
        // activity write a funding ends with. Not held: the broadcast and
        // ChainLock wait below must not hold a Clear back. Its epoch fences
        // that write against a Clear completing in between. Checked before
        // the network probe below, so an offline resume still learns that a
        // Clear must be retried and which lock it holds. A resume of a
        // tracked lock refused here is classed as a refusal after its lock
        // existed (`funded_lock_error`): the refusal proves only that this
        // call submitted nothing, not that the lock's earlier payment never
        // landed. A resumable lock is named as held, any other is `MaybeSent`.
        let admitted = async {
            let coordinator = self.shielded_coordinator().await?;
            let admission = coordinator.admit().await?;
            let registered = coordinator.is_wallet_registered(self.wallet_id()).await;
            Ok::<_, PlatformWalletError>((admission.epoch(), registered))
        }
        .await;
        let (funding_epoch, registered) = match (admitted, &funding) {
            (Ok(admitted), _) => admitted,
            (Err(error), AssetLockFunding::FromExistingAssetLock { out_point, .. })
                if self
                    .asset_locks
                    .tracked_resume_metadata(out_point)
                    .await
                    .is_some() =>
            {
                return Err(self
                    .asset_locks
                    .funded_lock_error(error, Some(*out_point))
                    .await);
            }
            (Err(error), _) => return Err(error),
        };
        // A surplus output Platform may not credit at the network's version is refused like an
        // oversized batch (of a type that version lacks, such as a post-quantum one before 16,
        // or one dpp's rule refuses, from 16 a P2PKH or a P2SH address), with the same class:
        // Platform's own checks run only after the asset lock is broadcast. Asked at the SDK's
        // version and, when this call may put a Core lock on the network (a fresh lock, or a
        // resume of one still `Built` or `Broadcast`) and the network's version can decide the
        // answer, at the version a verified answer obtained now shows. Before the fee below is
        // priced, which an unpinned SDK then prices at the version it learned.
        self.asset_locks
            .refuse_uncreditable_addresses_before_funding(
                &funding,
                StateTransitionType::ShieldFromAssetLock,
                surplus_output.as_ref(),
            )
            .await?;
        // `pool_fee = compute_minimum_shielded_fee(num_actions) + asset_lock_base_cost` — the
        // SAME flat fee consensus charges (`transform_into_action` Step 3b).
        // The initial protocol-version snapshot sizes a fresh lock and prices
        // the speculative proof. After the lock resolves, the version is
        // checked again and any ratchet refreshes the fee and proof before
        // submission.
        let mut platform_version = self.sdk.version();
        let mut pool_fee_credits =
            Self::shield_from_asset_lock_pool_fee(num_actions, platform_version)?;
        let (requested_recipient, _) = *recipients.first().expect("preflight enforces len() == 1");

        // A resume pays the recipient its lock was built for. The row recorded
        // it before dispatch (`TrackedAssetLock::shielded_recipient`), so a
        // host that lost its own marker between the Core broadcast and the
        // Type 18 submit cannot redirect the funds by passing another address.
        // Decided before any funding resolution: a refused resume touches no
        // reservation, waits for no proof and reaches no transport. A row
        // tracked before recipients were recorded carries none and accepts
        // the caller's, as before.
        let recipient = match &funding {
            AssetLockFunding::FromExistingAssetLock { out_point, .. } => {
                // Status and recipient from one snapshot: a consumed row is
                // refused as consumed, and a mismatch names the lock as held
                // only while the status says a resume can take it on.
                let status = self
                    .asset_locks
                    .tracked_resume_metadata(out_point)
                    .await
                    .map(|(_, _, status, recipient)| (status, recipient));
                match status {
                    Some((status, recorded)) => {
                        resume_recipient(*out_point, &status, recorded, requested_recipient)?
                    }
                    None => requested_recipient,
                }
            }
            _ => requested_recipient,
        };

        // Pre-broadcast sizing guard for the `FromWalletBalance` path:
        // refuse to build an L1 asset-lock that can't even cover the
        // protocol min-fee for Type 18. Without this check the lock
        // gets broadcast in Step 2, then Step 3's `checked_sub`
        // underflows and we return an error with the L1 outpoint
        // already on-chain — a Resume on the orphaned lock
        // deterministically hits the same underflow, so the funds
        // can't be recovered through this code path.
        //
        // The Step 3 check (after `resolve_funding_*`) is still the
        // authoritative safety net for the `FromExistingAssetLock`
        // resume path, where the lock is already on-chain and the
        // sizing decision was made by a prior caller. Here we only
        // protect the fresh-build path.
        //
        // Nothing is built yet, so the refusal is `NotSent`: the requested
        // amount is below the smallest whole-duff lock whose value clears the
        // pool fee (the floor the drain paths below use), compared in duffs so
        // no credits conversion can overflow. It is a refusal of the requested
        // amount, not a coin-selection shortfall: no funds were measured.
        if let AssetLockFunding::FromWalletBalance { amount_duffs, .. } = &funding {
            let required = pool_fee_credits / CREDITS_PER_DUFF + 1;
            if *amount_duffs < required {
                return Err(PlatformWalletError::InvalidParameter(format!(
                    "shield amount {amount_duffs} duffs is below the minimum {required} duffs \
                     that covers the ShieldFromAssetLock pool fee"
                )));
            }
        }

        // Drain path: stamp the authoritative lock-value floor into the
        // funding request. The drained value is only knowable from the BUILT
        // payload (a pre-build balance estimate races concurrent
        // reservations and the builder's own selection filters), so the
        // asset-lock pipeline enforces this floor post-build / pre-broadcast
        // and abandons an undersized build with an owner-guarded reservation
        // release — a single-use L1 outpoint that could never clear the
        // Type 18 pool fee is never created. The floor is the smallest
        // whole-duff value STRICTLY above the pool fee, mirroring the
        // `lock_value − pool_fee > 0` consumability requirement in Step 3.
        let funding = match funding {
            AssetLockFunding::DrainAccountBalance {
                account,
                minimum_lock_duffs,
            } => AssetLockFunding::DrainAccountBalance {
                account,
                minimum_lock_duffs: Some(drain_lock_floor(minimum_lock_duffs, pool_fee_credits)),
            },
            AssetLockFunding::DrainWalletBalance {
                account_index,
                operation,
                minimum_lock_duffs,
            } => {
                // Live history recording and the recoverable `sender_ovk`
                // ciphertext need bound viewing keys, and Core funds must not
                // be locked into a pool this wallet cannot see. Refuse before
                // Core funding while shield_guard serializes this operation
                // with key binding and removal.
                if self
                    .shielded_keys
                    .read()
                    .await
                    .as_ref()
                    .is_none_or(|keys| keys.is_empty())
                {
                    return Err(PlatformWalletError::ShieldedBuildError(
                        "wallet drain requires bound shielded viewing keys before Core funding"
                            .into(),
                    ));
                }
                // A Clear drops the registration but not the handle's keys: no
                // sync pass would scan the account the drain pays into. Read
                // under the admission `funding_epoch` comes from.
                if !registered {
                    return Err(PlatformWalletError::ShieldedNotBound);
                }
                platform_version = self.sdk.version();
                pool_fee_credits =
                    Self::shield_from_asset_lock_pool_fee(num_actions, platform_version)?;
                AssetLockFunding::DrainWalletBalance {
                    account_index,
                    operation,
                    minimum_lock_duffs: Some(drain_lock_floor(
                        minimum_lock_duffs,
                        pool_fee_credits,
                    )),
                }
            }
            other => other,
        };

        // Encrypt the output under this wallet's OVK so the shielded sync can
        // recover the funding (recipient, value, memo) from chain data alone.
        // Prefer the bound account whose IVK recognizes the recipient address
        // (the sent-note row then lands under that account); fall back to the
        // lowest bound account, or `None` (unrecoverable out_ciphertext) if
        // the shielded sub-wallet isn't bound. Read before the funding
        // resolves: the bundle may be proved before then.
        let sender_ovk = {
            let guard = self.shielded_keys.read().await;
            guard.as_ref().and_then(|keys| {
                keys.values()
                    .find(|ks| {
                        ks.incoming_viewing_key
                            .diversifier_index(recipient.inner())
                            .is_some()
                    })
                    .or_else(|| keys.values().next())
                    .map(|ks| ks.outgoing_viewing_key.clone())
            })
        };

        // Proves the Orchard bundle on the blocking pool, so the seconds of
        // Halo 2 work never occupy an async worker. Dropping the handle on
        // any exit cancels a proof that is still queued; a running one can't
        // be interrupted, and its result is dropped.
        #[cfg(test)]
        let fail_proof = Arc::clone(&self.fail_shield_from_asset_lock_proof);
        let spawn_proof = |out_point, shield_amount, platform_version: &'static PlatformVersion| {
            let sender_ovk = sender_ovk.clone();
            #[cfg(test)]
            let fail_proof = Arc::clone(&fail_proof);
            AbortOnDropHandle::new(tokio::task::spawn_blocking(move || {
                #[cfg(test)]
                if fail_proof.load(std::sync::atomic::Ordering::SeqCst) {
                    return Err(ProtocolError::Generic(
                        "simulated Orchard proving failure".into(),
                    ));
                }
                ProvedShieldFromAssetLockBundle::prove(
                    &recipient,
                    shield_amount,
                    out_point,
                    &prover,
                    [0u8; 36],
                    sender_ovk,
                    dummy_outputs,
                    platform_version,
                )
            }))
        };

        // Step 2: resolve funding. `AssetLockShieldedAddressTopUp`
        // selects the BIP44 funding family dedicated to shielded
        // top-ups (`accounts.asset_lock_shielded_address_topup` —
        // distinct from the platform-address bucket Type 14 uses);
        // see `wallet/asset_lock/build.rs` for the source-account
        // selection, `sync/recovery.rs` for resume-time key re-
        // derivation, and `manager/accessors.rs` for the
        // persistence/UI tag (`fundingTypeRaw == 5`).
        // `destination_index = 0` is unused for this funding type.
        //
        // The bundle commits to the locked outpoint and the shield amount
        // but not to the lock's proof (see `ProvedShieldFromAssetLockBundle`),
        // and both are known once the lock is committed to this call. So the
        // proof starts before dispatch awaits network acceptance (which may
        // itself arrive with InstantSend), and overlaps both waits.
        // Its amount is read from the tracked row, as the lock proof does
        // not exist yet; Step 3 uses the proof only if it was made for the
        // resolved outpoint and amount. A proof nobody uses is detached: it
        // cannot be interrupted, and its result is dropped when it finishes.
        let (out_point_tx, out_point_rx) = tokio::sync::oneshot::channel();
        let speculate = async {
            let out_point = out_point_rx.await.ok()?;
            let value_duffs = tracked_lock_value_duffs(self, &out_point).await.ok()?;
            let value_credits = value_duffs.checked_mul(CREDITS_PER_DUFF)?;
            let shield_amount = shield_amount_after_fee(value_credits, pool_fee_credits).ok()?;
            Some((
                out_point,
                shield_amount,
                spawn_proof(out_point, shield_amount, platform_version),
            ))
        };
        // Only a lock this call builds is known never to have been submitted
        // to Platform; a resumed one (a drain retried under its operation id
        // arrives here as a resume too) may have been by an earlier call.
        let fresh_lock = !matches!(funding, AssetLockFunding::FromExistingAssetLock { .. });
        let resolve = self.asset_locks.resolve_funding_observing_out_point(
            funding,
            AssetLockFundingType::AssetLockShieldedAddressTopUp,
            /* destination_index */ 0,
            Some(recipient.to_raw_bytes()),
            asset_lock_signer,
            on_asset_lock_built,
            move |out_point| {
                let _ = out_point_tx.send(out_point);
            },
        );
        // Resolution never waits on speculation: whatever has not started
        // proving by the time the lock resolves is dropped.
        let (resolution, speculative) = resolve_while_speculating(resolve, speculate).await;
        let ResolvedFunding {
            proof,
            path,
            tracked_out_point,
        } = match resolution? {
            FundingResolution::Resolved(rf) => rf,
            FundingResolution::IsTimeout { out_point } => {
                tracing::warn!(
                    "IS-lock did not propagate within 300s for shielded fund-from-asset-lock \
                     (tx {}), falling back to ChainLock proof",
                    out_point.txid
                );
                // Persists the rebuilt proof before resuming, so a later
                // resume of this lock does not fall back into the
                // proof wait that just timed out.
                let (chain_proof, path) = self
                    .asset_locks
                    .resolve_chain_proof_after_is_timeout(&out_point, cl_wait)
                    .await?;
                ResolvedFunding {
                    proof: chain_proof,
                    path,
                    tracked_out_point: Some(out_point),
                }
            }
        };

        // Steps 3–4 run with the Core lock in hand (broadcast by the
        // resolution, or resumed), so every failure until Platform accepts
        // goes through the funded-lock seam: never `NotSent`. That covers the
        // sizing checks below too, which refuse after the lock exists; a lock
        // too small for the fee is `MaybeSent` and names no lock, as a resume
        // of the same outpoint would refuse again.
        //
        // Boxed: the proved bundle, its retry closure and the submit together
        // make a future too large to keep on a caller's stack.
        let funded = self
            .asset_locks
            .with_funded_lock(tracked_out_point, Box::pin(async {
                // Step 3: derive `shield_amount` from the asset-lock value.
                //
                // Unlike Type 14 (where Platform deducts the fee inside the
                // transition via `AddressFundsFeeStrategy`), Type 18 bakes
                // the Orchard `value_balance` into the Halo 2 proof at build
                // time — someone *has* to know the precise number before
                // signing. The wallet is the right place: it already has the
                // lock value (from the IS proof's TxOut, or from the asset-
                // lock manager's tracked row for CL-only paths) and the
                // protocol min-fee constant (from `PlatformVersion`). Deriving
                // `shield_amount = lock_value − pool_fee` reserves room for the
                // fee and pins the consensus surplus to exactly zero.
                //
                // Single-recipient + `None` semantics today: the recipient
                // receives `lock_value - pool_fee`. Future multi-recipient
                // would honor `Some(_)` values explicitly and route the
                // residual to the (sole) `None` bucket; the preflight will
                // change in lockstep with the DPP-side multi-output bundle
                // builder.
                //
                // The batch, and with it the fee and the recipient's payout, is the one the
                // caller asked for, whichever proof carries it: a resume of this lock that
                // starts from a saved ChainLock proof pays what an uninterrupted call pays. An
                // InstantSend proof of a funding transaction with many inputs can leave no room
                // for the batch; it then gives way to the lock's ChainLock proof before anything
                // is built, through the same persisted upgrade the submit's IS→ChainLock fallback
                // uses. The value is read from the proof the funding resolved with, before any
                // upgrade.
                let asset_lock_value_credits =
                    lookup_asset_lock_value_credits(self, &proof, tracked_out_point.as_ref()).await?;

                // The SDK can learn a newer protocol version while the lock's
                // InstantSend / ChainLock proof is resolving. The lock is already on
                // chain by this point, so do not strand it by rejecting a bundle
                // priced under the earlier snapshot: refresh the fee schedule before
                // deriving the shield amount. A new fee changes the amount, so the
                // reuse guard below re-proves; a new binding is caught by the first
                // attempt, which re-proves a bundle no longer bound to the lock.
                let current_platform_version = self.sdk.version();
                let version_changed =
                    current_platform_version.protocol_version != platform_version.protocol_version;
                if version_changed {
                    platform_version = current_platform_version;
                    pool_fee_credits =
                        Self::shield_from_asset_lock_pool_fee(num_actions, platform_version)?;
                }
                let proof = if instant_proof_cannot_carry_batch(dummy_outputs, &proof, platform_version)
                {
                    tracing::warn!(
                        "IS-lock proof leaves no room for {} actions in shielded \
                         fund-from-asset-lock (tx {}); using the ChainLock proof",
                        num_actions,
                        out_point_from_proof(&proof).txid
                    );
                    self.asset_locks
                        .upgrade_to_persisted_chain_lock_proof(&out_point_from_proof(&proof), cl_wait)
                        .await?
                } else {
                    proof
                };
                let shield_amount = shield_amount_after_fee(asset_lock_value_credits, pool_fee_credits)?;

                // Surplus is structurally zero in this remainder flow (`shield_amount == lock_value −
                // pool_fee`), so `None` is always consensus-valid. Defensively assert the cap invariant
                // and surface a clear error rather than building a transition consensus would reject —
                // this guards future code paths that might leave a non-zero residual.
                let surplus = asset_lock_value_credits
                    .checked_sub(shield_amount)
                    .and_then(|v| v.checked_sub(pool_fee_credits))
                    .unwrap_or(0);
                if surplus_output.is_none() {
                    let implicit_fee_cap = platform_version
                        .drive_abci
                        .validation_and_processing
                        .event_constants
                        .shielded_implicit_fee_cap;
                    if surplus > implicit_fee_cap {
                        return Err(PlatformWalletError::ShieldedBuildError(format!(
                            "ShieldFromAssetLock surplus ({surplus} credits) exceeds the implicit fee cap \
                             ({implicit_fee_cap} credits) and no surplus_output address was supplied — \
                             consensus would reject this transition; pass a surplus_output to receive the \
                             remainder"
                        )));
                    }
                }

                // Step 4: submit. Two Platform-side fallback layers — matching
                // the address-funding sibling: CL-height-too-low retries bump
                // `user_fee_increase` (bypasses Tenderdash's invalid-tx hash
                // cache) and an unusable IS proof (rejected, or too large)
                // triggers an IS→CL upgrade on the same outpoint.
                //
                // Every attempt — the first, each CL-height retry, the IS→CL
                // fallback — re-signs the one proved bundle: none of them changes
                // the outpoint or the amount the proof commits to.
                //
                // Subtle: `ShieldFromAssetLockTransition::set_user_fee_increase`
                // is a no-op, so the wrapper's bump cannot diversify the ST hash
                // here the way it does for address-funding. Retries still avoid
                // Tenderdash's invalid-tx cache because every assembly re-signs the
                // bundle with randomized RedPallas signatures. If that signing is
                // ever made deterministic, retries need another diversifier.
                let proof_out_point = out_point_from_proof(&proof);
                let proving = match speculative {
                    // Kept across a protocol-version change: only the fee (already in
                    // `shield_amount`) and the binding (checked per attempt) depend on it.
                    Some((out_point, amount, proving))
                        if out_point == proof_out_point && amount == shield_amount =>
                    {
                        proving
                    }
                    // Made for other inputs: dropping it cancels it if still queued.
                    // `_` would leave it owned by `speculative` until the end of the
                    // function, so move it out and drop it before the replacement.
                    stale => {
                        drop(stale);
                        spawn_proof(proof_out_point, shield_amount, platform_version)
                    }
                };
                let bundle = join_initial_proof(proving, fresh_lock).await?;
                let bundle_state = Arc::new(tokio::sync::Mutex::new(ShieldBundleState {
                    bundle,
                    platform_version,
                    pool_fee_credits,
                    shield_amount,
                }));
                let sdk = self.sdk.clone();
                let recipient_for_retry = recipient;
                let sender_ovk_for_retry = sender_ovk.clone();
                let prover_for_retry = prover;
                let asset_lock_value_for_retry = asset_lock_value_credits;
                let num_actions_for_retry = num_actions;
                let bundle_state_for_submit = Arc::clone(&bundle_state);
                let path_for_retry = path.clone();
                // Serialized actions of the bundle that actually landed — fed to
                // the live activity recorder below. Each attempt re-signs the
                // bundle, so only the landed attempt's actions (signatures
                // included) are the ones on chain; `build_and_broadcast_shielded`
                // returns them on success, with the proof's verdict on the lock.
                let (submit_result, effective_proof) = self
                    .asset_locks
                    .submit_with_chain_lock_fallback(
                        proof,
                        settings,
                        cl_wait,
                        "shielded fund-from-asset-lock",
                        move |proof, s| {
                            let bundle_state = Arc::clone(&bundle_state_for_submit);
                            let sdk = sdk.clone();
                            let sender_ovk_for_retry = sender_ovk_for_retry.clone();
                            let path = path_for_retry.clone();
                            async move {
                                let mut version_retry = false;
                                loop {
                                    let mut state = bundle_state.lock().await;
                                    let current_platform_version = sdk.version();
                                    let current_pool_fee = Self::shield_from_asset_lock_pool_fee(
                                        num_actions_for_retry,
                                        current_platform_version,
                                    )
                                    .map_err(|e| dash_sdk::Error::Generic(e.to_string()))?;
                                    let still_bound =
                                        state.bundle.is_bound_to(&proof, current_platform_version)?;
                                    if current_pool_fee != state.pool_fee_credits || !still_bound {
                                        let shield_amount = shield_amount_after_fee(
                                            asset_lock_value_for_retry,
                                            current_pool_fee,
                                        )
                                        .map_err(|e| dash_sdk::Error::Generic(e.to_string()))?;
                                        let out_point = out_point_from_proof(&proof);
                                        let sender_ovk = sender_ovk_for_retry.clone();
                                        state.bundle = join_proof(AbortOnDropHandle::new(
                                            tokio::task::spawn_blocking(move || {
                                                ProvedShieldFromAssetLockBundle::prove(
                                                    &recipient_for_retry,
                                                    shield_amount,
                                                    out_point,
                                                    &prover_for_retry,
                                                    [0u8; 36],
                                                    sender_ovk,
                                                    dummy_outputs,
                                                    current_platform_version,
                                                )
                                            }),
                                        ))
                                        .await
                                        .map_err(|e| dash_sdk::Error::Generic(e.to_string()))?;
                                        state.pool_fee_credits = current_pool_fee;
                                        state.shield_amount = shield_amount;
                                    }
                                    state.platform_version = current_platform_version;
                                    let result = build_and_broadcast_shielded(
                                        sdk.clone(),
                                        &state.bundle,
                                        proof.clone(),
                                        path.clone(),
                                        asset_lock_signer,
                                        surplus_output,
                                        s,
                                        state.shield_amount,
                                        state.platform_version,
                                    )
                                    .await;
                                    drop(state);
                                    match result {
                                        // The SDK moved on while this attempt was being
                                        // signed: refresh the bundle and try once more.
                                        Err(ShieldAttemptError::VersionMoved { .. }) if !version_retry => {
                                            version_retry = true;
                                        }
                                        result => return result.map_err(dash_sdk::Error::from),
                                    }
                                }
                            }
                        },
                    )
                    .await?;
                // An attempt re-prices the bundle when the fee schedule moved, so the
                // fee the landed attempt paid can differ from Step 3's.
                let submitted_pool_fee_credits = bundle_state.lock().await.pool_fee_credits;
                // Release the proved bundle's signing secrets
                // (`ProvedShieldFromAssetLockBundle`) before the reconciliation
                // awaits below.
                drop(bundle_state);

                // Platform's verdict settles the lock. For a wallet drain, an
                // exact-outpoint "already consumed" rejection means an earlier attempt
                // for the same lock landed: the drain completes with no landed bundle
                // to record (the scan surfaces the note).
                let drain_operation_id = self
                    .asset_locks
                    .tracked_operation_id(&proof_out_point)
                    .await;
                let Some(landed) = self
                    .asset_locks
                    .settle_asset_lock_submit_result(
                        submit_result,
                        &proof_out_point,
                        &effective_proof,
                        cl_wait,
                        drain_operation_id,
                    )
                    .await?
                else {
                    tracing::info!(
                        outpoint = %proof_out_point,
                        "wallet drain completed: Platform reports its asset lock already consumed by an earlier attempt"
                    );
                    return Ok(None);
                };

                // A drain completes only when the verified proof attests the lock
                // was consumed in full. Checked before any history is written: a
                // drain left pending must not carry a Confirmed row for a bundle a
                // later resume may replace. The next resume completes it from
                // Platform's verdict.
                if drain_operation_id.is_some() && !landed.fully_consumed {
                    tracing::warn!(
                        outpoint = %proof_out_point,
                        "wallet drain left pending: the landed shield's proof does not attest \
                         full consumption of its asset lock"
                    );
                    return Err(PlatformWalletError::TransactionBroadcastUnconfirmed(
                        "drain shield landed but its proof does not attest full consumption of \
                         the asset lock; the operation stays pending"
                            .into(),
                    ));
                }

                Ok(Some(FundedShield {
                    landed,
                    drain_operation_id,
                    proof_out_point,
                    asset_lock_value_credits,
                    pool_fee_credits: submitted_pool_fee_credits,
                }))
            }))
            .await?;
        let Some(FundedShield {
            landed,
            drain_operation_id,
            proof_out_point,
            asset_lock_value_credits,
            pool_fee_credits: submitted_pool_fee_credits,
        }) = funded
        else {
            return Ok(());
        };

        // Record a live `ShieldFromAssetLock` activity entry over the
        // landed bundle. One entry per call (= one per seed-pool batch),
        // `direction in`, amount = the real shielded note value (dummy
        // fillers contribute no visible output cmx, so they're excluded
        // by construction). Recorded Confirmed directly — `broadcast_and_
        // _wait` already proved inclusion. Best-effort: a recording miss
        // (no bound keyset, no recoverable output) just omits the row.
        self.record_shield_from_asset_lock_activity(
            &landed.actions,
            landed.shield_amount,
            funding_epoch,
        )
        .await;

        // Step 5: finalize the tracked asset lock. The shielded note itself
        // arrives via the next sync — there's no immediate balance changeset
        // to persist (unlike address-funding, which writes proof-attested
        // balances back into `ManagedPlatformAccount`).
        match (drain_operation_id, tracked_out_point) {
            // A drain writes its durable completion receipt. An error here
            // keeps the operation Pending with its outpoint.
            (Some(operation_id), _) => {
                self.asset_locks
                    .complete_wallet_drain(proof_out_point, operation_id)
                    .await
                    .map_err(|e| e.after_dispatch().without_held_lock())?;
            }
            (None, Some(out_point)) => {
                // Platform DID accept the shield ST — propagating an Err
                // here would misreport the protocol outcome. The lock row
                // stays non-Consumed and surfaces in the Resumable
                // Funding list; a user Resume on it would be
                // deterministically rejected by Platform with "lock
                // already consumed". Log so it's visible.
                if let Err(e) = self.asset_locks.consume_asset_lock(&out_point).await {
                    match &e {
                        PlatformWalletError::WalletNotFound(_) => {
                            tracing::warn!(
                                outpoint = %out_point,
                                error = %e,
                                "consume_asset_lock: wallet handle vanished after successful shielded submit"
                            );
                        }
                        _ => {
                            tracing::error!(
                                outpoint = %out_point,
                                error = %e,
                                "consume_asset_lock failed unexpectedly after successful shielded submit; \
                                 the lock row stays non-Consumed and will surface as Resumable. \
                                 A user Resume on it will be rejected by Platform with 'lock already consumed'."
                            );
                        }
                    }
                }
            }
            (None, None) => {}
        }

        tracing::info!(
            shield_amount = landed.shield_amount,
            asset_lock_value_credits,
            pool_fee_credits = submitted_pool_fee_credits,
            "Shielded fund-from-asset-lock succeeded"
        );

        Ok(())
    }

    /// The flat pool fee for a `ShieldFromAssetLock` (Type 18) state
    /// transition, in credits.
    ///
    /// Mirrors the consensus fee (`transform_into_action` Step 3b):
    ///
    /// ```text
    /// pool_fee = compute_minimum_shielded_fee(num_actions)  [Halo2 proof + per-action]
    ///          + asset_lock_base_cost                        [L1 asset-lock processing]
    /// ```
    ///
    /// `num_actions` is the on-wire Orchard action count of the bundle
    /// (`shield_from_asset_lock_num_actions(dummy_outputs)` — `2` for the
    /// classic single-output bundle, up to `max_shielded_actions_per_transition`
    /// (in dpp) for a pool-seeding batch: the 16 of the consensus cap from
    /// protocol version 16, and the `6` that fit the 20 KiB
    /// `max_state_transition_size` before it).
    /// `asset_lock_base_cost` (`albc`) is the same constant Type 14 (address
    /// funding) uses, read from `dpp.state_transitions.identities.asset_locks`
    /// and converted duffs→credits.
    pub(crate) fn shield_from_asset_lock_pool_fee(
        num_actions: usize,
        platform_version: &PlatformVersion,
    ) -> Result<Credits, PlatformWalletError> {
        // No fee is quoted for a batch consensus would reject (the wallet-drain preview).
        ensure_shield_batch_fits(num_actions, platform_version)?;
        let albc_duffs = platform_version
            .dpp
            .state_transitions
            .identities
            .asset_locks
            .required_asset_lock_duff_balance_for_processing_start_for_address_funding;
        let albc = albc_duffs.checked_mul(CREDITS_PER_DUFF).ok_or_else(|| {
            PlatformWalletError::ShieldedBuildError(format!(
                "asset_lock_base_cost constant overflowed credits conversion \
                 ({albc_duffs} duffs * {CREDITS_PER_DUFF} credits/duff > u64::MAX)"
            ))
        })?;
        let shielded_fee =
            compute_minimum_shielded_fee(num_actions, platform_version).map_err(|e| {
                PlatformWalletError::ShieldedBuildError(format!(
                    "failed to compute minimum shielded fee for ShieldFromAssetLock: {e}"
                ))
            })?;
        shielded_fee.checked_add(albc).ok_or_else(|| {
            PlatformWalletError::ShieldedBuildError(format!(
                "ShieldFromAssetLock pool fee overflowed credits conversion \
                 (shielded_fee {shielded_fee} + asset_lock_base_cost {albc} > u64::MAX)"
            ))
        })
    }

    /// Record a confirmed `ShieldFromAssetLock` (Type 18) activity entry
    /// over the landed bundle's `actions`.
    ///
    /// Deliberately records ONLY the landed bundle (no Pending row before
    /// broadcast, no Failed row after): the activity id is keyed to the
    /// bundle's output cmxs, and a call that fails leaves its lock to a
    /// resume that proves a fresh bundle with different cmxs. A
    /// pre-broadcast Pending row would then orphan (unconfirmable
    /// forever, its cmxs never on-chain). In-flight and failed Type 18s are
    /// surfaced through the tracked asset-lock lifecycle instead
    /// (Built/Broadcast/Locked/Consumed + the resumable-funding UI),
    /// which tracks the L1 lock — the artifact that actually carries the
    /// recoverable value on failure.
    ///
    /// Best-effort and non-fatal: the broadcast already succeeded, so a
    /// recording miss (no bound shielded keyset, or no wallet-visible
    /// output cmx in the bundle) must not turn the funding into a
    /// failure — it just omits the activity row (a later scan still
    /// surfaces the note via OVK recovery). Finds the keyset whose IVK
    /// recognizes the funded note's recipient (the row then lands under
    /// that account), falling back to the lowest bound account — mirrors
    /// the `sender_ovk` selection above.
    ///
    /// `funding_epoch` is the Clear epoch the funding was admitted under
    /// before its broadcast. A Clear completing since then dropped the state
    /// this entry belongs to, so the entry is not written.
    #[cfg(feature = "shielded")]
    pub(super) async fn record_shield_from_asset_lock_activity(
        &self,
        actions: &[dpp::shielded::SerializedAction],
        shield_amount: Credits,
        funding_epoch: u64,
    ) {
        let (account, pending) = {
            let guard = self.shielded_keys.read().await;
            let Some(keys_map) = guard.as_ref() else {
                return;
            };
            // Prefer the account whose keyset actually recognizes a visible
            // output in the landed bundle (the funded note decrypts under its
            // IVK / recovers under its OVK) — the row must land under THAT
            // account or the recorder builds with the wrong keys, recovers no
            // cmx, and silently drops the entry; it would also break the
            // shared-id natural key against the eventual scan-derived row.
            // Fall back to the lowest bound account only when nothing
            // matches (a shield to a fully external recipient).
            let matched = keys_map
                .iter()
                .find(|(_, ks)| !visible_output_cmxs(actions, ks).is_empty());
            let Some((&account, keyset)) = matched.or_else(|| keys_map.iter().next()) else {
                return;
            };

            let Some(pending) = build_pending_entry(
                keyset,
                LiveEntryParams {
                    kind: ShieldedActivityKind::ShieldFromAssetLock,
                    direction: ShieldedDirection::In,
                    amount: shield_amount,
                    // The flat pool fee is charged on the L1 side (asset-lock
                    // value − shield_amount); the note value is exactly
                    // `shield_amount`, so no shielded-pool fee is derivable
                    // from the bundle here.
                    fee: None,
                    counterparty: None,
                    memo: None,
                    actions,
                    spent_notes: &[],
                },
            ) else {
                return;
            };
            (account, pending)
        };

        self.record_funding_activity_since(funding_epoch, account, pending)
            .await;
    }

    /// Write a funding's confirmed activity `pending` under `account`, unless
    /// a Clear has completed since the funding was admitted under
    /// `funding_epoch`. The only shielded write of a funding, admitted on its
    /// own: the asset lock's broadcast and ChainLock wait before it, which can
    /// take indefinitely long, write no shielded state and hold no Clear back.
    /// `shield_guard` is held here, which the lock order allows: it comes
    /// before admission everywhere. Nothing is written for a wallet removed
    /// since.
    #[cfg(feature = "shielded")]
    pub(super) async fn record_funding_activity_since(
        &self,
        funding_epoch: u64,
        account: u32,
        pending: ShieldedActivityEntry,
    ) {
        let Ok(coordinator) = self.shielded_coordinator().await else {
            return;
        };
        let _admission = match coordinator.admit_since(funding_epoch).await {
            Ok(Some(admission)) => admission,
            Ok(None) => {
                tracing::warn!(
                    "shield-from-asset-lock activity not recorded: a shielded Clear completed \
                     after the funding was broadcast; the next sync rediscovers the note"
                );
                return;
            }
            Err(error) => {
                tracing::warn!(%error, "shield-from-asset-lock activity not recorded");
                return;
            }
        };
        // Under `shield_guard` and the admission, as the removal sets it: a
        // wallet removed while the funding waited keeps no activity row.
        if let Err(error) = self.ensure_shielded_attached() {
            tracing::warn!(%error, "shield-from-asset-lock activity not recorded");
            return;
        }
        let confirmed = with_status(&pending, ShieldedActivityStatus::Confirmed, None);
        let id = SubwalletId::new(self.wallet_id(), account);
        queue_shielded_activity(
            coordinator.store(),
            Some(self.persister()),
            self.wallet_id(),
            id,
            confirmed,
        )
        .await;
    }
}

/// Look up the asset-lock value in credits.
///
/// Preference order:
/// 1. If the proof is `Instant`, read directly from
///    `InstantAssetLockProof::output().value` — no manager lookup
///    needed.
/// 2. Otherwise (the IS-timeout-fallback path produced a CL proof
///    that doesn't carry the tx output), look up the tracked
///    asset-lock row by outpoint.
async fn lookup_asset_lock_value_credits(
    wallet: &PlatformWallet,
    proof: &AssetLockProof,
    tracked_out_point: Option<&dashcore::OutPoint>,
) -> Result<Credits, PlatformWalletError> {
    let duffs = match proof {
        AssetLockProof::Instant(is) => {
            let out = is.output().ok_or_else(|| {
                PlatformWalletError::AddressSync(
                    "InstantAssetLockProof has no output at the indicated index".to_string(),
                )
            })?;
            out.value
        }
        AssetLockProof::Chain(_) => {
            let op = tracked_out_point.ok_or_else(|| {
                PlatformWalletError::AddressSync(
                    "ChainAssetLockProof but no tracked outpoint to look up value".to_string(),
                )
            })?;
            tracked_lock_value_duffs(wallet, op).await?
        }
    };
    duffs.checked_mul(CREDITS_PER_DUFF).ok_or_else(|| {
        PlatformWalletError::ShieldedBuildError(format!(
            "asset lock value ({duffs} duffs * {CREDITS_PER_DUFF} credits/duff > u64::MAX)"
        ))
    })
}

/// The value, in duffs, of the tracked asset lock at `out_point`.
async fn tracked_lock_value_duffs(
    wallet: &PlatformWallet,
    out_point: &dashcore::OutPoint,
) -> Result<u64, PlatformWalletError> {
    wallet
        .asset_locks
        .tracked_lock_amount(out_point)
        .await
        .ok_or_else(|| {
            PlatformWalletError::AddressSync(format!(
                "tracked asset lock {} not found in manager",
                out_point
            ))
        })
}

/// Runs `resolve` to completion while polling `speculate` alongside it, and
/// returns the resolution with whatever speculation produced by then.
///
/// Both futures are owned here, so an unfinished `speculate` is dropped on
/// return rather than kept alive for the rest of the caller. A speculation
/// parked on a lock must not outlive resolution: a lock can hand it a permit
/// it never polls to release, starving later writers.
async fn resolve_while_speculating<R, S>(
    resolve: impl Future<Output = R>,
    speculate: impl Future<Output = Option<S>>,
) -> (R, Option<S>) {
    tokio::pin!(resolve, speculate);
    let (mut speculative, mut speculating) = (None, true);
    loop {
        tokio::select! {
            biased;
            started = &mut speculate, if speculating => {
                speculating = false;
                speculative = started;
            }
            resolution = &mut resolve => return (resolution, speculative),
        }
    }
}

/// Wait for a bundle proof started with `spawn_blocking`.
async fn join_proof(
    proving: AbortOnDropHandle<Result<ProvedShieldFromAssetLockBundle, ProtocolError>>,
) -> Result<ProvedShieldFromAssetLockBundle, PlatformWalletError> {
    match proving.await {
        Ok(proved) => proved.map_err(|e| PlatformWalletError::Sdk(e.into())),
        // Re-raise a proving panic exactly as if it had run inline.
        Err(e) if e.is_panic() => std::panic::resume_unwind(e.into_panic()),
        Err(_) => Err(PlatformWalletError::ShieldedBuildError(
            "Orchard proof generation was cancelled".to_string(),
        )),
    }
}

/// Wait for the bundle proof that precedes this call's first submit.
/// Proving is local and signs or sends nothing. For a lock this call built
/// (`fresh_lock`), nothing has ever been submitted for it, so the failure is
/// a refusal before dispatch: the funded-lock seam then names the lock as
/// held while it is resumable. A resumed lock may already have been
/// submitted by an earlier call whose outcome was never confirmed, so its
/// failure keeps `MaybeSent`. A re-proof inside the submit closure never
/// uses this, as an earlier attempt of this call may have been dispatched.
async fn join_initial_proof(
    proving: AbortOnDropHandle<Result<ProvedShieldFromAssetLockBundle, ProtocolError>>,
    fresh_lock: bool,
) -> Result<ProvedShieldFromAssetLockBundle, PlatformWalletError> {
    join_proof(proving).await.map_err(|error| {
        if fresh_lock {
            error.before_dispatch()
        } else {
            error
        }
    })
}

/// What a landed Type 18 submit returns to the orchestrator.
struct LandedShield {
    /// The **landed** bundle's serialized Orchard actions, so the
    /// orchestrator can record a live `ShieldFromAssetLock` activity entry
    /// over the exact bundle that committed.
    actions: Vec<dpp::shielded::SerializedAction>,
    /// The fee-adjusted amount committed by the landed bundle.
    shield_amount: Credits,
    /// Whether the verified proof result attests the asset lock was
    /// consumed in full (see [`proof_attests_full_consumption`]).
    fully_consumed: bool,
}

struct ShieldBundleState {
    bundle: ProvedShieldFromAssetLockBundle,
    platform_version: &'static PlatformVersion,
    pool_fee_credits: Credits,
    shield_amount: Credits,
}

/// Why one Type 18 submission attempt did not land.
enum ShieldAttemptError {
    /// The SDK moved off the protocol version the bundle was priced under
    /// while the attempt was being signed. Nothing was broadcast.
    VersionMoved { priced: u32, current: u32 },
    /// Assembly or broadcast failed.
    Sdk(dash_sdk::Error),
}

impl From<dash_sdk::Error> for ShieldAttemptError {
    fn from(error: dash_sdk::Error) -> Self {
        Self::Sdk(error)
    }
}

impl From<ProtocolError> for ShieldAttemptError {
    fn from(error: ProtocolError) -> Self {
        Self::Sdk(error.into())
    }
}

impl From<ShieldAttemptError> for dash_sdk::Error {
    fn from(error: ShieldAttemptError) -> Self {
        match error {
            ShieldAttemptError::VersionMoved { priced, current } => {
                dash_sdk::Error::Generic(format!(
                    "protocol version moved from {priced} to {current} since the shield bundle \
                     was priced; resume the asset lock to re-prove it"
                ))
            }
            ShieldAttemptError::Sdk(error) => error,
        }
    }
}

/// Whether a landed Type 18's verified proof result attests that its asset
/// lock was consumed **in full**.
///
/// Drive consumes a `ShieldFromAssetLock` lock in full, and the verifier
/// returns the lock's stored state at the committed block, so a drain
/// expects `FullyConsumed`. A `PartiallyConsumed` (or unexpected) result
/// must not write a drain's terminal completion: the operation stays
/// pending with its outpoint instead.
fn proof_attests_full_consumption(result: &StateTransitionProofResult) -> bool {
    matches!(
        result,
        StateTransitionProofResult::VerifiedAssetLockConsumed(StoredAssetLockInfo::FullyConsumed)
            | StateTransitionProofResult::VerifiedAssetLockConsumedWithAddressInfos(
                StoredAssetLockInfo::FullyConsumed,
                _
            )
    )
}

/// Build the Type 18 transition and broadcast-and-wait.
///
/// Extracted so `submit_with_cl_height_retry`'s closure stays compact
/// and the IS→CL fallback path can re-call it with the upgraded proof.
/// Each call re-signs the proved `bundle` around `proof`, and refuses to
/// submit once the SDK has moved off the `platform_version` the bundle's
/// amount was priced under: consensus would charge another fee, and a lower
/// one would donate the difference to the pools. That refusal is
/// [`ShieldAttemptError::VersionMoved`], so the caller can refresh the bundle
/// and try again; the lock stays resumable either way.
///
/// On success returns the landed bundle's actions together with what the
/// verified proof result attests about the asset lock's consumption.
#[allow(clippy::too_many_arguments)]
async fn build_and_broadcast_shielded<AS>(
    sdk: std::sync::Arc<dash_sdk::Sdk>,
    bundle: &ProvedShieldFromAssetLockBundle,
    proof: AssetLockProof,
    path: ::key_wallet::bip32::DerivationPath,
    asset_lock_signer: &AS,
    surplus_output: Option<PlatformAddress>,
    settings: Option<PutSettings>,
    shield_amount: Credits,
    platform_version: &PlatformVersion,
) -> Result<LandedShield, ShieldAttemptError>
where
    AS: ::key_wallet::signer::Signer,
{
    use dpp::state_transition::shield_from_asset_lock_transition::accessors::ShieldFromAssetLockTransitionAccessorsV0;
    use dpp::state_transition::StateTransition;

    let st = bundle
        .build_transition_with_signer(
            proof,
            &path,
            asset_lock_signer,
            surplus_output,
            platform_version,
        )
        .await?;

    let actions = match &st {
        StateTransition::ShieldFromAssetLock(transition) => transition.actions().to_vec(),
        _ => Vec::new(),
    };

    // Checked after signing, which an external signer can stretch out, and
    // as close to the broadcast as the SDK allows.
    let current_version = sdk.version().protocol_version;
    if current_version != platform_version.protocol_version {
        return Err(ShieldAttemptError::VersionMoved {
            priced: platform_version.protocol_version,
            current: current_version,
        });
    }

    // Wait for the verified result rather than relay-ACK. Single-use
    // asset-lock proof: a false-positive on a transition Platform
    // later rejects would strand the L1 outpoint with no in-app
    // signal. A shield-from-asset-lock proof authenticates the consumed
    // outpoint (and surplus-address state) at the committed block but
    // cannot bind this exact Orchard request, so the outcome is an
    // affected-state snapshot. Only this wallet can spend the lock, so a
    // consumed outpoint means one of its own attempts landed; a
    // consensus rejection still surfaces as an error on this wait.
    let result = st
        .broadcast_and_wait_for_affected_state::<StateTransitionProofResult>(&sdk, settings)
        .await?;
    Ok(LandedShield {
        actions,
        shield_amount,
        fully_consumed: proof_attests_full_consumption(&result),
    })
}

/// Whether `proof` is an InstantSend proof that leaves no room, under
/// `max_state_transition_size`, for the batch of `dummy_outputs` fillers: it embeds its whole
/// funding transaction, which takes room from the Orchard actions. The batch is never shrunk
/// to fit (that would change the fee, and the payout, with the proof); the lock's ChainLock
/// proof, which names only the outpoint, carries it instead.
fn instant_proof_cannot_carry_batch(
    dummy_outputs: usize,
    proof: &AssetLockProof,
    platform_version: &dpp::version::PlatformVersion,
) -> bool {
    matches!(proof, AssetLockProof::Instant(_))
        && usize::from(max_shield_from_asset_lock_actions(platform_version, proof))
            < shield_from_asset_lock_num_actions(dummy_outputs)
}

/// Returns the lock-value floor of a drain: the smallest whole-duff value above
/// the pool fee, or the caller's minimum when that is higher. A caller passes
/// the lock value it showed the user, so a drain that would deliver less is
/// refused before broadcast.
fn drain_lock_floor(caller_minimum: Option<u64>, pool_fee_credits: u64) -> u64 {
    let pool_floor = pool_fee_credits / CREDITS_PER_DUFF + 1;
    caller_minimum.map_or(pool_floor, |minimum| minimum.max(pool_floor))
}

/// `lock_value − pool_fee`, the amount a single-recipient
/// `ShieldFromAssetLock` moves into the pool; errors when the lock cannot
/// cover the fee with something left to shield.
fn shield_amount_after_fee(
    asset_lock_value_credits: Credits,
    pool_fee_credits: Credits,
) -> Result<Credits, PlatformWalletError> {
    let shield_amount = asset_lock_value_credits
        .checked_sub(pool_fee_credits)
        .ok_or_else(|| {
            PlatformWalletError::ShieldedBuildError(format!(
                "asset lock value ({asset_lock_value_credits} credits) is below the \
                 ShieldFromAssetLock pool fee ({pool_fee_credits} credits = shielded fee + \
                 asset_lock_base_cost)"
            ))
        })?;
    if shield_amount == 0 {
        return Err(PlatformWalletError::ShieldedBuildError(
            "shield amount after fee is zero".to_string(),
        ));
    }
    Ok(shield_amount)
}

/// Pre-flight check for the recipient list.
///
/// Today: non-empty, exactly one recipient whose `Credits` value is
/// `None` (= "remainder" semantics — receives `lock_value − min_fee`
/// after Step 2 resolves the asset lock). The multi-shape
/// `Vec<(OrchardAddress, Option<Credits>)>` API is exposed so the
/// caller signature is future-compatible — when DPP grows
/// multi-output Orchard bundles for Type 18, `Some(_)` values will
/// be honored (explicit credit amounts pass through; the single
/// `None` bucket receives the residual). Same shape as Type 14.
///
/// Generic over `T` so unit tests can pass `(u8, Option<Credits>)`
/// instead of constructing a curve-valid `OrchardAddress` for what
/// is really a length / cardinality check.
/// The recipient a resumed shielded funding pays: the one its tracked lock
/// recorded when it was built, or — for a row tracked before recipients were
/// recorded — the one the resuming caller passes. A caller that names a
/// different recipient than the recorded one is refused with
/// [`PlatformWalletError::AssetLockRecipientMismatch`]; nothing is paid.
///
/// The row carries the recipient raw; the comparison is on bytes, so a
/// corrupted recorded recipient matches nothing and the resume is refused
/// rather than paid to an address nobody holds.
pub(super) fn resume_recipient(
    out_point: OutPoint,
    status: &AssetLockStatus,
    recorded: Option<ShieldedRecipientRaw>,
    requested: OrchardAddress,
) -> Result<OrchardAddress, PlatformWalletError> {
    const _: () = assert!(SHIELDED_RECIPIENT_SIZE == ORCHARD_ADDRESS_SIZE);
    // A consumed lock is not resumable whatever recipient it recorded: a
    // mismatch would name it as the lock to resume (`LockHeld`).
    if status.is_consumed() {
        return Err(PlatformWalletError::AssetLockAlreadyConsumed(out_point));
    }
    let mismatch = match recorded {
        None => return Ok(requested),
        Some(recorded) if recorded == requested.to_raw_bytes() => return Ok(requested),
        Some(recorded) => PlatformWalletError::AssetLockRecipientMismatch {
            out_point,
            recorded,
            requested: requested.to_raw_bytes(),
        },
    };
    // The mismatch names the lock as held only while a resume can take it on;
    // a consumption-unknown row keeps the diagnostic and names none.
    Err(if status.is_resumable() {
        mismatch
    } else {
        mismatch.without_held_lock()
    })
}

pub(super) fn validate_shielded_recipients<T>(
    recipients: &[(T, Option<Credits>)],
) -> Result<(), PlatformWalletError> {
    if recipients.is_empty() {
        return Err(PlatformWalletError::AddressOperation(
            "shielded_fund_from_asset_lock requires at least one recipient".to_string(),
        ));
    }
    // TODO(multi-output): when DPP grows multi-output Orchard bundles
    // for Type 18 (`build_output_only_bundle` currently builds a
    // single-output bundle; extending would also affect the Shield
    // Type 15 path that shares it), drop this restriction. The
    // semantics will become: explicit `Some(credits)` flows into
    // its Orchard output; the (exactly one) `None` bucket receives
    // the residual `asset_lock_value − sum(explicit) − fee`.
    if recipients.len() != 1 {
        return Err(PlatformWalletError::AddressOperation(format!(
            "shielded_fund_from_asset_lock currently supports exactly one recipient \
             (multi-output Orchard bundles for Type 18 not yet wired through DPP); got {}",
            recipients.len()
        )));
    }
    if recipients[0].1.is_some() {
        // TODO(multi-output): drop this when the bundle builder honors
        // explicit `Some(_)` values per recipient.
        return Err(PlatformWalletError::AddressOperation(
            "shielded_fund_from_asset_lock currently ignores explicit recipient credits \
             (the single recipient receives lock_value - min_fee). Pass `None` for the \
             remainder semantics; explicit amounts will be honored once DPP grows \
             multi-output Orchard bundles for Type 18."
                .to_string(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    #[test]
    fn should_keep_the_higher_of_the_caller_minimum_and_the_pool_floor() {
        // A 5,000,000-credit pool fee is 5,000 duffs, so the pool floor is 5,001.
        assert_eq!(super::drain_lock_floor(None, 5_000_000), 5_001);
        assert_eq!(super::drain_lock_floor(Some(1), 5_000_000), 5_001);
        assert_eq!(super::drain_lock_floor(Some(5_001), 5_000_000), 5_001);
        assert_eq!(super::drain_lock_floor(Some(250_000), 5_000_000), 250_000);
    }

    use dashcore::{Network, OutPoint};
    use dpp::consensus::basic::identity::IdentityAssetLockTransactionOutPointAlreadyConsumedError;
    use dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;
    use key_wallet::account::account_type::StandardAccountType;
    use key_wallet_manager::WalletManager;
    use tokio::sync::{Notify, RwLock};

    use super::*;
    use crate::changeset::{
        ClientStartState, PersistenceCapabilities, PersistenceError, PersistenceErrorKind,
        PlatformWalletChangeSet, PlatformWalletPersistence,
    };
    use crate::error::PaymentDelivery;
    use crate::test_support::{funded_wallet_manager, AlwaysRejectedBroadcaster};
    use crate::wallet::asset_lock::manager::AssetLockManager;
    use crate::wallet::asset_lock::tracked::{AssetLockStatus, TrackedAssetLock};
    use crate::wallet::asset_lock::{AssetLockOperationContext, AssetLockOperationRegistration};
    use crate::wallet::persister::WalletPersister;
    use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};

    /// The batch a funding asks for is never shrunk to fit its proof, so the fee and the
    /// recipient's payout do not depend on whether an attempt carries the InstantSend proof or,
    /// after a fallback or on resume, the ChainLock one. An InstantSend proof that leaves no room
    /// for the batch gives way to the ChainLock proof instead; a ChainLock proof never does.
    #[test]
    fn should_keep_the_requested_batch_and_move_an_instant_proof_that_cannot_carry_it() {
        use dpp::identity::state_transition::asset_lock_proof::InstantAssetLockProof;
        use dpp::tests::fixtures::{
            instant_asset_lock_is_lock_fixture,
            instant_asset_lock_proof_transaction_fixture_with_inputs,
        };
        use dpp::version::PlatformVersion;

        // Protocol version 15, where the 20,480 bytes of a transition bind: six actions
        // are a full batch and a large InstantSend proof takes room from them.
        let version = PlatformVersion::get(15).expect("expected protocol version 15");
        let full_batch = 5;
        let instant = |inputs: u32| {
            let mut transaction =
                instant_asset_lock_proof_transaction_fixture_with_inputs(None, None, inputs);
            for input in &mut transaction.input {
                input.script_sig = dashcore::ScriptBuf::from_bytes(vec![0x30; 107]);
            }
            let mut lock = instant_asset_lock_is_lock_fixture(transaction.txid());
            lock.inputs = transaction
                .input
                .iter()
                .map(|i| i.previous_output)
                .collect();
            AssetLockProof::Instant(InstantAssetLockProof::new(lock, transaction, 0))
        };
        let chain = AssetLockProof::Chain(ChainAssetLockProof {
            core_chain_locked_height: 100,
            out_point: OutPoint::from([11u8; 36]),
        });

        let cannot = |dummy_outputs, proof: &AssetLockProof| {
            instant_proof_cannot_carry_batch(dummy_outputs, proof, version)
        };
        assert!(
            !cannot(full_batch, &chain),
            "a ChainLock proof carries the batch"
        );
        assert!(!cannot(full_batch, &instant(1)));
        assert!(
            cannot(full_batch, &instant(7)),
            "a 7-input lock does not fit 6 actions: the ChainLock proof carries them"
        );
        assert!(
            !cannot(2, &instant(7)),
            "3 actions fit beside a 7-input proof"
        );
        assert!(
            cannot(0, &instant(100)),
            "no batch fits a 100-input InstantSend proof"
        );
        assert!(
            cannot(full_batch, &instant(100)),
            "the 6 requested actions are kept, not clamped to the InstantSend proof"
        );
        // The fee is priced from the requested batch alone, whichever proof carries it.
        assert_eq!(shield_from_asset_lock_num_actions(full_batch), 6);

        // From protocol version 16 a transition is up to 65,535 bytes: the InstantSend proof
        // with the most inputs a lock may have carries the full batch of 16 actions.
        assert!(!instant_proof_cannot_carry_batch(
            15,
            &instant(100),
            PlatformVersion::latest()
        ));
    }

    // The preflight is a pure length/cardinality check; the
    // recipient type is irrelevant for what we're testing. Using
    // `u8` as the placeholder type avoids needing to construct a
    // curve-valid `OrchardAddress` (which requires the Orchard
    // crate's spend-key plumbing) inside this crate.

    #[test]
    fn drain_completion_requires_a_fully_consumed_lock_in_the_proof_result() {
        use dpp::asset_lock::reduced_asset_lock_value::AssetLockValue;
        use dpp::platform_value::Bytes32;
        use dpp::version::PlatformVersion;
        use std::collections::BTreeMap;

        let partial = AssetLockValue::new(
            1_000_000,
            vec![0xaa, 0xbb],
            500_000,
            vec![Bytes32::new([0x42; 32])],
            PlatformVersion::latest(),
        )
        .expect("fixture");

        assert!(proof_attests_full_consumption(
            &StateTransitionProofResult::VerifiedAssetLockConsumed(
                StoredAssetLockInfo::FullyConsumed
            )
        ));
        assert!(proof_attests_full_consumption(
            &StateTransitionProofResult::VerifiedAssetLockConsumedWithAddressInfos(
                StoredAssetLockInfo::FullyConsumed,
                BTreeMap::new()
            )
        ));
        assert!(!proof_attests_full_consumption(
            &StateTransitionProofResult::VerifiedAssetLockConsumed(
                StoredAssetLockInfo::PartiallyConsumed(partial)
            )
        ));
        assert!(!proof_attests_full_consumption(
            &StateTransitionProofResult::VerifiedAssetLockConsumed(StoredAssetLockInfo::NotPresent)
        ));
        assert!(!proof_attests_full_consumption(
            &StateTransitionProofResult::VerifiedShieldedNullifiers(Vec::new())
        ));
    }

    #[test]
    fn resume_recipient_pays_the_recorded_one_and_refuses_another() {
        let out_point = OutPoint::null();
        let recorded = crate::test_support::orchard_address_fixture(0x61);
        let other = crate::test_support::orchard_address_fixture(0x62);
        assert_eq!(
            resume_recipient(
                out_point,
                &AssetLockStatus::ChainLocked,
                Some(recorded.to_raw_bytes()),
                recorded
            )
            .unwrap(),
            recorded
        );
        assert_eq!(
            resume_recipient(out_point, &AssetLockStatus::ChainLocked, None, other).unwrap(),
            other
        );
        assert!(matches!(
            resume_recipient(out_point, &AssetLockStatus::ChainLocked, Some(recorded.to_raw_bytes()), other),
            Err(PlatformWalletError::AssetLockRecipientMismatch {
                out_point: o,
                recorded: r,
                requested: q,
            }) if o == out_point && r == recorded.to_raw_bytes() && q == other.to_raw_bytes()
        ));
        // Bytes that are not an address match nothing: refused, not paid.
        assert!(matches!(
            resume_recipient(
                out_point,
                &AssetLockStatus::ChainLocked,
                Some([0xff; SHIELDED_RECIPIENT_SIZE]),
                other
            ),
            Err(PlatformWalletError::AssetLockRecipientMismatch { .. })
        ));
    }

    /// A consumed lock keeps its recorded recipient on the tombstone. A
    /// resume to another recipient is refused as consumed, so no held lock
    /// is advertised for it.
    #[test]
    fn resume_recipient_refuses_a_consumed_lock_as_consumed_not_as_a_mismatch() {
        let out_point = OutPoint::null();
        let recorded = crate::test_support::orchard_address_fixture(0x61);
        let other = crate::test_support::orchard_address_fixture(0x62);
        let error = resume_recipient(
            out_point,
            &AssetLockStatus::Consumed,
            Some(recorded.to_raw_bytes()),
            other,
        )
        .expect_err("a consumed lock is not resumable");
        assert!(
            matches!(error, PlatformWalletError::AssetLockAlreadyConsumed(o) if o == out_point),
            "{error:?}"
        );
        assert_eq!(error.held_asset_lock(), None);
    }

    /// A consumption-unknown row (`RecoveredFromChain`, where Platform may
    /// already have consumed the lock) keeps the mismatch diagnostic but
    /// names no lock to resume: only a resumable status offers one.
    #[test]
    fn resume_recipient_names_no_lock_for_a_mismatch_on_a_consumption_unknown_row() {
        let out_point = OutPoint::null();
        let recorded = crate::test_support::orchard_address_fixture(0x61);
        let other = crate::test_support::orchard_address_fixture(0x62);
        let unknown = resume_recipient(
            out_point,
            &AssetLockStatus::RecoveredFromChain,
            Some(recorded.to_raw_bytes()),
            other,
        )
        .expect_err("a mismatch is refused");
        assert!(
            matches!(
                unknown.dispatched_source(),
                PlatformWalletError::AssetLockRecipientMismatch { .. }
            ),
            "{unknown:?}"
        );
        assert_eq!(unknown.held_asset_lock(), None);
        assert_eq!(
            unknown.payment_delivery(),
            crate::error::PaymentDelivery::MaybeSent
        );

        let resumable = resume_recipient(
            out_point,
            &AssetLockStatus::ChainLocked,
            Some(recorded.to_raw_bytes()),
            other,
        )
        .expect_err("a mismatch is refused");
        assert_eq!(resumable.held_asset_lock(), Some(out_point));
    }

    #[test]
    fn validate_rejects_empty_recipients() {
        let v: Vec<(u8, Option<Credits>)> = Vec::new();
        let err = validate_shielded_recipients(&v).expect_err("empty must reject");
        assert!(format!("{err}").contains("at least one recipient"));
    }

    #[test]
    fn validate_rejects_multi_recipient_for_now() {
        let v: Vec<(u8, Option<Credits>)> = vec![(1, None), (2, Some(100))];
        let err = validate_shielded_recipients(&v).expect_err("multi-recipient must reject (TODO)");
        let msg = format!("{err}");
        assert!(
            msg.contains("exactly one recipient"),
            "unexpected error: {msg}"
        );
    }

    #[test]
    fn validate_rejects_explicit_some_for_now() {
        // Until DPP grows multi-output Orchard bundles for Type 18,
        // we ignore explicit amounts (the single recipient receives
        // lock_value - min_fee). Reject explicit `Some(_)` so the
        // caller's expectation matches the wallet's behaviour
        // instead of silently dropping the value.
        let v: Vec<(u8, Option<Credits>)> = vec![(0, Some(500_000))];
        let err = validate_shielded_recipients(&v)
            .expect_err("explicit Some must reject until multi-output is wired");
        let msg = format!("{err}");
        assert!(
            msg.contains("currently ignores explicit recipient credits"),
            "unexpected error: {msg}"
        );
    }

    #[test]
    fn validate_accepts_single_none_recipient() {
        let v: Vec<(u8, Option<Credits>)> = vec![(0, None)];
        validate_shielded_recipients(&v).expect("single recipient with None must pass");
    }

    #[derive(Default)]
    struct RecordingPersistence {
        stored: Mutex<Vec<PlatformWalletChangeSet>>,
        fail_next_store: AtomicBool,
        fail_next_flush: Mutex<Option<PersistenceErrorKind>>,
        store_commits_inline: AtomicBool,
        omit_reconciliation_capabilities: AtomicBool,
        use_full_wallet_restore: AtomicBool,
        /// Attest the full wallet-drain contract instead of bare reconciliation.
        wallet_drain: AtomicBool,
    }

    impl PlatformWalletPersistence for RecordingPersistence {
        fn store_commits_inline(&self) -> bool {
            self.store_commits_inline.load(Ordering::SeqCst)
        }

        fn persistence_capabilities(&self) -> PersistenceCapabilities {
            let writes = PersistenceCapabilities::ATOMIC_CHANGESETS
                .union(PersistenceCapabilities::TRACKED_ASSET_LOCKS);
            if self.omit_reconciliation_capabilities.load(Ordering::SeqCst) {
                PersistenceCapabilities::ATOMIC_CHANGESETS
            } else if self.wallet_drain.load(Ordering::SeqCst) {
                PersistenceCapabilities::WALLET_DRAIN
            } else if self.use_full_wallet_restore.load(Ordering::SeqCst) {
                writes.union(PersistenceCapabilities::WALLET_RESTORE)
            } else {
                writes
            }
        }

        fn store(
            &self,
            _wallet_id: WalletId,
            changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            if self.fail_next_store.swap(false, Ordering::SeqCst) {
                return Err(PersistenceError::backend(
                    "simulated asset-lock store failure",
                ));
            }
            self.stored
                .lock()
                .expect("recording persistence mutex")
                .push(changeset);
            Ok(())
        }

        fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
            let failure = self
                .fail_next_flush
                .lock()
                .expect("recording persistence mutex")
                .take();
            if let Some(kind) = failure {
                Err(PersistenceError::backend_with_kind(
                    kind,
                    "simulated asset-lock flush failure",
                ))
            } else {
                Ok(())
            }
        }

        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            Ok(ClientStartState::default())
        }
    }

    struct ConsumptionReportContext {
        manager: AssetLockManager<AlwaysRejectedBroadcaster>,
        wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
        wallet_id: WalletId,
        out_point: OutPoint,
        proof: AssetLockProof,
        persistence: Arc<RecordingPersistence>,
    }

    async fn consumption_report_context() -> ConsumptionReportContext {
        consumption_report_context_for(AssetLockFundingType::AssetLockShieldedAddressTopUp).await
    }

    async fn consumption_report_context_for(
        funding_type: AssetLockFundingType,
    ) -> ConsumptionReportContext {
        let (wallet_manager, wallet_id, _generation, signer) =
            funded_wallet_manager(StandardAccountType::BIP44Account).await;
        let persistence = Arc::new(RecordingPersistence::default());
        let sdk = Arc::new(
            dash_sdk::SdkBuilder::new_mock()
                .with_network(Network::Testnet)
                .build()
                .expect("mock sdk"),
        );
        let manager = AssetLockManager::new(
            sdk,
            Arc::clone(&wallet_manager),
            wallet_id,
            Arc::new(Notify::new()),
            Arc::new(AlwaysRejectedBroadcaster),
            WalletPersister::new(wallet_id, Arc::<RecordingPersistence>::clone(&persistence)),
        );
        let (transaction, _path) = manager
            .build_asset_lock_transaction(
                1_000_000,
                0,
                AssetLockFundingType::AssetLockShieldedAddressTopUp,
                0,
                &signer,
            )
            .await
            .expect("build asset lock");
        let out_point = OutPoint::new(transaction.txid(), 0);
        let proof = AssetLockProof::Chain(ChainAssetLockProof {
            core_chain_locked_height: 42,
            out_point,
        });
        {
            let mut wm = wallet_manager.write().await;
            let info = wm
                .get_wallet_info_mut(&wallet_id)
                .expect("wallet must remain registered");
            info.tracked_asset_locks.insert(
                out_point,
                TrackedAssetLock {
                    operation_id: None,
                    shielded_recipient: None,
                    out_point,
                    transaction,
                    account_index: 0,
                    funding_type,
                    identity_index: 0,
                    amount: 1_000_000,
                    status: AssetLockStatus::ChainLocked,
                    proof: Some(proof.clone()),
                },
            );
        }

        ConsumptionReportContext {
            manager,
            wallet_manager,
            wallet_id,
            out_point,
            proof,
            persistence,
        }
    }

    fn already_consumed_error(out_point: OutPoint) -> dash_sdk::Error {
        dash_sdk::Error::Protocol(dpp::ProtocolError::ConsensusError(Box::new(
            IdentityAssetLockTransactionOutPointAlreadyConsumedError::new(
                out_point.txid,
                out_point.vout as usize,
            )
            .into(),
        )))
    }

    const DRAIN_OPERATION_ID: [u8; 16] = [0x33; 16];

    /// The consumption-report context with its lock tagged as a wallet drain
    /// and a registered Pending operation context, as after a dispatched
    /// drain whose Type18 outcome is still unknown.
    async fn drain_report_context() -> (
        ConsumptionReportContext,
        Arc<AssetLockOperationContext>,
        AssetLockOperationRegistration,
    ) {
        let ctx = consumption_report_context().await;
        ctx.persistence.wallet_drain.store(true, Ordering::SeqCst);
        // Drains admit inline-committing backends only.
        ctx.persistence
            .store_commits_inline
            .store(true, Ordering::SeqCst);
        ctx.wallet_manager
            .write()
            .await
            .get_wallet_info_mut(&ctx.wallet_id)
            .expect("wallet")
            .tracked_asset_locks
            .get_mut(&ctx.out_point)
            .expect("tracked lock")
            .operation_id = Some(DRAIN_OPERATION_ID);
        let operation = Arc::new(AssetLockOperationContext::new(DRAIN_OPERATION_ID));
        operation.set(AssetLockOperationState::Pending, Some(ctx.out_point));
        let registration = ctx
            .manager
            .register_wallet_drain_operation(operation.clone());
        (ctx, operation, registration)
    }

    async fn live_lock(ctx: &ConsumptionReportContext) -> TrackedAssetLock {
        ctx.wallet_manager
            .read()
            .await
            .get_wallet_info(&ctx.wallet_id)
            .expect("wallet")
            .tracked_asset_locks
            .get(&ctx.out_point)
            .expect("tracked lock")
            .clone()
    }

    /// Every asset-lock status written for the context's outpoint, in order.
    fn persisted_statuses(ctx: &ConsumptionReportContext) -> Vec<AssetLockStatus> {
        ctx.persistence
            .stored
            .lock()
            .expect("recording persistence mutex")
            .iter()
            .filter_map(|cs| cs.asset_locks.as_ref())
            .filter_map(|asset_locks| asset_locks.asset_locks.get(&ctx.out_point))
            .map(|entry| entry.status.clone())
            .collect()
    }

    #[tokio::test]
    async fn settle_completes_drain_on_exact_outpoint_already_consumed_report() {
        let (ctx, operation, _registration) = drain_report_context().await;
        let landed = ctx
            .manager
            .settle_asset_lock_submit_result::<()>(
                Err(already_consumed_error(ctx.out_point)),
                &ctx.out_point,
                &ctx.proof,
                None,
                Some(DRAIN_OPERATION_ID),
            )
            .await
            .expect("an already-consumed drain lock completes the drain");
        assert!(landed.is_none(), "nothing landed in this call");
        let lock = live_lock(&ctx).await;
        assert_eq!(lock.status, AssetLockStatus::DrainCompleted);
        assert!(lock.proof.is_none());
        // Completion is the only write: no consumption-unknown detour.
        assert_eq!(
            persisted_statuses(&ctx),
            vec![AssetLockStatus::DrainCompleted]
        );
        assert_eq!(
            operation.snapshot().state,
            AssetLockOperationState::Completed
        );
        assert_eq!(operation.snapshot().out_point, Some(ctx.out_point));
    }

    #[tokio::test]
    async fn settle_defers_to_generic_reconciliation_without_operation_id() {
        let ctx = consumption_report_context().await;
        let error = ctx
            .manager
            .settle_asset_lock_submit_result::<()>(
                Err(already_consumed_error(ctx.out_point)),
                &ctx.out_point,
                &ctx.proof,
                None,
                None,
            )
            .await
            .expect_err("a generic lock keeps the typed host signal");
        assert!(matches!(
            error,
            PlatformWalletError::AssetLockAlreadyConsumed(actual) if actual == ctx.out_point
        ));
        let lock = live_lock(&ctx).await;
        assert_eq!(lock.status, AssetLockStatus::RecoveredFromChain);
        assert!(matches!(lock.proof, Some(AssetLockProof::Chain(_))));
    }

    #[tokio::test]
    async fn settle_leaves_drain_pending_on_foreign_outpoint_or_unrelated_error() {
        let (ctx, operation, _registration) = drain_report_context().await;
        let foreign = OutPoint::new(ctx.out_point.txid, ctx.out_point.vout + 1);
        for error in [
            already_consumed_error(foreign),
            dash_sdk::Error::Generic("unrelated".into()),
        ] {
            let result = ctx
                .manager
                .settle_asset_lock_submit_result::<()>(
                    Err(error),
                    &ctx.out_point,
                    &ctx.proof,
                    None,
                    Some(DRAIN_OPERATION_ID),
                )
                .await;
            assert!(matches!(result, Err(PlatformWalletError::Sdk(_))));
            let lock = live_lock(&ctx).await;
            assert_eq!(lock.status, AssetLockStatus::ChainLocked);
            assert_eq!(lock.proof, Some(ctx.proof.clone()));
            assert!(persisted_statuses(&ctx).is_empty());
            assert_eq!(operation.snapshot().state, AssetLockOperationState::Pending);
        }
    }

    #[tokio::test]
    async fn settle_passes_a_landed_result_through_for_a_drain() {
        let (ctx, operation, _registration) = drain_report_context().await;
        let landed = ctx
            .manager
            .settle_asset_lock_submit_result(
                Ok::<_, dash_sdk::Error>(42u64),
                &ctx.out_point,
                &ctx.proof,
                None,
                Some(DRAIN_OPERATION_ID),
            )
            .await
            .expect("a landed submit passes through");
        assert_eq!(landed, Some(42));
        // Completion is the caller's step 5, not the settle's.
        assert_eq!(live_lock(&ctx).await.status, AssetLockStatus::ChainLocked);
        assert!(persisted_statuses(&ctx).is_empty());
        assert_eq!(operation.snapshot().state, AssetLockOperationState::Pending);
    }

    async fn settle_already_consumed(
        ctx: &ConsumptionReportContext,
    ) -> Result<Option<()>, PlatformWalletError> {
        ctx.manager
            .settle_asset_lock_submit_result::<()>(
                Err(already_consumed_error(ctx.out_point)),
                &ctx.out_point,
                &ctx.proof,
                None,
                Some(DRAIN_OPERATION_ID),
            )
            .await
    }

    #[tokio::test]
    async fn settle_keeps_drain_pending_when_completion_persistence_fails() {
        let (ctx, operation, _registration) = drain_report_context().await;
        let settle = settle_already_consumed;

        ctx.persistence
            .fail_next_store
            .store(true, Ordering::SeqCst);
        assert!(matches!(
            settle(&ctx).await,
            Err(PlatformWalletError::Persistence(_))
        ));
        assert_eq!(live_lock(&ctx).await.status, AssetLockStatus::ChainLocked);
        assert!(persisted_statuses(&ctx).is_empty());
        assert_eq!(operation.snapshot().state, AssetLockOperationState::Pending);

        // A buffered backend is refused outright, before any write: its
        // retained changeset could otherwise commit through a later flush.
        ctx.persistence
            .store_commits_inline
            .store(false, Ordering::SeqCst);
        assert!(matches!(
            settle(&ctx).await,
            Err(PlatformWalletError::Persistence(message)) if message.contains("inline")
        ));
        assert_eq!(live_lock(&ctx).await.status, AssetLockStatus::ChainLocked);
        assert!(persisted_statuses(&ctx).is_empty());
        assert_eq!(operation.snapshot().state, AssetLockOperationState::Pending);

        // An inline-committing backend already holds the row: a failed flush
        // notification must not suppress the live publication.
        ctx.persistence
            .store_commits_inline
            .store(true, Ordering::SeqCst);
        *ctx.persistence
            .fail_next_flush
            .lock()
            .expect("recording persistence mutex") = Some(PersistenceErrorKind::Transient);
        assert!(settle(&ctx)
            .await
            .expect("inline commit completes")
            .is_none());
        assert_eq!(
            live_lock(&ctx).await.status,
            AssetLockStatus::DrainCompleted
        );
        assert_eq!(
            operation.snapshot().state,
            AssetLockOperationState::Completed
        );
    }

    #[tokio::test]
    async fn complete_wallet_drain_is_idempotent_and_refuses_a_foreign_operation_id() {
        let (ctx, _operation, _registration) = drain_report_context().await;
        assert!(matches!(
            ctx.manager
                .complete_wallet_drain(ctx.out_point, [0x44; 16])
                .await,
            Err(PlatformWalletError::AssetLockNotTracked(_))
        ));
        assert_eq!(live_lock(&ctx).await.status, AssetLockStatus::ChainLocked);
        ctx.manager
            .complete_wallet_drain(ctx.out_point, DRAIN_OPERATION_ID)
            .await
            .expect("first completion");
        assert_eq!(
            persisted_statuses(&ctx),
            vec![AssetLockStatus::DrainCompleted]
        );
        ctx.manager
            .complete_wallet_drain(ctx.out_point, DRAIN_OPERATION_ID)
            .await
            .expect("second completion is a no-op");
        assert_eq!(
            persisted_statuses(&ctx),
            vec![AssetLockStatus::DrainCompleted],
            "an already completed row is not rewritten"
        );

        let (ctx, _operation, _registration) = drain_report_context().await;
        ctx.persistence.wallet_drain.store(false, Ordering::SeqCst);
        assert!(matches!(
            ctx.manager
                .complete_wallet_drain(ctx.out_point, DRAIN_OPERATION_ID)
                .await,
            Err(PlatformWalletError::Persistence(_))
        ));
        assert_eq!(live_lock(&ctx).await.status, AssetLockStatus::ChainLocked);
        assert!(persisted_statuses(&ctx).is_empty());
    }

    #[tokio::test]
    async fn drain_completed_never_regresses() {
        let (ctx, _operation, _registration) = drain_report_context().await;
        ctx.manager
            .complete_wallet_drain(ctx.out_point, DRAIN_OPERATION_ID)
            .await
            .expect("completion");
        assert!(matches!(
            ctx.manager
                .advance_asset_lock_status(
                    &ctx.out_point,
                    AssetLockStatus::ChainLocked,
                    Some(ctx.proof.clone()),
                )
                .await,
            Err(PlatformWalletError::AssetLockAlreadyConsumed(_))
        ));
        assert!(matches!(
            ctx.manager.consume_asset_lock(&ctx.out_point).await,
            Err(PlatformWalletError::Persistence(_))
        ));
        assert!(matches!(
            ctx.manager
                .resume_asset_lock(&ctx.out_point, Some(Duration::from_secs(1)))
                .await,
            Err(PlatformWalletError::AssetLockAlreadyConsumed(_))
        ));
        assert_eq!(
            live_lock(&ctx).await.status,
            AssetLockStatus::DrainCompleted
        );
    }

    fn failing_proof() -> AbortOnDropHandle<Result<ProvedShieldFromAssetLockBundle, ProtocolError>>
    {
        AbortOnDropHandle::new(tokio::task::spawn_blocking(|| {
            Err(ProtocolError::Generic(
                "simulated Orchard proving failure".into(),
            ))
        }))
    }

    /// The first proof is local and precedes every submit: its failure names
    /// the still-resumable lock as held, so the host resumes it instead of
    /// reconciling.
    #[tokio::test]
    async fn should_hold_the_resumable_lock_when_the_initial_proof_fails() {
        let ctx = consumption_report_context().await;
        let error = ctx
            .manager
            .with_funded_lock(Some(ctx.out_point), async {
                join_initial_proof(failing_proof(), true).await.map(|_| ())
            })
            .await
            .expect_err("the proof failed");
        assert_eq!(
            error.payment_delivery(),
            PaymentDelivery::LockHeld(ctx.out_point)
        );
    }

    /// A lock that can no longer be resumed is not offered, even for a
    /// failure before the first submit.
    #[tokio::test]
    async fn should_name_no_lock_when_the_initial_proof_fails_on_a_consumed_lock() {
        let ctx = consumption_report_context().await;
        ctx.wallet_manager
            .write()
            .await
            .get_wallet_info_mut(&ctx.wallet_id)
            .expect("wallet")
            .tracked_asset_locks
            .get_mut(&ctx.out_point)
            .expect("tracked lock")
            .status = AssetLockStatus::Consumed;
        let error = ctx
            .manager
            .with_funded_lock(Some(ctx.out_point), async {
                join_initial_proof(failing_proof(), true).await.map(|_| ())
            })
            .await
            .expect_err("the proof failed");
        assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    }

    /// A resumed lock may already have been submitted by an earlier call
    /// whose outcome was never confirmed: a proof failure on resume keeps
    /// `MaybeSent` and names no lock, even while the row is resumable.
    #[tokio::test]
    async fn should_name_no_lock_when_the_initial_proof_of_a_resumed_lock_fails() {
        let ctx = consumption_report_context().await;
        let error = ctx
            .manager
            .with_funded_lock(Some(ctx.out_point), async {
                join_initial_proof(failing_proof(), false).await.map(|_| ())
            })
            .await
            .expect_err("the proof failed");
        assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    }

    /// A re-proof inside the submit closure follows an attempt that may have
    /// been dispatched: its failure, carried out as the closure carries it,
    /// stays `MaybeSent` and names no lock.
    #[tokio::test]
    async fn should_name_no_lock_when_a_re_proof_after_an_attempt_fails() {
        let ctx = consumption_report_context().await;
        let error =
            ctx.manager
                .with_funded_lock(Some(ctx.out_point), async {
                    join_proof(failing_proof()).await.map(|_| ()).map_err(|e| {
                        PlatformWalletError::Sdk(dash_sdk::Error::Generic(e.to_string()))
                    })
                })
                .await
                .expect_err("the re-proof failed");
        assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    }

    #[tokio::test]
    async fn should_release_a_speculative_read_queued_behind_resolution() {
        let lock = RwLock::new(());
        let held = lock.write().await;
        // Speculation queues a read behind the held write; resolution then
        // releases the write, granting that read before it is polled again.
        let speculate = async {
            let _read = lock.read().await;
            Some(())
        };
        let resolve = async move { drop(held) };

        let ((), speculative) = resolve_while_speculating(resolve, speculate).await;

        assert!(speculative.is_none());
        let _write = tokio::time::timeout(Duration::from_secs(5), lock.write())
            .await
            .expect("a later writer must not starve behind dropped speculation");
    }

    #[tokio::test]
    async fn should_return_a_started_speculation_without_waiting_for_it() {
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();
        let speculate = async move {
            let proving = tokio::spawn(async move { release_rx.await.map(|()| 7u8) });
            let _ = started_tx.send(());
            Some(proving)
        };
        // Resolution only completes once the proof has started.
        let resolve = async move { started_rx.await.is_ok() };

        let (resolved, speculative) = resolve_while_speculating(resolve, speculate).await;

        assert!(resolved);
        let proving = speculative.expect("the started proof is handed back");
        assert!(!proving.is_finished());
        release_tx.send(()).unwrap();
        assert_eq!(proving.await.unwrap(), Ok(7));
    }

    #[tokio::test]
    async fn should_keep_resolving_after_speculation_gives_up() {
        // Speculation finishes first, so the select runs again afterwards:
        // polling the completed speculation there would panic.
        let speculate = async { None::<()> };
        let resolve = async { 1 };

        let (resolution, speculative) = resolve_while_speculating(resolve, speculate).await;

        assert_eq!(resolution, 1);
        assert!(speculative.is_none());
    }

    #[tokio::test]
    async fn successful_submit_result_passes_through_without_mutation() {
        let ctx = consumption_report_context().await;
        let stored_before = ctx
            .persistence
            .stored
            .lock()
            .expect("recording persistence mutex")
            .len();

        let value = ctx
            .manager
            .reconcile_asset_lock_submit_result(
                Ok::<_, dash_sdk::Error>(42u64),
                &ctx.out_point,
                &ctx.proof,
                None,
            )
            .await
            .expect("successful submission must pass through");
        assert_eq!(value, 42);

        let wm = ctx.wallet_manager.read().await;
        let lock = wm
            .get_wallet_info(&ctx.wallet_id)
            .expect("wallet")
            .tracked_asset_locks
            .get(&ctx.out_point)
            .expect("tracked lock");
        assert_eq!(lock.status, AssetLockStatus::ChainLocked);
        assert_eq!(lock.proof, Some(ctx.proof));
        assert_eq!(
            ctx.persistence
                .stored
                .lock()
                .expect("recording persistence mutex")
                .len(),
            stored_before
        );
    }

    #[tokio::test]
    async fn consumed_report_reconciliation_is_funding_role_agnostic() {
        for funding_type in [
            AssetLockFundingType::IdentityRegistration,
            AssetLockFundingType::IdentityTopUp,
            AssetLockFundingType::IdentityInvitation,
            AssetLockFundingType::AssetLockAddressTopUp,
            AssetLockFundingType::AssetLockShieldedAddressTopUp,
        ] {
            let ctx = consumption_report_context_for(funding_type).await;
            ctx.persistence
                .use_full_wallet_restore
                .store(true, Ordering::SeqCst);
            let error = ctx
                .manager
                .reconcile_asset_lock_submit_result::<()>(
                    Err(already_consumed_error(ctx.out_point)),
                    &ctx.out_point,
                    &ctx.proof,
                    None,
                )
                .await
                .expect_err("already-consumed report must stay a typed error");
            assert!(matches!(
                error,
                PlatformWalletError::AssetLockAlreadyConsumed(actual)
                    if actual == ctx.out_point
            ));
            let wm = ctx.wallet_manager.read().await;
            let lock = wm
                .get_wallet_info(&ctx.wallet_id)
                .expect("wallet")
                .tracked_asset_locks
                .get(&ctx.out_point)
                .expect("tracked lock");
            assert_eq!(lock.funding_type, funding_type);
            assert_eq!(lock.status, AssetLockStatus::RecoveredFromChain);
        }
    }

    /// Two consumers can hold a proof of the same lock at once. When one has recorded its
    /// spend, the other's late, unauthenticated `already consumed` report must not turn the
    /// tombstone back into a consumption-unknown row.
    #[tokio::test]
    async fn should_keep_a_consumed_lock_consumed_when_a_late_consumed_report_arrives() {
        let ctx = consumption_report_context().await;
        ctx.manager
            .consume_asset_lock(&ctx.out_point)
            .await
            .expect("the first consumer records its spend");

        let error = ctx
            .manager
            .reconcile_asset_lock_submit_result::<()>(
                Err(already_consumed_error(ctx.out_point)),
                &ctx.out_point,
                &ctx.proof,
                None,
            )
            .await
            .expect_err("the late consumer is told the lock is consumed");
        assert!(
            matches!(
                error,
                PlatformWalletError::AssetLockAlreadyConsumed(actual) if actual == ctx.out_point
            ),
            "{error:?}"
        );

        let wm = ctx.wallet_manager.read().await;
        let lock = wm
            .get_wallet_info(&ctx.wallet_id)
            .expect("wallet")
            .tracked_asset_locks
            .get(&ctx.out_point)
            .expect("the tombstone stays tracked");
        assert_eq!(lock.status, AssetLockStatus::Consumed);
        assert!(lock.proof.is_none());
    }

    #[tokio::test]
    async fn consumed_report_returns_typed_error_and_persists_nonterminal_state() {
        let ctx = consumption_report_context().await;

        let error = ctx
            .manager
            .reconcile_asset_lock_submit_result::<()>(
                Err(already_consumed_error(ctx.out_point)),
                &ctx.out_point,
                &ctx.proof,
                None,
            )
            .await
            .expect_err("already-consumed report remains a typed host signal");
        assert!(matches!(
            error,
            PlatformWalletError::AssetLockAlreadyConsumed(actual) if actual == ctx.out_point
        ));

        let wm = ctx.wallet_manager.read().await;
        let lock = wm
            .get_wallet_info(&ctx.wallet_id)
            .expect("wallet")
            .tracked_asset_locks
            .get(&ctx.out_point)
            .expect("tracked lock is retained");
        assert_eq!(lock.status, AssetLockStatus::RecoveredFromChain);
        assert!(matches!(lock.proof, Some(AssetLockProof::Chain(_))));
        drop(wm);

        let persisted_status = ctx
            .persistence
            .stored
            .lock()
            .expect("recording persistence mutex")
            .iter()
            .filter_map(|cs| cs.asset_locks.as_ref())
            .filter_map(|asset_locks| asset_locks.asset_locks.get(&ctx.out_point))
            .map(|entry| entry.status.clone())
            .next_back();
        assert_eq!(persisted_status, Some(AssetLockStatus::RecoveredFromChain));
    }

    #[tokio::test]
    async fn consumed_report_without_persistence_contract_keeps_pending_state() {
        let ctx = consumption_report_context().await;
        ctx.persistence
            .omit_reconciliation_capabilities
            .store(true, Ordering::SeqCst);

        let error = ctx
            .manager
            .reconcile_asset_lock_submit_result::<()>(
                Err(already_consumed_error(ctx.out_point)),
                &ctx.out_point,
                &ctx.proof,
                None,
            )
            .await
            .expect_err("unsupported persistence must fail before reconciliation");
        assert!(matches!(error, PlatformWalletError::Persistence(_)));

        let wm = ctx.wallet_manager.read().await;
        let lock = wm
            .get_wallet_info(&ctx.wallet_id)
            .expect("wallet")
            .tracked_asset_locks
            .get(&ctx.out_point)
            .expect("tracked lock");
        assert_eq!(lock.status, AssetLockStatus::ChainLocked);
        assert_eq!(lock.proof, Some(ctx.proof));
        assert!(ctx
            .persistence
            .stored
            .lock()
            .expect("recording persistence mutex")
            .is_empty());
    }

    #[tokio::test]
    async fn unrelated_or_mismatched_errors_do_not_mutate_asset_lock() {
        let ctx = consumption_report_context().await;
        let stored_before = ctx
            .persistence
            .stored
            .lock()
            .expect("recording persistence mutex")
            .len();

        for error in [
            dash_sdk::Error::Generic("unrelated".to_string()),
            already_consumed_error(OutPoint::new(ctx.out_point.txid, ctx.out_point.vout + 1)),
        ] {
            let mapped = ctx
                .manager
                .reconcile_asset_lock_submit_result::<()>(
                    Err(error),
                    &ctx.out_point,
                    &ctx.proof,
                    None,
                )
                .await
                .expect_err("submit error must remain an error");
            assert!(matches!(mapped, PlatformWalletError::Sdk(_)));
        }

        let wm = ctx.wallet_manager.read().await;
        let lock = wm
            .get_wallet_info(&ctx.wallet_id)
            .expect("wallet")
            .tracked_asset_locks
            .get(&ctx.out_point)
            .expect("tracked lock");
        assert_eq!(lock.status, AssetLockStatus::ChainLocked);
        assert_eq!(lock.proof, Some(ctx.proof));
        assert_eq!(
            ctx.persistence
                .stored
                .lock()
                .expect("recording persistence mutex")
                .len(),
            stored_before
        );
    }

    #[tokio::test]
    async fn persistence_failure_rolls_back_consumption_unknown_state() {
        let ctx = consumption_report_context().await;
        ctx.persistence
            .fail_next_store
            .store(true, Ordering::SeqCst);

        let error = ctx
            .manager
            .reconcile_asset_lock_submit_result::<()>(
                Err(already_consumed_error(ctx.out_point)),
                &ctx.out_point,
                &ctx.proof,
                None,
            )
            .await
            .expect_err("host persistence rejection must surface");
        assert!(matches!(error, PlatformWalletError::Persistence(_)));

        let wm = ctx.wallet_manager.read().await;
        let lock = wm
            .get_wallet_info(&ctx.wallet_id)
            .expect("wallet")
            .tracked_asset_locks
            .get(&ctx.out_point)
            .expect("tracked lock");
        assert_eq!(lock.status, AssetLockStatus::ChainLocked);
        assert_eq!(lock.proof, Some(ctx.proof));
    }

    #[tokio::test]
    async fn transient_flush_failure_keeps_buffered_candidate_in_memory() {
        let ctx = consumption_report_context().await;
        *ctx.persistence
            .fail_next_flush
            .lock()
            .expect("recording persistence mutex") = Some(PersistenceErrorKind::Transient);

        let error = ctx
            .manager
            .reconcile_asset_lock_submit_result::<()>(
                Err(already_consumed_error(ctx.out_point)),
                &ctx.out_point,
                &ctx.proof,
                None,
            )
            .await
            .expect_err("host flush rejection must surface");
        assert!(matches!(error, PlatformWalletError::Persistence(_)));

        let wm = ctx.wallet_manager.read().await;
        let lock = wm
            .get_wallet_info(&ctx.wallet_id)
            .expect("wallet")
            .tracked_asset_locks
            .get(&ctx.out_point)
            .expect("tracked lock");
        assert_eq!(lock.status, AssetLockStatus::RecoveredFromChain);
    }

    #[tokio::test]
    async fn fatal_post_commit_flush_failure_keeps_durable_candidate_in_memory() {
        let ctx = consumption_report_context().await;
        ctx.persistence
            .store_commits_inline
            .store(true, Ordering::SeqCst);
        *ctx.persistence
            .fail_next_flush
            .lock()
            .expect("recording persistence mutex") = Some(PersistenceErrorKind::Fatal);

        let error = ctx
            .manager
            .reconcile_asset_lock_submit_result::<()>(
                Err(already_consumed_error(ctx.out_point)),
                &ctx.out_point,
                &ctx.proof,
                None,
            )
            .await
            .expect_err("post-commit flush rejection must surface");
        assert!(matches!(error, PlatformWalletError::Persistence(_)));

        let wm = ctx.wallet_manager.read().await;
        let lock = wm
            .get_wallet_info(&ctx.wallet_id)
            .expect("wallet")
            .tracked_asset_locks
            .get(&ctx.out_point)
            .expect("tracked lock");
        assert_eq!(lock.status, AssetLockStatus::RecoveredFromChain);
    }
}
