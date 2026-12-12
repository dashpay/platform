//! Submission-side orchestration shared across asset-lock-funded flows
//! (identity registration, identity top-up, platform-address funding, and
//! shielded funding).

use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

pub(crate) use dash_sdk::platform::transition::asset_lock_submission::{
    needs_chain_lock_proof, submit_with_cl_height_retry,
};
use dash_sdk::platform::transition::put_settings::PutSettings;
use dashcore::OutPoint;
use dpp::address_funds::{validate_credited_address_types, PlatformAddress};
use dpp::consensus::basic::state_transition::StateTransitionNotActiveError;
use dpp::prelude::AssetLockProof;
use dpp::state_transition::StateTransitionType;
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::{PlatformVersion, PLATFORM_VERSIONS};
use key_wallet::bip32::DerivationPath;
use key_wallet::signer::ExtendedPubKeySigner;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::{
    AssetLockFundingAccount, AssetLockFundingType,
};
use key_wallet::wallet::managed_wallet_info::transaction_building::AccountTypePreference;

use crate::broadcaster::TransactionBroadcaster;
use crate::changeset::ShieldedRecipientRaw;
use crate::error::{is_asset_lock_already_consumed, sdk_payment_delivery, PlatformWalletError};
use crate::wallet::asset_lock::manager::AssetLockManager;
use crate::wallet::asset_lock::AssetLockOperationContext;
use crate::{PaymentDelivery, ASSET_LOCK_FUNDING_SOURCES};

use super::build::{AssetLockBuildAmount, AssetLockBuildRequest, AssetLockBuiltObserver};

// ---------------------------------------------------------------------------
// Timeout policy
// ---------------------------------------------------------------------------

/// Bounded ChainLock wait used only by the shielded seed pool as a pacing
/// signal when unconfirmed-ancestor depth stalls IS/CL arrival. User-facing
/// flows wait indefinitely (`upgrade_to_chain_lock_proof(None)`).
#[cfg(feature = "shielded")]
pub(crate) const CL_FALLBACK_TIMEOUT: Duration = Duration::from_secs(180);

/// Bounded ChainLock wait for already-consumed reconciliation
/// ([`AssetLockManager::reconcile_asset_lock_submit_result`]). On expiry the
/// typed `AssetLockAlreadyConsumed` error is still returned without attaching
/// the chain proof, avoiding blocking FFI threads indefinitely when offline.
pub(crate) const RECONCILIATION_CHAIN_LOCK_TIMEOUT: Duration = Duration::from_secs(180);

/// Bounded proof wait applied after a resume re-broadcast whose outcome is
/// unconfirmed (`MaybeSent` / resumed `Built` / `Broadcast`).
pub(crate) const UNCONFIRMED_BROADCAST_PROOF_TIMEOUT: Duration = Duration::from_secs(180);

// ---------------------------------------------------------------------------
// Funding choice
// ---------------------------------------------------------------------------

/// How to source the asset lock funding for an asset-lock-funded Platform
/// operation. Every variant yields a lock tracked by [`AssetLockManager`].
#[derive(Debug, Clone)]
pub enum AssetLockFunding {
    /// Build an asset lock from pooled wallet UTXOs (`ASSET_LOCK_FUNDING_SOURCES`,
    /// excluding CoinJoin), returning change to BIP44.
    FromWalletBalance {
        /// Amount to lock (in duffs).
        amount_duffs: u64,
        /// Index addressing the standard (BIP44/BIP32) families; DashPay
        /// contact-receiving accounts are pooled regardless.
        account_index: u32,
        /// Optional Core miner fee ceiling in duffs; exceeded selections are
        /// abandoned before tracking/broadcast with `AssetLockFeeAboveCeiling`.
        max_fee_duffs: Option<u64>,
    },

    /// Drain all ordinary pooled funding sources without creating change.
    /// The operation context preserves the exact outpoint on errors and panics.
    DrainWalletBalance {
        account_index: u32,
        minimum_lock_duffs: Option<u64>,
        operation: Arc<AssetLockOperationContext>,
    },

    /// Drain a single funding account's whole balance (`Σ inputs − fee`).
    /// Used for CoinJoin → Shielded (CoinJoin has no change semantics) or
    /// whole-balance BIP44 locks.
    DrainAccountBalance {
        /// The account family + index to drain.
        account: AssetLockFundingAccount,
        /// Optional minimum drained lock value enforced on the built payload
        /// before tracking/broadcast.
        minimum_lock_duffs: Option<u64>,
    },

    /// Resume a tracked asset lock by its credit outpoint (txid + vout).
    FromExistingAssetLock {
        /// The outpoint identifying the tracked asset lock.
        out_point: OutPoint,
        /// Explicit authorization to consume an `IdentityInvitation` bearer
        /// voucher lock. Only the invitation reclaim flow sets this.
        consume_invitation_voucher: bool,
    },
}

impl AssetLockFunding {
    /// Classify a pre-funding refusal: fresh builds wrap as `NotSent`
    /// (`before_dispatch`), while resumes stay conservative (`after_dispatch`).
    pub(crate) fn refused_before_funding(&self, error: PlatformWalletError) -> PlatformWalletError {
        match self {
            Self::FromWalletBalance { .. }
            | Self::DrainWalletBalance { .. }
            | Self::DrainAccountBalance { .. } => error.before_dispatch(),
            Self::FromExistingAssetLock { .. } => error.after_dispatch(),
        }
    }

    /// Enforce a minimum lock amount in duffs before funding resolution.
    pub(crate) fn enforce_min_duffs(
        self,
        required: u64,
        allow_wallet_drain: bool,
    ) -> Result<Self, PlatformWalletError> {
        match self {
            Self::FromWalletBalance {
                amount_duffs,
                account_index,
                max_fee_duffs,
            } => {
                if amount_duffs < required {
                    Err(PlatformWalletError::AssetLockInsufficientFunds {
                        available: amount_duffs,
                        required,
                    })
                } else {
                    Ok(Self::FromWalletBalance {
                        amount_duffs,
                        account_index,
                        max_fee_duffs,
                    })
                }
            }
            Self::DrainAccountBalance {
                account,
                minimum_lock_duffs,
            } => Ok(Self::DrainAccountBalance {
                account,
                minimum_lock_duffs: Some(minimum_lock_duffs.map_or(required, |f| f.max(required))),
            }),
            Self::DrainWalletBalance {
                account_index,
                minimum_lock_duffs,
                operation,
            } => {
                if !allow_wallet_drain {
                    return Err(PlatformWalletError::AssetLockTransaction(
                        "pooled wallet drain is available only for shielded funding".into(),
                    ));
                }
                Ok(Self::DrainWalletBalance {
                    account_index,
                    minimum_lock_duffs: Some(
                        minimum_lock_duffs.map_or(required, |f| f.max(required)),
                    ),
                    operation,
                })
            }
            funding @ Self::FromExistingAssetLock { .. } => Ok(funding),
        }
    }
}

/// Crate-private authority for consuming a tracked lock whose funding role
/// differs from the consuming operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExistingLockAuthority {
    /// Tracked role must match via `validate_existing_asset_lock_role` (or
    /// explicit invitation-reclaim authorization).
    RoleMatch,
    /// Additionally admits an `AssetLockShieldedAddressTopUp` lock built by
    /// this wallet (non-drain, recorded shielded recipient) to be consumed as
    /// an `AssetLockAddressTopUp`.
    ShieldedRemainderToAddresses,
}

// ---------------------------------------------------------------------------
// Funding resolution outcome
// ---------------------------------------------------------------------------

/// Resolved proof, credit-output derivation path, and tracked outpoint.
pub(crate) struct ResolvedFunding {
    pub(crate) proof: AssetLockProof,
    pub(crate) path: DerivationPath,
    pub(crate) tracked_out_point: Option<OutPoint>,
}

/// Outcome of resolving an [`AssetLockFunding`]: either ready to submit or an
/// IS-lock timeout carrying the exact outpoint for ChainLock fallback.
pub(crate) enum FundingResolution {
    Resolved(ResolvedFunding),
    IsTimeout { out_point: OutPoint },
}

// ---------------------------------------------------------------------------
// Free helpers
// ---------------------------------------------------------------------------

/// Extract the credit outpoint from an [`AssetLockProof`].
pub(crate) fn out_point_from_proof(proof: &AssetLockProof) -> OutPoint {
    match proof {
        AssetLockProof::Instant(instant) => {
            OutPoint::new(instant.transaction().txid(), instant.output_index())
        }
        AssetLockProof::Chain(chain) => chain.out_point,
    }
}

fn map_build_outcome(
    result: Result<(AssetLockProof, DerivationPath, OutPoint), PlatformWalletError>,
) -> Result<FundingResolution, PlatformWalletError> {
    match result {
        Ok((proof, path, out_point)) => Ok(FundingResolution::Resolved(ResolvedFunding {
            proof,
            path,
            tracked_out_point: Some(out_point),
        })),
        Err(e) => match e.instant_lock_timeout() {
            Some(out_point) => Ok(FundingResolution::IsTimeout { out_point }),
            None => Err(e),
        },
    }
}

impl<B: TransactionBroadcaster + ?Sized> AssetLockManager<B> {
    /// Refuse uncreditable `credited_addresses` before resolving `funding`:
    /// checked against DPP's rules at the SDK version, and when a Core lock
    /// may be sent and address validity depends on network protocol version,
    /// re-checked against a fresh verified network protocol version query.
    pub(crate) async fn refuse_uncreditable_addresses_before_funding<'a>(
        &self,
        funding: &AssetLockFunding,
        transition_type: StateTransitionType,
        credited_addresses: impl IntoIterator<Item = &'a PlatformAddress>,
    ) -> Result<(), PlatformWalletError> {
        let credited: Vec<&PlatformAddress> = credited_addresses.into_iter().collect();
        let sends_core_lock = self.may_send_core_lock(funding).await;
        refuse_uncreditable_addresses(
            &credited,
            transition_type,
            self.sdk.version(),
            sends_core_lock,
            || self.sdk.network_protocol_version_now(),
        )
        .await
        .map_err(|error| funding.refused_before_funding(error))
    }

    /// Whether resolving `funding` may broadcast a Core lock transaction.
    pub(crate) async fn may_send_core_lock(&self, funding: &AssetLockFunding) -> bool {
        match funding {
            AssetLockFunding::FromWalletBalance { .. }
            | AssetLockFunding::DrainWalletBalance { .. }
            | AssetLockFunding::DrainAccountBalance { .. } => true,
            AssetLockFunding::FromExistingAssetLock { out_point, .. } => {
                self.status_needing_a_send(out_point).await.is_some()
            }
        }
    }

    /// The duff amount of a tracked lock when resuming it would relay its Core
    /// transaction without local finality; `None` if already locally final or
    /// no send is needed.
    pub(crate) async fn amount_of_a_lock_a_resume_would_send(
        &self,
        out_point: &OutPoint,
    ) -> Option<u64> {
        self.status_needing_a_send(out_point).await?;
        let amount = {
            let wm = self.wallet_manager.read().await;
            wm.get_wallet_info(&self.wallet_id)
                .and_then(|info| info.tracked_asset_locks.get(out_point))
                .map(|lock| lock.amount)
        }?;
        if self
            .wait_for_proof(out_point, Some(Duration::ZERO))
            .await
            .is_ok()
        {
            return None;
        }
        Some(amount)
    }

    /// Refuse an automatic catch-up broadcast when the network's verified
    /// protocol version does not accept every platform address type the lock's
    /// payment flow can credit.
    pub(crate) async fn refuse_uncreditable_catch_up_send(
        &self,
        out_point: &OutPoint,
    ) -> Result<(), PlatformWalletError> {
        let Some((funding_type, ..)) = self.tracked_resume_metadata(out_point).await else {
            return Ok(());
        };
        let credits = TrackedLockCredits::of(funding_type);
        if matches!(credits, TrackedLockCredits::NoAddress) {
            return Ok(());
        }
        let resume = AssetLockFunding::FromExistingAssetLock {
            out_point: *out_point,
            consume_invitation_voucher: false,
        };
        if !self.may_send_core_lock(&resume).await {
            return Ok(());
        }
        if self
            .wait_for_proof(out_point, Some(Duration::ZERO))
            .await
            .is_ok()
        {
            return Ok(());
        }
        let network_version =
            verified_network_version(|| self.sdk.network_protocol_version_now()).await?;
        refuse_unless_valid(credits.at(network_version))
    }
}

enum TrackedLockCredits {
    NoAddress,
    OfTheseTypes(Vec<PlatformAddress>),
    AnyType,
}

impl TrackedLockCredits {
    fn of(funding_type: AssetLockFundingType) -> Self {
        match funding_type {
            AssetLockFundingType::IdentityRegistration
            | AssetLockFundingType::IdentityTopUp
            | AssetLockFundingType::IdentityTopUpNotBound
            | AssetLockFundingType::IdentityInvitation => Self::NoAddress,
            AssetLockFundingType::AssetLockAddressTopUp => Self::OfTheseTypes(
                PlatformAddress::one_of_each_type()
                    .into_iter()
                    .filter(PlatformAddress::is_p2pkh)
                    .collect(),
            ),
            AssetLockFundingType::AssetLockShieldedAddressTopUp => Self::AnyType,
        }
    }

    fn at(&self, platform_version: &PlatformVersion) -> SimpleConsensusValidationResult {
        match self {
            Self::NoAddress => SimpleConsensusValidationResult::new(),
            Self::OfTheseTypes(each) => credited_addresses_at(
                &each.iter().collect::<Vec<_>>(),
                StateTransitionType::AddressFundingFromAssetLock,
                platform_version,
            ),
            Self::AnyType => credited_addresses_at(
                &PlatformAddress::one_of_each_type()
                    .iter()
                    .collect::<Vec<_>>(),
                StateTransitionType::ShieldFromAssetLock,
                platform_version,
            ),
        }
    }
}

async fn verified_network_version<Fut>(
    network_version_now: impl FnOnce() -> Fut,
) -> Result<&'static PlatformVersion, PlatformWalletError>
where
    Fut: Future<Output = Result<u32, dash_sdk::Error>>,
{
    let network = network_version_now()
        .await
        .map_err(PlatformWalletError::Sdk)?;
    PlatformVersion::get(network).map_err(|_| {
        PlatformWalletError::NetworkProtocolVersionUnsupported {
            network,
            latest_supported: PlatformVersion::latest().protocol_version,
        }
    })
}

async fn refuse_uncreditable_addresses<Fut>(
    credited: &[&PlatformAddress],
    transition_type: StateTransitionType,
    sdk_version: &PlatformVersion,
    sends_core_lock: bool,
    network_version_now: impl FnOnce() -> Fut,
) -> Result<(), PlatformWalletError>
where
    Fut: Future<Output = Result<u32, dash_sdk::Error>>,
{
    refuse_unless_valid(validate_credited_address_types(
        credited.iter().copied(),
        sdk_version,
    ))?;
    if !sends_core_lock || !validity_depends_on_network_version(credited) {
        return Ok(());
    }
    let network_version = verified_network_version(network_version_now).await?;
    refuse_unless_valid(credited_addresses_at(
        credited,
        transition_type,
        network_version,
    ))
}

fn validity_depends_on_network_version(credited: &[&PlatformAddress]) -> bool {
    let lowest_known = PlatformVersion::first().protocol_version;
    credited.iter().any(|address| {
        address.initial_protocol_version() > lowest_known
            || PLATFORM_VERSIONS.iter().any(|platform_version| {
                !validate_credited_address_types([*address], platform_version).is_valid()
            })
    })
}

fn credited_addresses_at(
    credited: &[&PlatformAddress],
    transition_type: StateTransitionType,
    platform_version: &PlatformVersion,
) -> SimpleConsensusValidationResult {
    let protocol_version = platform_version.protocol_version;
    let not_yet_from = credited
        .iter()
        .map(|address| address.initial_protocol_version())
        .filter(|initial| *initial > protocol_version)
        .max();
    match not_yet_from {
        Some(required) => SimpleConsensusValidationResult::new_with_error(
            StateTransitionNotActiveError::new(
                transition_type.to_string(),
                protocol_version,
                required,
            )
            .into(),
        ),
        None => validate_credited_address_types(credited.iter().copied(), platform_version),
    }
}

fn refuse_unless_valid(result: SimpleConsensusValidationResult) -> Result<(), PlatformWalletError> {
    if result.is_valid() {
        Ok(())
    } else {
        Err(PlatformWalletError::Sdk(result.into()))
    }
}

// ---------------------------------------------------------------------------
// Payment class once a lock exists
// ---------------------------------------------------------------------------

/// Classify `error` at the end of a payment whose lock is `resumable` (`Some`
/// only for a tracked lock with `status.is_resumable()`).
///
/// Names `out_point` as held only when the error proves nothing reached
/// Platform (a `NotSent` refusal that doesn't refuse resume, or a `LockHeld`
/// naming this exact lock). With no resumable lock, strips any held lock.
pub(crate) fn hold_resumable_lock(
    error: PlatformWalletError,
    resumable: Option<OutPoint>,
) -> PlatformWalletError {
    let Some(out_point) = resumable else {
        return error.without_held_lock();
    };
    match error.payment_delivery() {
        PaymentDelivery::LockHeld(held) if held == out_point => error,
        PaymentDelivery::LockHeld(_) => error.without_held_lock(),
        PaymentDelivery::NotSent if !refuses_resume(&error) => {
            PlatformWalletError::PaymentAlreadyDispatched {
                held_lock: Some(out_point),
                source: Box::new(error),
            }
        }
        PaymentDelivery::NotSent | PaymentDelivery::MaybeSent => error,
    }
}

/// Diagnostic source for [`AssetLockManager::handoff_failure`] (`MaybeSent`, no held lock).
pub fn handoff_failure_source() -> PlatformWalletError {
    PlatformWalletError::AssetLockTransaction(
        "the asset lock's proof could not be handed back".into(),
    )
}

fn refuses_resume(error: &PlatformWalletError) -> bool {
    error.refuses_asset_lock_resume()
}

impl<B: TransactionBroadcaster + ?Sized> AssetLockManager<B> {
    /// Run a post-lock phase and classify any error via [`Self::funded_lock_error`].
    pub(crate) async fn with_funded_lock<T, Fut>(
        &self,
        out_point: Option<OutPoint>,
        phase: Fut,
    ) -> Result<T, PlatformWalletError>
    where
        Fut: Future<Output = Result<T, PlatformWalletError>>,
    {
        match Box::pin(phase).await {
            Ok(value) => Ok(value),
            Err(error) => Err(self.funded_lock_error(error, out_point).await),
        }
    }

    /// Classify an error occurring after a Core lock was broadcast or resumed:
    /// never `NotSent`; names the lock as held only while resumable.
    pub(crate) async fn funded_lock_error(
        &self,
        error: PlatformWalletError,
        out_point: Option<OutPoint>,
    ) -> PlatformWalletError {
        let resumable = match out_point {
            Some(out_point) => self.resumable_lock(&out_point).await,
            None => None,
        };
        hold_resumable_lock(error, resumable).after_dispatch()
    }

    /// Error when a built or resumed lock's proof could not be handed back to
    /// the host (`MaybeSent`, naming no lock).
    pub async fn handoff_failure(&self, out_point: OutPoint) -> PlatformWalletError {
        self.funded_lock_error(handoff_failure_source(), Some(out_point))
            .await
    }

    /// Resume-side classification: names the lock if still resumable on a
    /// pre-Platform refusal; keeps entry refusals in their own class.
    pub(crate) async fn resume_error(
        &self,
        error: PlatformWalletError,
        out_point: &OutPoint,
    ) -> PlatformWalletError {
        let resumable = self.resumable_lock(out_point).await;
        hold_resumable_lock(error, resumable)
    }

    async fn resumable_lock(&self, out_point: &OutPoint) -> Option<OutPoint> {
        match self.tracked_resume_metadata(out_point).await {
            Some((_, _, status, _)) if status.is_resumable() => Some(*out_point),
            _ => None,
        }
    }
}

// ---------------------------------------------------------------------------
// Resolver & end-to-end submission orchestration on AssetLockManager
// ---------------------------------------------------------------------------

impl<B: TransactionBroadcaster + ?Sized> AssetLockManager<B> {
    /// Consume a tracked asset lock after Platform accepted a transition and
    /// post-acceptance wallet state was persisted.
    ///
    /// Skips consumption when `!persisted` (logging an error) so a consumed
    /// lock is never paired with stale persisted wallet state.
    pub(crate) async fn consume_after_success(
        &self,
        out_point: Option<OutPoint>,
        persisted: bool,
        flow: &str,
    ) {
        let Some(out_point) = out_point else {
            return;
        };
        if !persisted {
            tracing::error!(
                outpoint = %out_point,
                flow,
                "post-acceptance state was not persisted; leaving asset lock unconsumed"
            );
            return;
        }
        match self.consume_asset_lock(&out_point).await {
            Ok(_) => {}
            Err(PlatformWalletError::WalletNotFound(_)) => {
                tracing::warn!(
                    outpoint = %out_point,
                    flow,
                    "consume_asset_lock: wallet removed before asset-lock cleanup"
                );
            }
            Err(error) => {
                tracing::error!(
                    outpoint = %out_point,
                    flow,
                    %error,
                    "consume_asset_lock failed after accepted transition"
                );
            }
        }
    }

    /// End-to-end funded execution: resolve funding (including IS-timeout
    /// ChainLock fallback), submit with CL-height retry and IS→CL fallback,
    /// reconcile already-consumed responses, run `on_accepted`, and consume
    /// the tracked lock when `on_accepted` reports durable persistence.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn execute_funded<AS, R, Out, F, SFut, Fin, FFut>(
        &self,
        funding: AssetLockFunding,
        funding_type: AssetLockFundingType,
        destination_index: u32,
        authority: ExistingLockAuthority,
        asset_lock_signer: &AS,
        settings: Option<PutSettings>,
        on_built: Option<&AssetLockBuiltObserver<'_>>,
        flow: &str,
        submit: F,
        on_accepted: Fin,
    ) -> Result<Out, PlatformWalletError>
    where
        AS: ExtendedPubKeySigner + Send + Sync,
        F: Fn(AssetLockProof, DerivationPath, Option<PutSettings>) -> SFut,
        SFut: Future<Output = Result<R, dash_sdk::Error>>,
        Fin: FnOnce(R) -> FFut,
        FFut: Future<Output = Result<(Out, bool), PlatformWalletError>>,
    {
        let ResolvedFunding {
            proof,
            path,
            tracked_out_point,
        } = match self
            .resolve_funding_with_authority(
                funding,
                funding_type,
                destination_index,
                None,
                authority,
                asset_lock_signer,
                on_built,
                |_| {},
            )
            .await?
        {
            FundingResolution::Resolved(resolved) => resolved,
            FundingResolution::IsTimeout { out_point } => {
                let (proof, path) = self
                    .resolve_chain_proof_after_is_timeout(&out_point, None)
                    .await?;
                ResolvedFunding {
                    proof,
                    path,
                    tracked_out_point: Some(out_point),
                }
            }
        };

        let accepted = self
            .with_funded_lock(tracked_out_point, async {
                let out_point = out_point_from_proof(&proof);
                let (result, effective_proof) = self
                    .submit_with_chain_lock_fallback(proof, settings, None, flow, |p, s| {
                        submit(p, path.clone(), s)
                    })
                    .await?;
                self.reconcile_asset_lock_submit_result(result, &out_point, &effective_proof, None)
                    .await
            })
            .await?;

        let (output, persisted) = on_accepted(accepted).await?;
        self.consume_after_success(tracked_out_point, persisted, flow)
            .await;
        Ok(output)
    }

    /// Normalize the result of an asset-lock-funded Platform submit.
    ///
    /// A matching unauthenticated `already consumed` consensus response
    /// attempts a bounded IS→CL upgrade (`None` defaults to
    /// [`RECONCILIATION_CHAIN_LOCK_TIMEOUT`]), records `RecoveredFromChain`
    /// when a ChainLock proof is available, and always returns
    /// [`PlatformWalletError::AssetLockAlreadyConsumed`].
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
                    // Best-effort evidence attachment: keep the typed code-24
                    // already-consumed error on any promotion failure.
                    Err(e) => {
                        tracing::warn!(
                            outpoint = %out_point,
                            error = %e,
                            timeout = ?bounded,
                            "could not obtain ChainLock proof for already-consumed report; \
                             reporting AssetLockAlreadyConsumed without retaining recovery state"
                        );
                        None
                    }
                }
            }
        };

        if let Some(chain_proof) = chain_proof {
            self.mark_asset_lock_consumption_unknown(out_point, chain_proof)
                .await
                .map_err(|e| e.after_dispatch().without_held_lock())?;
            tracing::warn!(
                outpoint = %out_point,
                "recorded unauthenticated already-consumed report as consumption unknown"
            );
        }

        Err(PlatformWalletError::AssetLockAlreadyConsumed(*out_point))
    }

    /// Submit `proof` with CL-height retry and automatic IS→CL fallback.
    ///
    /// Once any attempt may have reached a node, a later `NotSent` error is
    /// wrapped in `StateTransitionResultUnconfirmed` so callers never classify
    /// it as never dispatched. A rejected ChainLock proof's height is cleared
    /// off the tracked row via `invalidate_rejected_chain_proof`.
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
        let maybe_dispatched = AtomicBool::new(false);
        let attempt = |proof: AssetLockProof, settings: Option<PutSettings>| {
            let submitted = submit(proof, settings);
            let maybe_dispatched = &maybe_dispatched;
            async move {
                let result = Box::pin(submitted).await;
                if let Err(e) = &result {
                    if !matches!(sdk_payment_delivery(e), PaymentDelivery::NotSent) {
                        maybe_dispatched.store(true, Ordering::Relaxed);
                    }
                }
                result
            }
        };
        let (result, effective_proof) =
            match submit_with_cl_height_retry(settings, |s| attempt(proof.clone(), s)).await {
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
                        .await
                        .map_err(|e| e.after_dispatch().without_held_lock())?;
                    let result =
                        submit_with_cl_height_retry(settings, |s| attempt(chain_proof.clone(), s))
                            .await;
                    (result, chain_proof)
                }
                Err(e) => (Err(e), proof),
            };
        if let Err(e) = &result {
            self.invalidate_rejected_chain_proof(&out_point, &effective_proof, e)
                .await;
        }
        let result = result.map_err(|e| {
            if maybe_dispatched.load(Ordering::Relaxed)
                && matches!(sdk_payment_delivery(&e), PaymentDelivery::NotSent)
            {
                dash_sdk::Error::StateTransitionResultUnconfirmed(Box::new(e))
            } else {
                e
            }
        });
        Ok((result, effective_proof))
    }

    /// Upgrade an IS-timed-out lock to a persisted ChainLock proof and recover
    /// its credit-output derivation path.
    pub(crate) async fn resolve_chain_proof_after_is_timeout(
        &self,
        out_point: &OutPoint,
        cl_wait: Option<Duration>,
    ) -> Result<(AssetLockProof, DerivationPath), PlatformWalletError> {
        self.with_funded_lock(Some(*out_point), async {
            let chain_proof = self
                .upgrade_to_persisted_chain_lock_proof(out_point, cl_wait)
                .await?;
            let (_, path) = self.resume_asset_lock(out_point, cl_wait).await?;
            Ok((chain_proof, path))
        })
        .await
    }

    /// Resolve [`AssetLockFunding`] into a proof + path + tracked outpoint,
    /// turning IS-lock timeouts into [`FundingResolution::IsTimeout`].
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
        AS: ExtendedPubKeySigner + Send + Sync,
    {
        self.resolve_funding_observing_out_point(
            funding,
            funding_type,
            destination_index,
            shielded_recipient,
            asset_lock_signer,
            on_built,
            |_| {},
        )
        .await
    }

    /// Resolve funding under `RoleMatch` authority, reporting the outpoint once
    /// admitted for dispatch or validated for resume.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn resolve_funding_observing_out_point<AS>(
        &self,
        funding: AssetLockFunding,
        funding_type: AssetLockFundingType,
        destination_index: u32,
        shielded_recipient: Option<ShieldedRecipientRaw>,
        asset_lock_signer: &AS,
        on_built: Option<&AssetLockBuiltObserver<'_>>,
        on_out_point: impl FnOnce(OutPoint) + Send,
    ) -> Result<FundingResolution, PlatformWalletError>
    where
        AS: ExtendedPubKeySigner + Send + Sync,
    {
        self.resolve_funding_with_authority(
            funding,
            funding_type,
            destination_index,
            shielded_recipient,
            ExistingLockAuthority::RoleMatch,
            asset_lock_signer,
            on_built,
            on_out_point,
        )
        .await
    }

    /// Resolve funding with an explicit [`ExistingLockAuthority`] for existing
    /// locks; fresh-build variants ignore `authority`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn resolve_funding_with_authority<AS>(
        &self,
        funding: AssetLockFunding,
        funding_type: AssetLockFundingType,
        destination_index: u32,
        shielded_recipient: Option<ShieldedRecipientRaw>,
        authority: ExistingLockAuthority,
        asset_lock_signer: &AS,
        on_built: Option<&AssetLockBuiltObserver<'_>>,
        on_out_point: impl FnOnce(OutPoint) + Send,
    ) -> Result<FundingResolution, PlatformWalletError>
    where
        AS: ExtendedPubKeySigner + Send + Sync,
    {
        match funding {
            AssetLockFunding::FromWalletBalance {
                amount_duffs,
                account_index,
                max_fee_duffs,
            } => {
                let amount = match max_fee_duffs {
                    Some(max_fee_duffs) => AssetLockBuildAmount::ExactWithFeeCeiling {
                        amount_duffs,
                        max_fee_duffs,
                    },
                    None => AssetLockBuildAmount::Exact(amount_duffs),
                };
                map_build_outcome(
                    self.create_funded_asset_lock_proof_for(
                        AssetLockBuildRequest {
                            amount,
                            funding_sources: &ASSET_LOCK_FUNDING_SOURCES,
                            source_index: account_index,
                            funding_type,
                            identity_index: destination_index,
                            shielded_recipient,
                            signer: asset_lock_signer,
                            operation: None,
                            on_built,
                        },
                        on_out_point,
                    )
                    .await,
                )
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
                map_build_outcome(
                    self.create_wallet_drain_asset_lock_proof(
                        account_index,
                        minimum_lock_duffs,
                        funding_type,
                        destination_index,
                        shielded_recipient,
                        asset_lock_signer,
                        &operation,
                        on_built,
                        on_out_point,
                    )
                    .await,
                )
            }
            AssetLockFunding::DrainAccountBalance {
                account,
                minimum_lock_duffs,
            } => {
                let sources = [AccountTypePreference::from(account)];
                map_build_outcome(
                    self.create_funded_asset_lock_proof_for(
                        AssetLockBuildRequest {
                            amount: AssetLockBuildAmount::DrainAll { minimum_lock_duffs },
                            funding_sources: &sources,
                            source_index: account.account_index().get(),
                            funding_type,
                            identity_index: destination_index,
                            shielded_recipient,
                            signer: asset_lock_signer,
                            operation: None,
                            on_built,
                        },
                        on_out_point,
                    )
                    .await,
                )
            }
            AssetLockFunding::FromExistingAssetLock {
                out_point,
                consume_invitation_voucher,
            } => {
                let (actual_funding_type, actual_identity_index, status, _) = self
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
                let shielded_remainder = authorized_shielded_remainder_to_addresses(
                    actual_funding_type,
                    funding_type,
                    authority,
                ) && self.built_here_for_no_wallet_drain(&out_point).await;
                if !invitation_reclaim && !shielded_remainder {
                    validate_existing_asset_lock_role(
                        out_point,
                        funding_type,
                        destination_index,
                        actual_funding_type,
                        actual_identity_index,
                    )?;
                }
                on_out_point(out_point);
                map_build_outcome(
                    self.resume_asset_lock(&out_point, Some(Duration::from_secs(300)))
                        .await
                        .map(|(proof, path)| (proof, path, out_point)),
                )
            }
        }
    }
}

fn authorized_shielded_remainder_to_addresses(
    actual_funding_type: AssetLockFundingType,
    expected_funding_type: AssetLockFundingType,
    authority: ExistingLockAuthority,
) -> bool {
    authority == ExistingLockAuthority::ShieldedRemainderToAddresses
        && actual_funding_type == AssetLockFundingType::AssetLockShieldedAddressTopUp
        && expected_funding_type == AssetLockFundingType::AssetLockAddressTopUp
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

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use dashcore::InstantLock;
    use dpp::consensus::basic::identity::IdentityAssetLockTransactionOutPointAlreadyConsumedError;
    use dpp::consensus::basic::BasicError;
    use dpp::consensus::ConsensusError;
    use dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;
    use dpp::identity::state_transition::asset_lock_proof::InstantAssetLockProof;
    use key_wallet::account::account_type::StandardAccountType;
    use key_wallet::account::AccountType;
    use key_wallet::bip32::ChildIndex;
    use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
    use key_wallet::managed_account::transaction_record::{
        TransactionDirection, TransactionRecord,
    };
    use key_wallet::transaction_checking::{TransactionContext, TransactionType};
    use tokio::sync::Notify;

    use super::*;
    use crate::changeset::{
        ClientStartState, PersistenceCapabilities, PersistenceError, PersistenceErrorKind,
        PlatformWalletChangeSet, PlatformWalletPersistence,
    };
    use crate::test_support::doubles::{mock_testnet_sdk, ScriptedBroadcaster};
    use crate::test_support::{
        cold_mock_sdk_on_network_at, funded_wallet_manager, pinned_mock_sdk_on_network_at,
        DurabilityTestPersister, FlushAnswer, NoopTestPersister,
    };
    use crate::wallet::asset_lock::tracked::{AssetLockStatus, TrackedAssetLock};
    use crate::wallet::persister::WalletPersister;
    use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};

    const ALL_FUNDING_TYPES: [AssetLockFundingType; 6] = [
        AssetLockFundingType::IdentityRegistration,
        AssetLockFundingType::IdentityTopUp,
        AssetLockFundingType::IdentityTopUpNotBound,
        AssetLockFundingType::IdentityInvitation,
        AssetLockFundingType::AssetLockAddressTopUp,
        AssetLockFundingType::AssetLockShieldedAddressTopUp,
    ];

    fn every_address_type() -> [PlatformAddress; 4] {
        [
            PlatformAddress::P2pkh([1; 20]),
            PlatformAddress::P2sh([2; 20]),
            PlatformAddress::P2pqkh([3; 32]),
            PlatformAddress::P2pqsh([4; 32]),
        ]
    }

    fn consensus_refusal(refusal: &PlatformWalletError) -> &ConsensusError {
        match refusal.dispatched_source() {
            PlatformWalletError::Sdk(source) => source
                .consensus_error()
                .unwrap_or_else(|| panic!("expected consensus refusal, got {refusal:?}")),
            other => panic!("expected SDK consensus refusal, got {other:?}"),
        }
    }

    async fn decide_at(
        sdk_version: &PlatformVersion,
        credited: &[&PlatformAddress],
        network: Result<u32, dash_sdk::Error>,
    ) -> (Result<(), PlatformWalletError>, bool) {
        let asked = Cell::new(false);
        let result = refuse_uncreditable_addresses(
            credited,
            StateTransitionType::ShieldFromAssetLock,
            sdk_version,
            true,
            || {
                asked.set(true);
                async { network }
            },
        )
        .await;
        (result, asked.get())
    }

    async fn decide_at_14(
        credited: &[&PlatformAddress],
        network: Result<u32, dash_sdk::Error>,
    ) -> (Result<(), PlatformWalletError>, bool) {
        decide_at(
            PlatformVersion::get(14).expect("protocol version 14"),
            credited,
            network,
        )
        .await
    }

    struct FailingLookupPersister;

    impl PlatformWalletPersistence for FailingLookupPersister {
        fn store(&self, _: WalletId, _: PlatformWalletChangeSet) -> Result<(), PersistenceError> {
            Ok(())
        }
        fn flush(&self, _: WalletId) -> Result<(), PersistenceError> {
            Ok(())
        }
        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            Ok(ClientStartState::default())
        }
        fn get_core_tx_record(
            &self,
            _: WalletId,
            _: &dashcore::Txid,
        ) -> Result<Option<TransactionRecord>, PersistenceError> {
            Err(PersistenceError::LockPoisoned)
        }
    }

    struct OrchestrationFixture {
        manager: AssetLockManager<ScriptedBroadcaster>,
        wallet_manager:
            Arc<tokio::sync::RwLock<key_wallet_manager::WalletManager<PlatformWalletInfo>>>,
        wallet_id: WalletId,
        transaction: dashcore::Transaction,
        out_point: OutPoint,
        instant_proof: AssetLockProof,
    }

    impl OrchestrationFixture {
        async fn with_proofless_lock(sdk: dash_sdk::Sdk, status: AssetLockStatus) -> Self {
            let (wallet_manager, wallet_id, _gen, _signer) =
                funded_wallet_manager(StandardAccountType::BIP44Account).await;
            let manager = AssetLockManager::new(
                Arc::new(sdk),
                Arc::clone(&wallet_manager),
                wallet_id,
                Arc::new(Notify::new()),
                Arc::new(ScriptedBroadcaster::rejecting("rejected")),
                WalletPersister::new(wallet_id, Arc::new(NoopTestPersister)),
            );
            let transaction = dashcore::Transaction {
                version: 3,
                lock_time: 0,
                input: vec![],
                output: vec![],
                special_transaction_payload: None,
            };
            let out_point = OutPoint::new(transaction.txid(), 0);
            let instant_proof = AssetLockProof::Instant(InstantAssetLockProof::new(
                InstantLock::default(),
                transaction.clone(),
                0,
            ));
            wallet_manager
                .write()
                .await
                .get_wallet_info_mut(&wallet_id)
                .expect("wallet")
                .tracked_asset_locks
                .insert(
                    out_point,
                    TrackedAssetLock {
                        operation_id: None,
                        shielded_recipient: None,
                        out_point,
                        transaction: transaction.clone(),
                        account_index: 0,
                        funding_type: AssetLockFundingType::AssetLockAddressTopUp,
                        identity_index: 0,
                        amount: 1_000_000,
                        status,
                        proof: None,
                    },
                );
            Self {
                manager,
                wallet_manager,
                wallet_id,
                transaction,
                out_point,
                instant_proof,
            }
        }

        async fn instant_reconciliation(persistence: Arc<dyn PlatformWalletPersistence>) -> Self {
            let (wallet_manager, wallet_id, _gen, signer) =
                funded_wallet_manager(StandardAccountType::BIP44Account).await;
            let manager = AssetLockManager::new(
                Arc::new(mock_testnet_sdk()),
                Arc::clone(&wallet_manager),
                wallet_id,
                Arc::new(Notify::new()),
                Arc::new(ScriptedBroadcaster::rejecting("rejected")),
                WalletPersister::new(wallet_id, persistence),
            );
            let (transaction, _path) = manager
                .build_asset_lock_transaction(
                    1_000_000,
                    0,
                    AssetLockFundingType::IdentityRegistration,
                    0,
                    &signer,
                )
                .await
                .expect("build asset lock");
            let out_point = OutPoint::new(transaction.txid(), 0);
            let instant_proof = AssetLockProof::Instant(InstantAssetLockProof::new(
                InstantLock::default(),
                transaction.clone(),
                0,
            ));
            wallet_manager
                .write()
                .await
                .get_wallet_info_mut(&wallet_id)
                .expect("wallet")
                .tracked_asset_locks
                .insert(
                    out_point,
                    TrackedAssetLock {
                        operation_id: None,
                        shielded_recipient: None,
                        out_point,
                        transaction: transaction.clone(),
                        account_index: 0,
                        funding_type: AssetLockFundingType::IdentityRegistration,
                        identity_index: 0,
                        amount: 1_000_000,
                        status: AssetLockStatus::InstantSendLocked,
                        proof: Some(instant_proof.clone()),
                    },
                );
            Self {
                manager,
                wallet_manager,
                wallet_id,
                transaction,
                out_point,
                instant_proof,
            }
        }

        fn chain_proof(&self) -> AssetLockProof {
            AssetLockProof::Chain(ChainAssetLockProof {
                core_chain_locked_height: 42,
                out_point: self.out_point,
            })
        }

        async fn tracked_lock(&self) -> TrackedAssetLock {
            self.wallet_manager
                .read()
                .await
                .get_wallet_info(&self.wallet_id)
                .expect("wallet")
                .tracked_asset_locks
                .get(&self.out_point)
                .expect("tracked lock")
                .clone()
        }

        async fn insert_bip44_record(&self, context: TransactionContext) {
            let record = TransactionRecord::new(
                self.transaction.clone(),
                AccountType::Standard {
                    index: ChildIndex::ZERO,
                    standard_account_type: StandardAccountType::BIP44Account,
                },
                context,
                TransactionType::Standard,
                TransactionDirection::Outgoing,
                Vec::new(),
                Vec::new(),
                0,
            );
            self.wallet_manager
                .write()
                .await
                .get_wallet_info_mut(&self.wallet_id)
                .expect("wallet")
                .core_wallet
                .accounts
                .standard_bip44_accounts
                .get_mut(&ChildIndex::ZERO)
                .expect("bip44 0")
                .transactions_mut()
                .insert(self.out_point.txid, record);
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

    #[test]
    fn should_enforce_min_duffs_across_funding_variants() {
        let low = AssetLockFunding::FromWalletBalance {
            amount_duffs: 500,
            account_index: 0,
            max_fee_duffs: None,
        };
        assert!(matches!(
            low.enforce_min_duffs(1_000, false),
            Err(PlatformWalletError::AssetLockInsufficientFunds {
                available: 500,
                required: 1_000,
            })
        ));
        let ok = AssetLockFunding::FromWalletBalance {
            amount_duffs: 1_000,
            account_index: 0,
            max_fee_duffs: Some(100),
        }
        .enforce_min_duffs(1_000, false)
        .expect("exact floor admitted");
        assert!(matches!(
            ok,
            AssetLockFunding::FromWalletBalance {
                amount_duffs: 1_000,
                max_fee_duffs: Some(100),
                ..
            }
        ));

        let acct = AssetLockFundingAccount::Bip44 {
            account_index: ChildIndex::ZERO,
        };
        let clamped = AssetLockFunding::DrainAccountBalance {
            account: acct,
            minimum_lock_duffs: Some(500),
        }
        .enforce_min_duffs(1_000, false)
        .expect("drain account clamped");
        assert!(matches!(
            clamped,
            AssetLockFunding::DrainAccountBalance {
                minimum_lock_duffs: Some(1_000),
                ..
            }
        ));

        let drain_wallet = || AssetLockFunding::DrainWalletBalance {
            account_index: 0,
            minimum_lock_duffs: None,
            operation: Arc::new(AssetLockOperationContext::new([7u8; 16])),
        };
        assert!(matches!(
            drain_wallet().enforce_min_duffs(1_000, false),
            Err(PlatformWalletError::AssetLockTransaction(_))
        ));
        let allowed = drain_wallet()
            .enforce_min_duffs(1_000, true)
            .expect("drain wallet allowed for shielded");
        assert!(matches!(
            allowed,
            AssetLockFunding::DrainWalletBalance {
                minimum_lock_duffs: Some(1_000),
                ..
            }
        ));

        let existing = AssetLockFunding::FromExistingAssetLock {
            out_point: OutPoint::null(),
            consume_invitation_voucher: false,
        };
        assert!(matches!(
            existing.enforce_min_duffs(1_000, false),
            Ok(AssetLockFunding::FromExistingAssetLock { .. })
        ));
    }

    #[test]
    fn should_read_a_resume_refusal_through_the_payment_class_wrappers() {
        let consumed = || PlatformWalletError::AssetLockAlreadyConsumed(OutPoint::null());
        assert!(refuses_resume(&consumed()));
        assert!(refuses_resume(
            &PlatformWalletError::PaymentAlreadyDispatched {
                held_lock: None,
                source: Box::new(consumed()),
            }
        ));
        assert!(refuses_resume(
            &PlatformWalletError::RefusedBeforeDispatch {
                source: Box::new(consumed()),
            }
        ));
        assert!(!refuses_resume(&PlatformWalletError::WalletLocked));
    }

    #[test]
    fn should_depend_on_the_network_version_for_every_address_type_this_build_has() {
        for address in every_address_type() {
            assert!(
                validity_depends_on_network_version(&[&address]),
                "{address}"
            );
        }
        assert!(!validity_depends_on_network_version(&[]));
    }

    #[tokio::test]
    async fn should_ask_the_network_for_post_quantum_addresses_from_pinned_or_unpinned_sdk() {
        let latest = PlatformVersion::latest();
        for address in [
            PlatformAddress::P2pqkh([3; 32]),
            PlatformAddress::P2pqsh([4; 32]),
        ] {
            let from = address.initial_protocol_version();
            assert!(latest.protocol_version >= from);
            for sdk_ver in [latest, PlatformVersion::get(14).expect("v14")] {
                let (refused, asked) = decide_at(sdk_ver, &[&address], Ok(from - 1)).await;
                assert!(asked);
                match consensus_refusal(&refused.expect_err("type not active")) {
                    ConsensusError::BasicError(BasicError::StateTransitionNotActiveError(e)) => {
                        assert_eq!(e.state_transition_type(), "ShieldFromAssetLock");
                        assert_eq!(e.current_protocol_version(), from - 1);
                        assert_eq!(e.required_protocol_version(), from);
                    }
                    other => panic!("expected StateTransitionNotActiveError, got {other:?}"),
                }
                let (admitted, asked) = decide_at(sdk_ver, &[&address], Ok(from)).await;
                assert!(asked);
                admitted.expect("admitted at initial version");
            }
        }
    }

    #[tokio::test]
    async fn should_refuse_by_a_fresh_answer_showing_16_while_a_probe_hold_covers_15() {
        let sdk = cold_mock_sdk_on_network_at(15);
        assert!(sdk.network_proven_below(16).await.expect("mock answers"));
        let p2pkh = PlatformAddress::P2pkh([1; 20]);

        let (refused, asked) = decide_at_14(&[&p2pkh], Ok(16)).await;
        assert!(asked);
        assert!(matches!(
            consensus_refusal(&refused.expect_err("16 refuses P2PKH")),
            ConsensusError::BasicError(BasicError::DeprecatedPlatformAddressTypeError(e))
                if e.address() == &p2pkh
        ));
        decide_at_14(&[&p2pkh], Ok(15))
            .await
            .0
            .expect("15 admits P2PKH");
    }

    #[tokio::test]
    async fn should_refuse_with_the_typed_sdk_error_when_the_network_version_cannot_be_read() {
        let p2pkh = PlatformAddress::P2pkh([1; 20]);
        let fresh = AssetLockFunding::FromWalletBalance {
            amount_duffs: 1,
            account_index: 0,
            max_fee_duffs: None,
        };

        let (failed, _) = decide_at_14(
            &[&p2pkh],
            Err(dash_sdk::Error::Generic("connection refused".into())),
        )
        .await;
        let failed = fresh.refused_before_funding(failed.expect_err("sdk error"));
        assert_eq!(failed.payment_delivery(), PaymentDelivery::NotSent);
        assert!(matches!(
            failed.dispatched_source(),
            PlatformWalletError::Sdk(dash_sdk::Error::Generic(r)) if r == "connection refused"
        ));

        let latest = PlatformVersion::latest().protocol_version;
        let (unknown, _) = decide_at_14(&[&p2pkh], Ok(latest + 1)).await;
        let unknown = fresh.refused_before_funding(unknown.expect_err("unsupported version"));
        assert_eq!(unknown.payment_delivery(), PaymentDelivery::NotSent);
        assert!(matches!(
            unknown.dispatched_source(),
            PlatformWalletError::NetworkProtocolVersionUnsupported { network, .. }
                if *network == latest + 1
        ));
    }

    #[tokio::test]
    async fn should_ask_the_network_only_when_a_core_lock_may_be_sent_for_a_request_crediting_an_address(
    ) {
        let p2pkh = PlatformAddress::P2pkh([1; 20]);
        let p2pqkh = PlatformAddress::P2pqkh([3; 32]);
        let at_latest = PlatformVersion::latest();
        let at_14 = PlatformVersion::get(14).expect("v14");
        let cases: [(&[&PlatformAddress], &PlatformVersion, bool, bool); 6] = [
            (&[&p2pkh], at_14, false, false),
            (&[&p2pqkh], at_latest, false, false),
            (&[&p2pkh], at_latest, false, true),
            (&[&p2pkh], at_latest, true, true),
            (&[], at_14, true, false),
            (&[], at_latest, true, false),
        ];
        for (credited, sdk_version, sends_core_lock, expect_refused) in cases {
            let asked = Cell::new(false);
            let result = refuse_uncreditable_addresses(
                credited,
                StateTransitionType::AddressFundingFromAssetLock,
                sdk_version,
                sends_core_lock,
                || {
                    asked.set(true);
                    async { Ok::<u32, dash_sdk::Error>(sdk_version.protocol_version) }
                },
            )
            .await;
            assert!(!asked.get());
            assert_eq!(result.is_err(), expect_refused);
        }
    }

    #[test]
    fn should_class_a_refusal_before_funding_by_whether_the_lock_may_have_been_sent() {
        let fresh = AssetLockFunding::FromWalletBalance {
            amount_duffs: 1,
            account_index: 0,
            max_fee_duffs: None,
        };
        let resume = AssetLockFunding::FromExistingAssetLock {
            out_point: OutPoint::null(),
            consume_invitation_voucher: false,
        };
        let errors = || {
            [
                PlatformWalletError::NetworkProtocolVersionUnsupported {
                    network: 99,
                    latest_supported: 16,
                },
                PlatformWalletError::Sdk(dash_sdk::Error::Generic("down".into())),
            ]
        };
        for refusal in errors() {
            assert_eq!(
                fresh.refused_before_funding(refusal).payment_delivery(),
                PaymentDelivery::NotSent
            );
        }
        for refusal in errors() {
            let rendered = format!("{refusal:?}");
            let refused = resume.refused_before_funding(refusal);
            assert_eq!(refused.payment_delivery(), PaymentDelivery::MaybeSent);
            assert_eq!(refused.held_asset_lock(), None);
            assert_eq!(format!("{:?}", refused.dispatched_source()), rendered);
        }
    }

    #[test]
    fn existing_lock_role_and_authority_checks() {
        let op = OutPoint::null();
        assert!(validate_existing_asset_lock_role(
            op,
            AssetLockFundingType::IdentityRegistration,
            7,
            AssetLockFundingType::IdentityRegistration,
            7,
        )
        .is_ok());
        for (exp_t, exp_i, act_t, act_i) in [
            (
                AssetLockFundingType::IdentityRegistration,
                7,
                AssetLockFundingType::IdentityRegistration,
                8,
            ),
            (
                AssetLockFundingType::IdentityRegistration,
                7,
                AssetLockFundingType::IdentityTopUp,
                7,
            ),
            (
                AssetLockFundingType::IdentityRegistration,
                0,
                AssetLockFundingType::IdentityInvitation,
                0,
            ),
            (
                AssetLockFundingType::IdentityTopUp,
                11,
                AssetLockFundingType::IdentityTopUp,
                12,
            ),
        ] {
            assert!(matches!(
                validate_existing_asset_lock_role(op, exp_t, exp_i, act_t, act_i),
                Err(PlatformWalletError::AssetLockFundingMismatch { .. })
            ));
        }
        assert!(validate_existing_asset_lock_role(
            op,
            AssetLockFundingType::IdentityTopUp,
            11,
            AssetLockFundingType::IdentityTopUp,
            11,
        )
        .is_ok());
        assert!(validate_existing_asset_lock_role(
            op,
            AssetLockFundingType::IdentityTopUp,
            11,
            AssetLockFundingType::IdentityTopUpNotBound,
            999,
        )
        .is_ok());

        for expected in ALL_FUNDING_TYPES {
            for actual in ALL_FUNDING_TYPES {
                let pair = expected == AssetLockFundingType::AssetLockAddressTopUp
                    && actual == AssetLockFundingType::AssetLockShieldedAddressTopUp;
                assert_eq!(
                    authorized_shielded_remainder_to_addresses(
                        actual,
                        expected,
                        ExistingLockAuthority::ShieldedRemainderToAddresses,
                    ),
                    pair
                );
                assert!(!authorized_shielded_remainder_to_addresses(
                    actual,
                    expected,
                    ExistingLockAuthority::RoleMatch,
                ));
            }
        }

        for expected in [
            AssetLockFundingType::IdentityRegistration,
            AssetLockFundingType::IdentityTopUp,
        ] {
            assert!(authorized_invitation_reclaim(
                AssetLockFundingType::IdentityInvitation,
                expected,
                true,
            ));
            assert!(!authorized_invitation_reclaim(
                AssetLockFundingType::IdentityInvitation,
                expected,
                false,
            ));
        }
        assert!(!authorized_invitation_reclaim(
            AssetLockFundingType::IdentityInvitation,
            AssetLockFundingType::AssetLockAddressTopUp,
            true,
        ));
        assert!(!authorized_invitation_reclaim(
            AssetLockFundingType::IdentityRegistration,
            AssetLockFundingType::IdentityRegistration,
            true,
        ));
    }

    #[tokio::test]
    async fn should_give_the_amount_of_a_lock_only_while_a_resume_would_relay_it_unproven() {
        for (status, expected) in [
            (AssetLockStatus::Built, Some(1_000_000)),
            (AssetLockStatus::Broadcast, Some(1_000_000)),
            (AssetLockStatus::InstantSendLocked, None),
            (AssetLockStatus::ChainLocked, None),
            (AssetLockStatus::RecoveredFromChain, None),
            (AssetLockStatus::Consumed, None),
        ] {
            let ctx = OrchestrationFixture::with_proofless_lock(mock_testnet_sdk(), status).await;
            assert_eq!(
                ctx.manager
                    .amount_of_a_lock_a_resume_would_send(&ctx.out_point)
                    .await,
                expected
            );
        }

        for status in [AssetLockStatus::Built, AssetLockStatus::Broadcast] {
            let ctx =
                OrchestrationFixture::instant_reconciliation(Arc::new(NoopTestPersister)).await;
            ctx.insert_bip44_record(TransactionContext::InstantSend(InstantLock::default()))
                .await;
            {
                let mut wm = ctx.wallet_manager.write().await;
                let lock = wm
                    .get_wallet_info_mut(&ctx.wallet_id)
                    .expect("wallet")
                    .tracked_asset_locks
                    .get_mut(&ctx.out_point)
                    .expect("lock");
                lock.status = status;
                lock.proof = None;
            }
            assert_eq!(
                ctx.manager
                    .amount_of_a_lock_a_resume_would_send(&ctx.out_point)
                    .await,
                None
            );
        }
    }

    #[tokio::test]
    async fn should_refuse_a_resume_only_while_it_may_still_send_its_core_lock() {
        let p2pkh = PlatformAddress::P2pkh([1; 20]);
        for (status, may_send) in [
            (AssetLockStatus::Built, true),
            (AssetLockStatus::Broadcast, true),
            (AssetLockStatus::InstantSendLocked, false),
            (AssetLockStatus::ChainLocked, false),
            (AssetLockStatus::RecoveredFromChain, false),
            (AssetLockStatus::Consumed, false),
        ] {
            for network in [15, 16] {
                let ctx = OrchestrationFixture::with_proofless_lock(
                    cold_mock_sdk_on_network_at(network),
                    status.clone(),
                )
                .await;
                let resume = AssetLockFunding::FromExistingAssetLock {
                    out_point: ctx.out_point,
                    consume_invitation_voucher: false,
                };
                let result = ctx
                    .manager
                    .refuse_uncreditable_addresses_before_funding(
                        &resume,
                        StateTransitionType::AddressFundingFromAssetLock,
                        [&p2pkh],
                    )
                    .await;
                if may_send && network == 16 {
                    let refused = result.expect_err("refused at 16");
                    assert!(matches!(
                        consensus_refusal(&refused),
                        ConsensusError::BasicError(
                            BasicError::DeprecatedPlatformAddressTypeError(e)
                        ) if e.address() == &p2pkh
                    ));
                    assert_eq!(refused.payment_delivery(), PaymentDelivery::MaybeSent);
                    assert_eq!(refused.held_asset_lock(), None);
                } else {
                    result.expect("admitted");
                }
                assert_eq!(ctx.tracked_lock().await.status, status);
            }
        }
    }

    #[tokio::test]
    async fn should_refuse_a_fresh_lock_for_a_post_quantum_address_from_a_pinned_sdk_on_a_network_at_15(
    ) {
        let address = PlatformAddress::P2pqkh([3; 32]);
        let fresh = AssetLockFunding::FromWalletBalance {
            amount_duffs: 1,
            account_index: 0,
            max_fee_duffs: None,
        };
        for network in [15, 16] {
            let ctx = OrchestrationFixture::with_proofless_lock(
                pinned_mock_sdk_on_network_at(network),
                AssetLockStatus::Built,
            )
            .await;
            let result = ctx
                .manager
                .refuse_uncreditable_addresses_before_funding(
                    &fresh,
                    StateTransitionType::AddressFundingFromAssetLock,
                    [&address],
                )
                .await;
            if network == 15 {
                let refused = result.expect_err("network 15 lacks P2PQKH");
                assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
                assert!(matches!(
                    consensus_refusal(&refused),
                    ConsensusError::BasicError(BasicError::StateTransitionNotActiveError(e))
                        if e.current_protocol_version() == 15
                ));
            } else {
                result.expect("network 16 admits P2PQKH");
            }
        }
    }

    #[tokio::test]
    async fn should_respect_durability_rollback_rules_for_consumption_unknown_marker() {
        // 1. Dropped by another flush -> rolls back.
        let p = Arc::new(DurabilityTestPersister::buffered(
            PersistenceCapabilities::ASSET_LOCK_RECONCILIATION,
        ));
        let ctx = OrchestrationFixture::instant_reconciliation(Arc::clone(&p) as _).await;
        p.answer_flushes_with(FlushAnswer::FindsTheBufferDropped);
        assert!(matches!(
            ctx.manager
                .mark_asset_lock_consumption_unknown(&ctx.out_point, ctx.chain_proof())
                .await,
            Err(PlatformWalletError::Persistence(_))
        ));
        let lock = ctx.tracked_lock().await;
        assert_eq!(lock.status, AssetLockStatus::InstantSendLocked);
        assert_eq!(lock.proof, Some(ctx.instant_proof.clone()));

        // 2. Fatal flush failure -> rolls back.
        let p = Arc::new(DurabilityTestPersister::buffered(
            PersistenceCapabilities::ASSET_LOCK_RECONCILIATION,
        ));
        let ctx = OrchestrationFixture::instant_reconciliation(Arc::clone(&p) as _).await;
        p.answer_flushes_with(FlushAnswer::Fails(PersistenceErrorKind::Fatal));
        assert!(matches!(
            ctx.manager
                .mark_asset_lock_consumption_unknown(&ctx.out_point, ctx.chain_proof())
                .await,
            Err(PlatformWalletError::Persistence(_))
        ));
        assert_eq!(
            ctx.tracked_lock().await.status,
            AssetLockStatus::InstantSendLocked
        );

        // 3. Transient flush failure -> keeps RecoveredFromChain in memory.
        let p = Arc::new(DurabilityTestPersister::buffered(
            PersistenceCapabilities::ASSET_LOCK_RECONCILIATION,
        ));
        let ctx = OrchestrationFixture::instant_reconciliation(Arc::clone(&p) as _).await;
        p.answer_flushes_with(FlushAnswer::Fails(PersistenceErrorKind::Transient));
        let cp = ctx.chain_proof();
        assert!(matches!(
            ctx.manager
                .mark_asset_lock_consumption_unknown(&ctx.out_point, cp.clone())
                .await,
            Err(PlatformWalletError::Persistence(_))
        ));
        let lock = ctx.tracked_lock().await;
        assert_eq!(lock.status, AssetLockStatus::RecoveredFromChain);
        assert_eq!(lock.proof, Some(cp));

        // 4. One-step refusal before staging (even transient) -> rolls back.
        let p = Arc::new(DurabilityTestPersister::one_step(
            PersistenceCapabilities::ASSET_LOCK_RECONCILIATION,
        ));
        let ctx = OrchestrationFixture::instant_reconciliation(Arc::clone(&p) as _).await;
        p.refuse_before_staging_with(PersistenceErrorKind::Transient);
        assert!(matches!(
            ctx.manager
                .mark_asset_lock_consumption_unknown(&ctx.out_point, ctx.chain_proof())
                .await,
            Err(PlatformWalletError::Persistence(_))
        ));
        let lock = ctx.tracked_lock().await;
        assert_eq!(lock.status, AssetLockStatus::InstantSendLocked);
        assert_eq!(lock.proof, Some(ctx.instant_proof.clone()));

        // 5. Inline commit: flush notification failure reports Err but keeps RecoveredFromChain.
        let p = Arc::new(DurabilityTestPersister::inline(
            PersistenceCapabilities::ASSET_LOCK_RECONCILIATION,
        ));
        let ctx = OrchestrationFixture::instant_reconciliation(Arc::clone(&p) as _).await;
        let flushes_before = p.flush_count();
        p.answer_flushes_with(FlushAnswer::Fails(PersistenceErrorKind::Fatal));
        assert!(matches!(
            ctx.manager
                .mark_asset_lock_consumption_unknown(&ctx.out_point, ctx.chain_proof())
                .await,
            Err(PlatformWalletError::Persistence(_))
        ));
        assert_eq!(p.flush_count(), flushes_before + 1);
        assert_eq!(
            ctx.tracked_lock().await.status,
            AssetLockStatus::RecoveredFromChain
        );
    }

    #[tokio::test]
    async fn should_name_no_lock_after_platform_evidence_of_a_spend() {
        let ctx =
            OrchestrationFixture::instant_reconciliation(Arc::new(FailingLookupPersister)).await;
        let cp = ctx.chain_proof();
        let unrecorded = ctx
            .manager
            .reconcile_asset_lock_submit_result::<()>(
                Err(already_consumed_error(ctx.out_point)),
                &ctx.out_point,
                &cp,
                None,
            )
            .await
            .expect_err("cannot record");
        assert!(matches!(
            unrecorded.dispatched_source(),
            PlatformWalletError::Persistence(_)
        ));
        let unconfirmed = ctx
            .manager
            .reconcile_asset_lock_submit_result::<()>(
                Err(dash_sdk::Error::StateTransitionResultUnconfirmed(Box::new(
                    dash_sdk::Error::Generic("no proof".into()),
                ))),
                &ctx.out_point,
                &cp,
                None,
            )
            .await
            .expect_err("unconfirmed");

        for error in [unrecorded, unconfirmed] {
            let seam = ctx
                .manager
                .funded_lock_error(error, Some(ctx.out_point))
                .await;
            assert_eq!(seam.payment_delivery(), PaymentDelivery::MaybeSent);
            assert_eq!(seam.held_asset_lock(), None);
        }
    }

    async fn assert_downgraded_to_already_consumed(ctx: &OrchestrationFixture) {
        let error = ctx
            .manager
            .reconcile_asset_lock_submit_result::<()>(
                Err(already_consumed_error(ctx.out_point)),
                &ctx.out_point,
                &ctx.instant_proof,
                None,
            )
            .await
            .expect_err("already consumed");
        assert!(matches!(
            error,
            PlatformWalletError::AssetLockAlreadyConsumed(actual) if actual == ctx.out_point
        ));
        let lock = ctx.tracked_lock().await;
        assert_eq!(lock.status, AssetLockStatus::InstantSendLocked);
        assert_eq!(lock.proof, Some(ctx.instant_proof.clone()));
    }

    #[tokio::test(start_paused = true)]
    async fn already_consumed_reconciliation_terminates_without_a_chainlock() {
        let ctx = OrchestrationFixture::instant_reconciliation(Arc::new(NoopTestPersister)).await;
        ctx.insert_bip44_record(TransactionContext::Mempool).await;

        let err = ctx
            .manager
            .upgrade_to_chain_lock_proof(&ctx.out_point, Some(RECONCILIATION_CHAIN_LOCK_TIMEOUT))
            .await
            .expect_err("times out");
        assert!(matches!(
            err,
            PlatformWalletError::FinalityTimeout(actual) if actual == ctx.out_point
        ));
        assert_downgraded_to_already_consumed(&ctx).await;
    }

    #[tokio::test(start_paused = true)]
    async fn already_consumed_reconciliation_downgrades_non_timeout_promotion_failure() {
        let ctx =
            OrchestrationFixture::instant_reconciliation(Arc::new(FailingLookupPersister)).await;
        let err = ctx
            .manager
            .upgrade_to_chain_lock_proof(&ctx.out_point, Some(RECONCILIATION_CHAIN_LOCK_TIMEOUT))
            .await
            .expect_err("lookup fails");
        assert!(matches!(err, PlatformWalletError::AssetLockProofWait(_)));
        assert_downgraded_to_already_consumed(&ctx).await;
    }

    #[tokio::test]
    async fn should_consume_after_success_only_when_persisted() {
        let ctx = OrchestrationFixture::instant_reconciliation(Arc::new(NoopTestPersister)).await;
        ctx.manager
            .consume_after_success(Some(ctx.out_point), false, "test")
            .await;
        assert_eq!(
            ctx.tracked_lock().await.status,
            AssetLockStatus::InstantSendLocked
        );

        ctx.manager
            .consume_after_success(Some(ctx.out_point), true, "test")
            .await;
        assert_eq!(ctx.tracked_lock().await.status, AssetLockStatus::Consumed);
    }
}
