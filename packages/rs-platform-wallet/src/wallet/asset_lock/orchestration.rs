//! Submission-side orchestration shared across asset-lock-funded
//! flows (identity registration, identity top-up, platform-address
//! funding, and shielded funding).

use crate::WalletResult;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use crate::changeset::{AssetLockRecipient, PlatformAddressRecipients};
use dashcore::OutPoint;
use dpp::address_funds::{validate_credited_address_types, PlatformAddress};
use dpp::consensus::basic::state_transition::StateTransitionNotActiveError;
use dpp::consensus::basic::BasicError;
use dpp::consensus::ConsensusError;
use dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;
use dpp::prelude::{AssetLockProof, Identifier};
use dpp::state_transition::StateTransitionType;
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::{PlatformVersion, PLATFORM_VERSIONS};
use key_wallet::bip32::DerivationPath;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;

use dash_sdk::platform::transition::asset_lock_submission::chain_lock_proof_covers_archive_shortfall;
pub(crate) use dash_sdk::platform::transition::asset_lock_submission::{
    needs_chain_lock_proof, submit_with_cl_height_retry,
};
use dash_sdk::platform::transition::put_settings::PutSettings;
use dash_sdk::platform::types::identity_with_keys::fetch_large_identity;

use crate::broadcaster::TransactionBroadcaster;
use crate::error::{is_asset_lock_already_consumed, sdk_payment_delivery, PlatformWalletError};
use crate::manager::txo_reconcile::txo_reconcile_wallet_gate;
use crate::outbox::kind::IdentityCreateOrigin;
use crate::wallet::asset_lock::lock_signatures::LockSignatures;
use crate::wallet::asset_lock::manager::AssetLockManager;
use crate::wallet::asset_lock::registration_slot::{refuse_a_used_slot, registration_slot};
use crate::wallet::asset_lock::sync::locate::Located;
use crate::wallet::asset_lock::sync::tracking::TrackedResumeMetadata;
use crate::wallet::asset_lock::tracked::AssetLockStatus;
use crate::wallet::asset_lock::unfinished::{LockReconciliation, NewLockAdmission};
use crate::wallet::asset_lock::unsent_locks::{new_identity_minimum_duffs, was_sent};
use crate::wallet::asset_lock::AssetLockOperationContext;
use crate::wallet::platform_addresses::funds_address_type;
use crate::PaymentDelivery;

use super::build::{AssetLockBuildAmount, AssetLockBuiltObserver};

#[cfg(feature = "shielded")]
pub(crate) const CL_FALLBACK_TIMEOUT: Duration = Duration::from_secs(180);

pub(crate) const RECONCILIATION_CHAIN_LOCK_TIMEOUT: Duration = Duration::from_secs(180);

pub(crate) const UNCONFIRMED_BROADCAST_PROOF_TIMEOUT: Duration = Duration::from_secs(180);

/// How to source the asset lock funding for an asset-lock-funded Platform operation (identity
/// registration, identity top-up, platform-address funding).
#[derive(Debug, Clone)]
pub enum AssetLockFunding {
    /// Build an asset lock from wallet UTXOs for the given amount.
    ///
    /// The caller passes the `AssetLockFundingType` into the resolver to select which BIP44
    /// derivation family is used for the credit-output key:
    ///
    /// - `IdentityRegistration` — for identity register flows
    /// - `IdentityTopUp` — for identity top-up flows
    /// - `AssetLockAddressTopUp` — for platform-address funding flows
    /// - others — see [`AssetLockFundingType`]
    ///
    /// Funding is POOLED across `ASSET_LOCK_FUNDING_SOURCES`: coin selection draws from the union
    /// of the BIP44 and BIP32 accounts at `account_index` and every DashPay contact-receiving
    /// account, so the lock does not need its whole amount sitting in one account. Change returns
    /// to BIP44, the first source. Sources this wallet has nothing for are skipped.
    ///
    /// CoinJoin is deliberately not in that set — spending mixed outputs alongside transparent ones
    /// links them and undoes the mixing — so CoinJoin funding still exists solely as the
    /// whole-balance [`AssetLockFunding::DrainAccountBalance`] form (those accounts also have no
    /// change semantics).
    FromWalletBalance {
        /// Amount to lock (in duffs).
        amount_duffs: u64,
        /// Index addressing the standard (BIP44/BIP32) families of the
        /// pooled source set. DashPay contact-receiving accounts span
        /// their own indices and are pooled in regardless.
        account_index: u32,
        /// Highest Core miner fee the lock may pay, in duffs: the fee the
        /// user approved. A selection that would pay more is refused before
        /// anything is tracked or broadcast
        /// ([`PlatformWalletError::AssetLockFeeAboveCeiling`]). `None` builds
        /// at whatever fee the selection pays.
        max_fee_duffs: Option<u64>,
    },

    /// Drain all ordinary pooled funding sources without creating change.
    /// The operation context preserves the exact outpoint on errors and panics.
    DrainWalletBalance {
        account_index: u32,
        minimum_lock_duffs: Option<u64>,
        /// Minimum net payout confirmed by the caller, in credits after all shield fees.
        minimum_recipient_credits: Option<u64>,
        operation: Arc<AssetLockOperationContext>,
    },

    /// Build an asset lock that drains a funding account's whole balance:
    /// every final UTXO of `account` is consumed and the lock value is
    /// `Σ inputs − fee`, computed by the key-wallet builder.
    ///
    /// This is the CoinJoin → Shielded path: mixed coins fund the asset lock directly (CoinJoin
    /// funding is drain-only — those accounts have no change semantics), so they never hop through
    /// a transparent BIP44 address. A `Bip44` account is also accepted for a whole-balance BIP44
    /// lock.
    DrainAccountBalance {
        /// The account family + index to drain.
        account:
            key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingAccount,
        /// Floor on the drained lock value, enforced against the BUILT
        /// payload before tracking/broadcast (see
        /// [`AssetLockBuildAmount::DrainAll`]); an undersized build is
        /// abandoned with nothing on the wire. `None` skips the check.
        ///
        /// [`AssetLockBuildAmount::DrainAll`]: super::build::AssetLockBuildAmount::DrainAll
        minimum_lock_duffs: Option<u64>,
    },

    /// Resume from a tracked asset lock identified by its outpoint
    /// (txid + output index).
    ///
    /// The asset lock must already be tracked by the [`AssetLockManager`]. The manager resumes from
    /// whatever stage the lock is at (built, broadcast, IS-locked, or chain-locked) and re-derives
    /// the credit-output derivation path; the signer-driven submission path then passes that path
    /// back to the same signer when constructing the consuming state transition.
    FromExistingAssetLock {
        /// The outpoint identifying the tracked asset lock (txid + output index).
        out_point: OutPoint,
        /// Explicit authorization to consume an [`AssetLockFundingType::IdentityInvitation`]-typed
        /// lock — a DashPay invitation **bearer voucher** whose key was exported into a shared
        /// link. Only the invitation reclaim flow sets this; every generic resume/top-up path
        /// leaves it `false` and is refused invitation locks by the resolver, so a voucher can
        /// never be silently consumed into an unrelated local identity (which would invalidate the
        /// invitee's already-shared claim).
        consume_invitation_voucher: bool,
    },
}

impl AssetLockFunding {
    /// `error`, refusing a request before this funding was resolved, with the delivery class
    /// that fits it: for a lock the call would build (every variant but
    /// [`Self::FromExistingAssetLock`]) nothing was built or sent, so it is
    /// [`PlatformWalletError::RefusedBeforeDispatch`] (`NotSent`); a resumed lock may have been
    /// sent or used by an earlier attempt, so its refusal keeps its own, conservative class,
    /// and is never `NotSent` ([`PlatformWalletError::after_dispatch`]): this attempt not
    /// sending proves nothing about the earlier ones. The lock stays tracked as it was.
    pub(crate) fn refused_before_funding(&self, error: PlatformWalletError) -> PlatformWalletError {
        match self {
            Self::FromWalletBalance { .. }
            | Self::DrainWalletBalance { .. }
            | Self::DrainAccountBalance { .. } => error.before_dispatch(),
            Self::FromExistingAssetLock { .. } => error.after_dispatch(),
        }
    }

    /// The tracked lock this funding resumes.
    pub(crate) fn resumed_lock(&self) -> Option<OutPoint> {
        match self {
            Self::FromExistingAssetLock { out_point, .. } => Some(*out_point),
            Self::FromWalletBalance { .. }
            | Self::DrainWalletBalance { .. }
            | Self::DrainAccountBalance { .. } => None,
        }
    }

    /// Whether this funding builds and pays for a new lock.
    pub(crate) fn funds_a_new_lock(&self) -> bool {
        match self {
            Self::FromWalletBalance { .. }
            | Self::DrainWalletBalance { .. }
            | Self::DrainAccountBalance { .. } => true,
            Self::FromExistingAssetLock { .. } => false,
        }
    }
}

/// Crate-private authority a caller holds over a tracked lock whose funding role differs from the
/// operation about to consume it. Not part of [`AssetLockFunding`] so the public enum and every
/// FFI/JNI caller keep their shape; only crate entry points that opt in by function name pass
/// anything but [`ExistingLockAuthority::RoleMatch`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExistingLockAuthority {
    /// The tracked role must satisfy `validate_existing_asset_lock_role`
    /// (or the explicit invitation-reclaim authorization).
    RoleMatch,
    /// Additionally admits an `AssetLockShieldedAddressTopUp` lock consumed
    /// as an `AssetLockAddressTopUp`: recovering the remaining credit value
    /// Platform left on a shielded-funding lock into Platform addresses.
    ShieldedRemainderToAddresses,
    /// [`Self::RoleMatch`] for a resume to the Platform-address recipients the
    /// caller read from the lock's own row. Unlike an external funding that
    /// names its own payees, the row the resume claims must still record
    /// exactly these recipients: a row recreated at the outpoint by an owned
    /// funding records none, and its funds must not go to the old payees. The
    /// refund of a payment the network can no longer make holds it too, for
    /// the recorded recipients the user confirmed will not be paid.
    RecordedPlatformAddressRecipients,
}

/// Outcome of resolving an [`AssetLockFunding`] to a concrete
/// asset-lock proof + derivation path.
pub(crate) struct ResolvedFunding {
    pub(crate) proof: AssetLockProof,
    pub(crate) path: DerivationPath,
    pub(crate) tracked_out_point: Option<OutPoint>,
}

/// Outcome of [`AssetLockManager::resolve_funding_with_is_timeout_fallback`]: either a
/// fully-resolved funding triple, or an IS-timeout that the caller can convert to a ChainLock retry
/// using the recovered outpoint.
pub(crate) enum FundingResolution {
    Resolved(ResolvedFunding),
    /// IS-lock didn't propagate within the asset-lock manager's wait window. The outpoint of the
    /// tracked-but-unproven lock is surfaced so the caller can drive an
    /// `upgrade_to_chain_lock_proof` retry without re-walking the tracked-asset-lock map.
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
    pub(crate) async fn refuse_uncreditable_addresses_before_funding<'a>(
        &self,
        funding: &AssetLockFunding,
        transition_type: StateTransitionType,
        credited_addresses: impl IntoIterator<Item = &'a PlatformAddress>,
    ) -> WalletResult<()> {
        let credited: Vec<&PlatformAddress> = credited_addresses.into_iter().collect();
        let sends_core_lock = self.may_send_core_lock(funding).await;
        refuse_uncreditable_addresses(
            &credited,
            transition_type,
            self.core.sdk.version(),
            sends_core_lock,
            || self.core.sdk.network_protocol_version_now(),
        )
        .await
        .map_err(|error| funding.refused_before_funding(error))
    }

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

    /// The amount, in duffs, the tracked lock at `out_point` was built to lock, when resuming it
    /// would relay its Core transaction with no finality proof: its row still needs a send
    /// ([`Self::status_needing_a_send`], `Built` or `Broadcast`, the rows
    /// [`Self::resume_asset_lock`] sends from), and its record does not already prove the
    /// transaction final (the local probe the resume starts with, which never waits). Whether an
    /// earlier attempt sent it does not matter: a `Broadcast` row records an attempt, not a
    /// delivery, and the resume relays it again. `None` when the record proves the lock final,
    /// so the resume completes from that proof without a send, and for a lock that holds its
    /// proof, is consumed or is not tracked.
    pub(crate) async fn amount_of_a_lock_a_resume_would_send(
        &self,
        out_point: &OutPoint,
    ) -> Option<u64> {
        self.status_needing_a_send(out_point).await?;
        let amount = {
            let info = self.core.read_info().await.ok()?;
            info.tracked_asset_locks
                .get(out_point)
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

    /// Whether the catch-up of the tracked lock at `out_point`, which has no proof, may send its
    /// Core transaction: whether Platform takes what the lock's payment can credit, and the lock
    /// of a registration holds enough for one, at the protocol version the network, asked afresh,
    /// runs. An error says that this could not be learnt.
    pub(super) async fn catch_up_send(&self, out_point: &OutPoint) -> WalletResult<CatchUpSend> {
        let Some(row) = self.tracked_resume_metadata(out_point).await else {
            return Ok(CatchUpSend::Allowed);
        };
        if row.funding_type == AssetLockFundingType::IdentityRegistration {
            return self.catch_up_registration_send(out_point, &row).await;
        }
        let credits = TrackedLockCredits::of(row, self.persister.persists_p2pqkh_addresses());
        if matches!(credits, TrackedLockCredits::NoAddress) {
            return Ok(CatchUpSend::Allowed);
        }
        let network_version =
            verified_network_version(|| self.core.sdk.network_protocol_version_now()).await?;
        Ok(match refuse_unless_valid(credits.at(network_version)) {
            Ok(()) => CatchUpSend::Allowed,
            Err(refusal) => CatchUpSend::NotCredited(refusal),
        })
    }

    /// [`Self::catch_up_send`] for the lock of a registration, read as `row`.
    ///
    /// Only a lock the load found never sent and small ([`unsent_locks`]) is held back, when it is
    /// too small at the version the network runs. That the wallet has no trace of a send does not
    /// prove there was none, so the chain is asked too: the wallet has to have scanned it to the
    /// tip, and the network must not know the transaction.
    ///
    /// [`unsent_locks`]: crate::wallet::asset_lock::unsent_locks
    async fn catch_up_registration_send(
        &self,
        out_point: &OutPoint,
        row: &TrackedResumeMetadata,
    ) -> WalletResult<CatchUpSend> {
        if row.status != AssetLockStatus::Built {
            return Ok(CatchUpSend::Allowed);
        }
        // What a new identity needs there is not known here, whatever the lock holds.
        let observed = self.core.sdk.protocol_version_info();
        if let (true, Some(network)) =
            (observed.newer_protocol_available, observed.verified_version)
        {
            return Err(PlatformWalletError::NetworkProtocolVersionUnsupported {
                network,
                latest_supported: observed.maximum_supported_version,
            });
        }
        if !self.may_stay_unsent(out_point).await {
            return Ok(CatchUpSend::Allowed);
        }
        let network_version =
            verified_network_version(|| self.core.sdk.network_protocol_version_now())
                .await?
                .protocol_version;
        let minimum_duffs = new_identity_minimum_duffs(self.core.sdk.network, network_version)?;
        if row.amount_duffs >= minimum_duffs {
            return Ok(CatchUpSend::Allowed);
        }
        let unknown = |why: &str| {
            PlatformWalletError::TransactionBroadcastUnconfirmed(format!(
                "asset lock {out_point} holds less than a new identity needs, and whether the \
                 network has its transaction is not known: {why}"
            ))
        };
        if !self.has_scanned_to_the_tip().await {
            return Err(unknown("the wallet has not scanned the chain to its tip"));
        }
        match self.mined_height_locator.locate(&out_point.txid).await {
            Located::NotFound => Ok(CatchUpSend::BelowMinimum(
                PlatformWalletError::IdentityFundingBelowMinimum {
                    funding_duffs: row.amount_duffs,
                    minimum_duffs,
                },
            )),
            Located::Unavailable(reason) => Err(unknown(&reason)),
            Located::Mined { .. }
            | Located::NotMined
            | Located::HeaderMissing { .. }
            | Located::HeaderMismatch { .. }
            | Located::NotIncluded { .. }
            | Located::BlockUnverifiable { .. } => Ok(CatchUpSend::Allowed),
        }
    }

    /// Whether the load found the lock at `out_point` never sent and small, and the wallet has not
    /// seen its transaction since.
    async fn may_stay_unsent(&self, out_point: &OutPoint) -> bool {
        self.core.read_info().await.is_ok_and(|info| {
            info.unsent_locks.contains_key(out_point)
                && !was_sent(
                    &info.core_wallet,
                    &info.tracked_asset_locks,
                    &out_point.txid,
                )
        })
    }

    /// Whether the wallet has scanned the chain to its tip: a transaction of it that was mined is
    /// then in its records.
    async fn has_scanned_to_the_tip(&self) -> bool {
        let Some(tip) = self.mined_height_locator.finished_scan_tip().await else {
            return false;
        };
        let synced = self.core.read_info().await.ok();
        let synced = synced.map(|info| info.core_wallet.synced_height());
        txo_reconcile_wallet_gate(synced, tip).is_ok()
    }
}

/// Whether the catch-up of an asset lock may send it.
pub(super) enum CatchUpSend {
    Allowed,
    /// Platform would refuse the payment the lock is for.
    NotCredited(PlatformWalletError),
    /// The lock holds less than the registration it is for needs, and the network does not have it.
    BelowMinimum(PlatformWalletError),
}

/// The platform addresses the payment a tracked asset lock funds can credit, as far as its row
/// ([`TrackedAssetLock`](crate::wallet::asset_lock::tracked::TrackedAssetLock)) and the flow that
/// built it say.
enum TrackedLockCredits {
    /// None: an identity's registration, top-up or invitation funds an identity.
    NoAddress,
    /// Each of these: the recipients an external platform-address funding recorded.
    Recorded(PlatformAddressRecipients),
    /// An address of one of these types (one address of each), which the resume will name: the
    /// row of an owned platform-address funding records none, so any type the wallet can hold and
    /// such a funding pays will do.
    NamedByTheResume(Vec<PlatformAddress>),
    /// An address of any type: a shielded funding's surplus output, which neither the row
    /// records nor its flow restricts. Every type must exist and be accepted, which no
    /// protocol version this build knows satisfies (before 16 the post-quantum types do not
    /// exist, from 16 the ECDSA types are refused), so catch-up never sends such a lock: it
    /// waits for an explicit resume, which names its surplus and checks that one. Recording the
    /// surplus on the row would let catch-up check it instead.
    AnyType,
}

impl TrackedLockCredits {
    /// `stores_p2pqkh`: whether the wallet's backend stores `P2pqkh` addresses. The wallet holds
    /// none otherwise, and an owned funding pays only addresses it holds.
    fn of(row: TrackedResumeMetadata, stores_p2pqkh: bool) -> Self {
        match row.funding_type {
            AssetLockFundingType::IdentityRegistration
            | AssetLockFundingType::IdentityTopUp
            | AssetLockFundingType::IdentityTopUpNotBound
            | AssetLockFundingType::IdentityInvitation => Self::NoAddress,
            AssetLockFundingType::AssetLockAddressTopUp => {
                row.platform_address_recipients.map_or_else(
                    || {
                        let types = PlatformAddress::one_of_each_type().into_iter();
                        Self::NamedByTheResume(
                            types
                                .filter(funds_address_type)
                                .filter(|address| stores_p2pqkh || address.is_p2pkh())
                                .collect(),
                        )
                    },
                    Self::Recorded,
                )
            }
            AssetLockFundingType::AssetLockShieldedAddressTopUp => Self::AnyType,
        }
    }

    /// What Platform at `platform_version` answers the payment: each address type it may credit
    /// must exist at that version and dpp's rule must accept it ([`credited_addresses_at`]).
    /// Where the resume still names the address, one such type is enough. For a lock that may
    /// credit any type, that is every type this build has
    /// ([`PlatformAddress::one_of_each_type`]), as the row does not say which one, if any, its
    /// surplus is: a row written by older software may name a type its network did not have yet.
    fn at(&self, platform_version: &PlatformVersion) -> SimpleConsensusValidationResult {
        match self {
            Self::NoAddress => SimpleConsensusValidationResult::new(),
            Self::Recorded(recipients) => credited_addresses_at(
                &recipients.as_map().keys().collect::<Vec<_>>(),
                StateTransitionType::AddressFundingFromAssetLock,
                platform_version,
            ),
            Self::NamedByTheResume(each) => {
                let mut answer = SimpleConsensusValidationResult::new();
                for address in each {
                    answer = credited_addresses_at(
                        &[address],
                        StateTransitionType::AddressFundingFromAssetLock,
                        platform_version,
                    );
                    if answer.is_valid() {
                        break;
                    }
                }
                answer
            }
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

pub(crate) async fn verified_network_version<Fut>(
    network_version_now: impl FnOnce() -> Fut,
) -> WalletResult<&'static PlatformVersion>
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

/// Check deprecation independently of activation. A caller that can name the
/// inactive address type can then report it instead of the whole transition.
pub(crate) fn refuse_deprecated_addresses(
    credited: &[&PlatformAddress],
    platform_version: &PlatformVersion,
) -> WalletResult<()> {
    refuse_unless_valid(validate_credited_address_types(
        credited.iter().copied(),
        platform_version,
    ))
}

/// Whether `platform_version` no longer credits the type of one of `credited`. A version whose
/// rule this build does not know answers neither: it is the error DPP reports.
pub(crate) fn credits_a_deprecated_address(
    credited: &[&PlatformAddress],
    platform_version: &PlatformVersion,
) -> WalletResult<bool> {
    let result = validate_credited_address_types(credited.iter().copied(), platform_version);
    if let Some(ConsensusError::BasicError(BasicError::DeprecatedPlatformAddressTypeError(_))) =
        result.errors.first()
    {
        return Ok(true);
    }
    refuse_unless_valid(result).map(|()| false)
}

pub(crate) async fn refuse_uncreditable_addresses<Fut>(
    credited: &[&PlatformAddress],
    transition_type: StateTransitionType,
    sdk_version: &PlatformVersion,
    sends_core_lock: bool,
    network_version_now: impl FnOnce() -> Fut,
) -> WalletResult<()>
where
    Fut: Future<Output = Result<u32, dash_sdk::Error>>,
{
    refuse_deprecated_addresses(credited, sdk_version)?;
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

pub(crate) fn refuse_unless_valid(result: SimpleConsensusValidationResult) -> WalletResult<()> {
    if result.is_valid() {
        Ok(())
    } else {
        Err(PlatformWalletError::Sdk(result.into()))
    }
}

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

/// The diagnostic of [`AssetLockManager::handoff_failure`]: `MaybeSent`, as
/// the call built or resumed a lock, so its failure is never `NotSent`, and it
/// names no lock (see [`hold_resumable_lock`]).
pub fn handoff_failure_source() -> PlatformWalletError {
    PlatformWalletError::AssetLockTransaction(
        "the asset lock's proof could not be handed back".into(),
    )
}

/// Whether `error` says that no resume pays its lock, read through the payment-class wrapper.
fn refuses_resume(error: &PlatformWalletError) -> bool {
    error.dispatched_source().class().refuses_resume()
}

impl<B: TransactionBroadcaster + ?Sized> AssetLockManager<B> {
    pub(crate) async fn with_funded_lock<T, Fut>(
        &self,
        out_point: Option<OutPoint>,
        phase: Fut,
    ) -> WalletResult<T>
    where
        Fut: Future<Output = WalletResult<T>>,
    {
        match phase.await {
            Ok(value) => Ok(value),
            Err(error) => Err(self.funded_lock_error(error, out_point).await),
        }
    }

    /// The class of an error that ended an asset-lock-funded operation after its lock at
    /// `out_point` was broadcast or resumed: never `NotSent`. A refusal that proves nothing reached
    /// Platform names the lock as held while it is resumable (see [`hold_resumable_lock`]);
    /// otherwise (a `MaybeSent` error, or the lock consumed, consumption-unknown, gone, or no
    /// outpoint known) the error is `MaybeSent` and names no lock.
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

    /// The error of a call that built or resumed the lock at `out_point` but could not hand its
    /// result back (the proof did not encode, the derivation path held an interior NUL), classed as
    /// [`Self::funded_lock_error`] classes it: `MaybeSent`, naming no lock (the host finds it in
    /// the tracked asset-lock list).
    pub async fn handoff_failure(&self, out_point: OutPoint) -> PlatformWalletError {
        self.funded_lock_error(handoff_failure_source(), Some(out_point))
            .await
    }

    /// The resume's form of [`Self::funded_lock_error`]: a lock the failed resume leaves resumable
    /// is named as held for a refusal that proves nothing reached Platform, and every other error
    /// keeps its class (a resume refused at its entry, the lock not tracked for one, dispatched
    /// nothing), never naming a lock that is not resumable.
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
            Some(row) if row.status.is_resumable() => Some(*out_point),
            _ => None,
        }
    }

    /// The checks [`Self::resolve_funding_with_authority`] makes first on the tracked lock at
    /// `out_point` before it resumes it for the registration of identity slot `identity_index`,
    /// made ahead of the registration's other checks, with the same errors: a lock the wallet
    /// does not track, a consumed one, and one tracked for another operation or for the
    /// registration of another slot
    /// ([`PlatformWalletError::AssetLockRegistrationSlotMismatch`]) are refused before the
    /// registration reads the wallet's seed or asks the network anything. An invitation lock
    /// reclaimed with `consume_invitation_voucher`, and a registration lock whose slot is not known
    /// ([`registration_slot`]), register at any slot that no other identity and no other
    /// registration lock of this wallet has. The resolver checks the row it claims again.
    ///
    /// Returns what the lock was made for, which says who else can spend it.
    pub(crate) async fn refuse_a_lock_another_registration_holds(
        &self,
        out_point: &OutPoint,
        identity_index: u32,
        consume_invitation_voucher: bool,
    ) -> WalletResult<IdentityCreateOrigin> {
        let info = self.core.read_info().await?;
        let tracked = info
            .tracked_asset_locks
            .get(out_point)
            .ok_or(PlatformWalletError::AssetLockNotTracked(*out_point))?;
        let lock = TrackedResumeMetadata::of(tracked);
        if lock.status.is_consumed() {
            return Err(PlatformWalletError::AssetLockAlreadyConsumed(*out_point));
        }
        if lock.funding_type == AssetLockFundingType::IdentityRegistration
            && registration_slot(tracked, &info.identity_manager, &self.core.wallet_id).is_none()
        {
            refuse_a_used_slot(&info, &self.core.wallet_id, tracked, identity_index)?;
            return Ok(IdentityCreateOrigin::Registration);
        }
        if authorized_invitation_reclaim(
            lock.funding_type,
            AssetLockFundingType::IdentityRegistration,
            consume_invitation_voucher,
        ) {
            refuse_a_used_slot(&info, &self.core.wallet_id, tracked, identity_index)?;
            return Ok(IdentityCreateOrigin::InvitationReclaim);
        }
        validate_existing_asset_lock_role(
            *out_point,
            AssetLockFundingType::IdentityRegistration,
            identity_index,
            RecipientCheck {
                recorded_identity: lock.identity_recipient,
                recorded_platform_addresses: lock.platform_address_recipients.as_ref(),
                ..Default::default()
            },
            lock.funding_type,
            lock.identity_index,
        )
        .map(|()| IdentityCreateOrigin::Registration)
        .map_err(|error| {
            if lock.status.is_resumable() {
                error
            } else {
                error.without_held_lock()
            }
        })
    }
}

impl<B: TransactionBroadcaster + ?Sized> AssetLockManager<B> {
    pub(crate) async fn reconcile_asset_lock_submit_result<T>(
        &self,
        result: Result<T, dash_sdk::Error>,
        out_point: &OutPoint,
        effective_proof: &AssetLockProof,
        chain_lock_timeout: Option<Duration>,
    ) -> WalletResult<T> {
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
                .await
                .map_err(|e| e.after_dispatch().without_held_lock())?;
            tracing::warn!(
                outpoint = %out_point,
                "recorded unauthenticated already-consumed report as consumption unknown"
            );
        }

        Err(PlatformWalletError::AssetLockAlreadyConsumed(*out_point))
    }

    /// Submit a transition funded by the lock of `proof`, again with a ChainLock proof when its
    /// InstantSend proof turns out unusable, and return the outcome with the proof it was submitted
    /// with.
    ///
    /// `submit` signs with the signer it is given: `asset_lock_signer`, watched for signatures.
    /// When it failed and the lock's key signed in no attempt, nothing was sent, whatever the error
    /// is, and the failure is returned as a refusal before dispatch
    /// ([`PlatformWalletError::before_dispatch`]).
    pub(crate) async fn submit_with_chain_lock_fallback<'a, S, F, Fut, R>(
        &self,
        proof: AssetLockProof,
        settings: Option<PutSettings>,
        cl_wait: Option<Duration>,
        flow: &str,
        asset_lock_signer: &'a S,
        submit: F,
    ) -> WalletResult<(Result<R, dash_sdk::Error>, AssetLockProof)>
    where
        F: Fn(AssetLockProof, Option<PutSettings>, Arc<LockSignatures<'a, S>>) -> Fut,
        Fut: Future<Output = Result<R, dash_sdk::Error>>,
    {
        let out_point = out_point_from_proof(&proof);
        let lock_signatures = Arc::new(LockSignatures::new(asset_lock_signer));
        let maybe_dispatched = AtomicBool::new(false);
        let attempt = |proof: AssetLockProof, settings: Option<PutSettings>| {
            let submitted = submit(proof, settings, Arc::clone(&lock_signatures));
            let maybe_dispatched = &maybe_dispatched;
            async move {
                let result = submitted.await;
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
                Err(e)
                    if needs_chain_lock_proof(&e, &proof)
                        || chain_lock_proof_covers_archive_shortfall(
                            &e,
                            &proof,
                            self.core.sdk.version(),
                        ) =>
                {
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
        let result = match result {
            Err(e) if !lock_signatures.may_have_been_sent() => {
                return Err(PlatformWalletError::Sdk(e).before_dispatch());
            }
            Err(e)
                if maybe_dispatched.load(Ordering::Relaxed)
                    && matches!(sdk_payment_delivery(&e), PaymentDelivery::NotSent) =>
            {
                Err(dash_sdk::Error::StateTransitionResultUnconfirmed(Box::new(
                    e,
                )))
            }
            result => result,
        };
        Ok((result, effective_proof))
    }

    /// Rebuild a ChainLock proof for a lock whose IS-lock never propagated,
    /// **persist it**, and hand back the proof with the derivation path the
    /// caller needs to sign.
    pub(crate) async fn resolve_chain_proof_after_is_timeout(
        &self,
        out_point: &OutPoint,
        cl_wait: Option<Duration>,
    ) -> WalletResult<(dpp::prelude::AssetLockProof, DerivationPath)> {
        self.with_funded_lock(Some(*out_point), async {
            let chain_proof = self
                .upgrade_to_persisted_chain_lock_proof(out_point, cl_wait)
                .await?;

            let (_, path) = self.resume_asset_lock(out_point, cl_wait).await?;
            Ok((chain_proof, path))
        })
        .await
    }

    /// [`Self::resolve_chain_proof_after_is_timeout`] for an identity top-up
    /// paying `identity`. The resume that hands back the credit-output path
    /// re-checks the row under its claim, as the first resume did before the
    /// InstantSend wait timed out: the unbounded ChainLock wait in between
    /// is long, and an unbound lock must still record `identity` (and not be
    /// consumed) when its proof is returned for submission. See
    /// [`authorize_top_up_resume`].
    pub(crate) async fn resolve_top_up_chain_proof_after_is_timeout(
        &self,
        out_point: &OutPoint,
        cl_wait: Option<Duration>,
        identity: Identifier,
    ) -> WalletResult<(dpp::prelude::AssetLockProof, DerivationPath)> {
        // As in the sibling: the lock was broadcast before the InstantSend
        // wait timed out, so no failure from here on is `NotSent`, not even
        // a refusal (the row gone, its recipient unknown) during the long
        // ChainLock wait.
        self.with_funded_lock(Some(*out_point), async {
            let chain_proof = self
                .upgrade_to_persisted_chain_lock_proof(out_point, cl_wait)
                .await?;
            let authorize = |current: &TrackedResumeMetadata| {
                authorize_top_up_resume(*out_point, identity, current)
            };
            let (_, path) = self
                .resume_authorized_asset_lock(out_point, cl_wait, &authorize)
                .await?;
            Ok((chain_proof, path))
        })
        .await
    }

    /// [`Self::resolve_chain_proof_after_is_timeout`] for a Platform-address
    /// funding paying `requested` (`None` for an owned funding). The row is
    /// re-checked under the claim of the resume that hands back the path, as
    /// [`Self::resolve_top_up_chain_proof_after_is_timeout`] does for an
    /// identity top-up: after the unbounded ChainLock wait it must still be an
    /// unconsumed Platform-address lock this funding may pay.
    /// `must_be_recorded` refuses a row that records no recipients; see
    /// [`validate_existing_asset_lock_role`].
    ///
    /// The lock was broadcast before the InstantSend wait timed out, so no
    /// failure from here on is `NotSent`.
    pub(crate) async fn resolve_platform_address_chain_proof_after_is_timeout(
        &self,
        out_point: &OutPoint,
        cl_wait: Option<Duration>,
        requested: Option<&PlatformAddressRecipients>,
        must_be_recorded: bool,
    ) -> WalletResult<(dpp::prelude::AssetLockProof, DerivationPath)> {
        self.with_funded_lock(Some(*out_point), async {
            let chain_proof = self
                .upgrade_to_persisted_chain_lock_proof(out_point, cl_wait)
                .await?;
            let authorize = |current: &TrackedResumeMetadata| {
                if current.status.is_consumed() {
                    return Err(PlatformWalletError::AssetLockAlreadyConsumed(*out_point));
                }
                validate_existing_asset_lock_role(
                    *out_point,
                    AssetLockFundingType::AssetLockAddressTopUp,
                    0,
                    RecipientCheck {
                        requested_platform_addresses: requested,
                        recorded_platform_addresses: current.platform_address_recipients.as_ref(),
                        platform_addresses_must_be_recorded: must_be_recorded,
                        ..Default::default()
                    },
                    current.funding_type,
                    current.identity_index,
                )
            };
            let (_, path) = self
                .resume_authorized_asset_lock(out_point, cl_wait, &authorize)
                .await?;
            Ok((chain_proof, path))
        })
        .await
    }

    /// Resolve an [`AssetLockFunding`] to a concrete proof + path +
    /// (optional) tracked outpoint, capturing the IS-lock timeout case
    /// as a structured outcome so the caller can drive a CL retry.
    ///
    /// `funding_type` selects the BIP44 account the `FromWalletBalance`
    /// variant pulls UTXOs from (`IdentityRegistration` for register,
    /// `IdentityTopUp` for top up, `AssetLockAddressTopUp` for
    /// platform-address funding). The other variants ignore it — they
    /// don't build new asset locks.
    ///
    /// `destination_index` is the within-family HD index — the
    /// identity index for identity flows, the address index for
    /// platform-address funding flows. Routed straight through to
    /// [`Self::create_funded_asset_lock_proof`].
    ///
    /// # IS-lock timeout handling
    ///
    /// For the two variants that internally invoke `wait_for_proof`
    /// (`FromWalletBalance` and `FromExistingAssetLock`), an IS-lock
    /// that never propagates within the 300s window surfaces as
    /// `PlatformWalletError::FinalityTimeout(out_point)`. The variant
    /// carries the *exact* outpoint that timed out (no
    /// `find_tracked_unproven_lock` BTreeMap walk needed), so the
    /// `IsTimeout` outcome is built directly from the error payload.
    ///
    /// `recipient` is who the operation pays. A newly built lock records it
    /// when its funding type does (a shielded funding, an unbound identity
    /// top-up). For an existing unbound top-up lock it must be the identity
    /// the lock recorded: a different one is refused with
    /// [`PlatformWalletError::AssetLockIdentityRecipientMismatch`], and a lock
    /// that records none with [`PlatformWalletError::AssetLockRecipientUnknown`].
    /// For an existing Platform-address lock that recorded the addresses it
    /// pays it must be exactly those: anything else, an owned funding naming
    /// none included, is
    /// [`PlatformWalletError::AssetLockPlatformAddressRecipientMismatch`].
    ///
    /// `admission` is what the rule about unfinished locks let through: a new
    /// lock is refused beside one built since. An existing lock, and a flow
    /// the rule does not cover, have none.
    ///
    /// `on_built` receives the outpoint of a newly built lock; see
    /// [`AssetLockBuiltObserver`].
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn resolve_funding_with_is_timeout_fallback<AS>(
        &self,
        funding: AssetLockFunding,
        funding_type: AssetLockFundingType,
        destination_index: u32,
        recipient: Option<AssetLockRecipient>,
        admission: Option<&NewLockAdmission<'_>>,
        asset_lock_signer: &AS,
        on_built: Option<&AssetLockBuiltObserver<'_>>,
    ) -> WalletResult<FundingResolution>
    where
        AS: ::key_wallet::signer::ExtendedPubKeySigner + Send + Sync,
    {
        self.resolve_funding_observing_out_point(
            funding,
            funding_type,
            destination_index,
            recipient,
            admission,
            asset_lock_signer,
            on_built,
            |_| {},
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn resolve_funding_observing_out_point<AS>(
        &self,
        funding: AssetLockFunding,
        funding_type: AssetLockFundingType,
        destination_index: u32,
        recipient: Option<AssetLockRecipient>,
        admission: Option<&NewLockAdmission<'_>>,
        asset_lock_signer: &AS,
        on_built: Option<&AssetLockBuiltObserver<'_>>,
        on_out_point: impl FnOnce(OutPoint) + Send,
    ) -> WalletResult<FundingResolution>
    where
        AS: ::key_wallet::signer::ExtendedPubKeySigner + Send + Sync,
    {
        self.resolve_funding_with_authority(
            funding,
            funding_type,
            destination_index,
            recipient,
            ExistingLockAuthority::RoleMatch,
            admission,
            asset_lock_signer,
            on_built,
            on_out_point,
        )
        .await
    }

    /// Only a registration creates the identity derived from this outpoint.
    /// Its existence rules out even a previous top-up whose reply was lost.
    async fn preflight_invitation_top_up(&self, out_point: OutPoint) -> WalletResult<()> {
        // Both proof kinds derive the id from the outpoint alone, independent of height.
        let identity_id = ChainAssetLockProof::new(0, out_point.into()).create_identifier();
        // Whoever claimed the invitation gives the identity its keys, however many
        let claimed = fetch_large_identity(&self.core.sdk, identity_id, None)
            .await
            .map(|(identity, _)| identity);
        match claimed {
            Ok(None) => return Ok(()),
            Err(source) if source.is_quorum_source_unavailable() => {
                return Err(PlatformWalletError::InvitationNotReady(source));
            }
            Err(source) => {
                return Err(PlatformWalletError::IdentityLookupFailed {
                    identity_id,
                    source,
                });
            }
            Ok(Some(_)) => {}
        }

        // Removal or replacement of the wallet leaves ownership unknown,
        // but cannot undo the proved registration.
        let refusal = if self.core.read_info().await.is_ok_and(|info| {
            info.identity_manager
                .holds_invitation_identity(&self.core.wallet_id, &identity_id)
        }) {
            PlatformWalletError::InvitationClaimedByThisWallet { identity_id }
        } else {
            PlatformWalletError::InvitationAlreadyClaimed { identity_id }
        };
        if let Err(error) = self.consume_asset_lock(&out_point).await {
            tracing::warn!(%out_point, %error, "Failed to record a claimed invitation as consumed");
        }
        Err(refusal)
    }

    /// Resolves `funding` under `authority` over a tracked lock of another
    /// role. Under [`ExistingLockAuthority::RecordedPlatformAddressRecipients`]
    /// `recipient` is what the caller read from the lock's own row, and the
    /// row the resume claims must still record exactly that.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn resolve_funding_with_authority<AS>(
        &self,
        funding: AssetLockFunding,
        funding_type: AssetLockFundingType,
        destination_index: u32,
        recipient: Option<AssetLockRecipient>,
        authority: ExistingLockAuthority,
        admission: Option<&NewLockAdmission<'_>>,
        asset_lock_signer: &AS,
        on_built: Option<&AssetLockBuiltObserver<'_>>,
        on_out_point: impl FnOnce(OutPoint) + Send,
    ) -> WalletResult<FundingResolution>
    where
        AS: ::key_wallet::signer::ExtendedPubKeySigner + Send + Sync,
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
                match self
                    .create_funded_asset_lock_proof_observed(
                        amount,
                        account_index,
                        funding_type,
                        destination_index,
                        recipient,
                        admission,
                        asset_lock_signer,
                        on_built,
                        on_out_point,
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
                    Err(e) => match e.instant_lock_timeout() {
                        Some(out_point) => Ok(FundingResolution::IsTimeout { out_point }),
                        None => Err(e),
                    },
                }
            }
            AssetLockFunding::DrainWalletBalance {
                account_index,
                minimum_lock_duffs,
                minimum_recipient_credits,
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
                        minimum_recipient_credits,
                        funding_type,
                        destination_index,
                        recipient,
                        asset_lock_signer,
                        &operation,
                        on_built,
                        on_out_point,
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
                    Err(error) => match error.instant_lock_timeout() {
                        Some(out_point) => Ok(FundingResolution::IsTimeout { out_point }),
                        None => Err(error),
                    },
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
                        recipient,
                        admission,
                        asset_lock_signer,
                        on_built,
                        on_out_point,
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
                    Err(e) => match e.instant_lock_timeout() {
                        Some(out_point) => Ok(FundingResolution::IsTimeout { out_point }),
                        None => Err(e),
                    },
                }
            }
            AssetLockFunding::FromExistingAssetLock {
                out_point,
                consume_invitation_voucher,
            } => {
                let TrackedResumeMetadata {
                    funding_type: actual_funding_type,
                    identity_index: actual_identity_index,
                    status,
                    identity_recipient: recorded_identity,
                    platform_address_recipients: recorded_platform_addresses,
                    built_here_for_no_wallet_drain,
                    ..
                } = self
                    .tracked_resume_metadata(&out_point)
                    .await
                    .ok_or(PlatformWalletError::AssetLockNotTracked(out_point))?;
                let invitation_reclaim = authorized_invitation_reclaim(
                    actual_funding_type,
                    funding_type,
                    consume_invitation_voucher,
                );
                if invitation_reclaim && funding_type == AssetLockFundingType::IdentityTopUp {
                    // Only a proved registration rules out an earlier top-up
                    // whose acknowledgement was lost.
                    match Box::pin(self.preflight_invitation_top_up(out_point)).await {
                        Err(
                            PlatformWalletError::IdentityLookupFailed { .. }
                            | PlatformWalletError::InvitationNotReady(_),
                        ) if status.is_consumed() => {}
                        result => result.map_err(PlatformWalletError::before_dispatch)?,
                    }
                }
                if status.is_consumed() {
                    return Err(PlatformWalletError::AssetLockAlreadyConsumed(out_point));
                }
                let requested_identity = match &recipient {
                    Some(AssetLockRecipient::Identity(identity)) => Some(*identity),
                    Some(
                        AssetLockRecipient::Shielded(_) | AssetLockRecipient::PlatformAddresses(_),
                    )
                    | None => None,
                };
                let requested_platform_addresses = match &recipient {
                    Some(AssetLockRecipient::PlatformAddresses(recipients)) => Some(recipients),
                    Some(AssetLockRecipient::Shielded(_) | AssetLockRecipient::Identity(_))
                    | None => None,
                };
                // A resume to the recipients read from the row: the row must
                // still record them.
                let platform_addresses_must_be_recorded =
                    authority == ExistingLockAuthority::RecordedPlatformAddressRecipients;
                // A shielded-funding lock passes as an address top-up only
                // under the shielded-remainder authority, and never while it
                // may belong to a wallet drain: only the drain's own flow can
                // settle such a lock, so it falls through to the role check
                // and is refused as a funding mismatch. A drain's lock carries
                // an operation id, but only in the wallet that built it: a row
                // reconstructed from the chain (another wallet of the same
                // seed) has none. So the lock must also carry the recipient
                // this wallet recorded when it built it, which a
                // reconstructed row never has. Both are read with the role,
                // from one snapshot of the row.
                let shielded_remainder = admits_shielded_remainder(
                    actual_funding_type,
                    built_here_for_no_wallet_drain,
                    funding_type,
                    authority,
                );
                if !invitation_reclaim && !shielded_remainder {
                    validate_existing_asset_lock_role(
                        out_point,
                        funding_type,
                        destination_index,
                        RecipientCheck {
                            requested_identity,
                            recorded_identity,
                            requested_platform_addresses,
                            recorded_platform_addresses: recorded_platform_addresses.as_ref(),
                            platform_addresses_must_be_recorded,
                        },
                        actual_funding_type,
                        actual_identity_index,
                    )
                    // Classed as the claim's re-check is (`resume_error`): a
                    // resumable row is held for a refusal that proves nothing
                    // reached Platform (a resume to recorded recipients of a
                    // row that no longer records them), and a row no resume
                    // takes on (recovered from the chain, Platform may
                    // already have used it) is not held for this payment:
                    // the refusal names no lock to resume.
                    .map_err(|error| {
                        hold_resumable_lock(error, status.is_resumable().then_some(out_point))
                    })?;
                }
                // Checked again on the row the resume claims, under the same
                // guard: the row read above may since have been removed by
                // rejection cleanup and recreated at this outpoint by a build
                // for another recipient.
                let authorize = |current: &TrackedResumeMetadata| {
                    if current.status.is_consumed() {
                        return Err(PlatformWalletError::AssetLockAlreadyConsumed(out_point));
                    }
                    if authorized_invitation_reclaim(
                        current.funding_type,
                        funding_type,
                        consume_invitation_voucher,
                    ) {
                        return Ok(());
                    }
                    // A row swept and reconstructed since the check above
                    // keeps its role but loses the provenance, so both are
                    // checked again on the row claimed.
                    if shielded_remainder
                        && admits_shielded_remainder(
                            current.funding_type,
                            current.built_here_for_no_wallet_drain,
                            funding_type,
                            authority,
                        )
                    {
                        return Ok(());
                    }
                    validate_existing_asset_lock_role(
                        out_point,
                        funding_type,
                        destination_index,
                        RecipientCheck {
                            requested_identity,
                            recorded_identity: current.identity_recipient,
                            requested_platform_addresses,
                            recorded_platform_addresses: current
                                .platform_address_recipients
                                .as_ref(),
                            platform_addresses_must_be_recorded,
                        },
                        current.funding_type,
                        current.identity_index,
                    )
                };
                // Platform may have used the lock with the write of it lost here.
                if matches!(
                    funding_type,
                    AssetLockFundingType::IdentityTopUp
                        | AssetLockFundingType::IdentityTopUpNotBound
                ) {
                    match Box::pin(self.reconcile_with_outpoint(&out_point)).await? {
                        LockReconciliation::Consumed { .. } => {
                            return Err(PlatformWalletError::AssetLockAlreadyConsumed(out_point))
                        }
                        // Nothing says it is used: the resume decides, as Platform does.
                        LockReconciliation::Unconsumed
                        | LockReconciliation::ReadFailed
                        | LockReconciliation::NotServed => {}
                    }
                }
                on_out_point(out_point);
                // 300s is a window for the record or a mined-height lookup to
                // prove the lock, not a finality timeout: on expiry the caller
                // falls back to an unbounded ChainLock wait, so a resumed
                // broadcast lock never fails just because IS was slow.
                match Box::pin(self.resume_authorized_asset_lock(
                    &out_point,
                    Some(Duration::from_secs(300)),
                    &authorize,
                ))
                .await
                {
                    Ok((proof, path)) => Ok(FundingResolution::Resolved(ResolvedFunding {
                        proof,
                        path,
                        tracked_out_point: Some(out_point),
                    })),
                    Err(e) => match e.instant_lock_timeout() {
                        Some(timed_out) => Ok(FundingResolution::IsTimeout {
                            out_point: timed_out,
                        }),
                        None => Err(e),
                    },
                }
            }
        }
    }
}

/// Whether the tracked row a top-up of `identity` resumes may still pay it: a
/// consumed lock pays no one, and an unbound lock pays only the identity it
/// records (none recorded is [`PlatformWalletError::AssetLockRecipientUnknown`],
/// another is [`PlatformWalletError::AssetLockIdentityRecipientMismatch`]). A
/// bound or other lock was matched to the operation before its first resume.
fn authorize_top_up_resume(
    out_point: OutPoint,
    identity: Identifier,
    current: &TrackedResumeMetadata,
) -> WalletResult<()> {
    if current.status.is_consumed() {
        return Err(PlatformWalletError::AssetLockAlreadyConsumed(out_point));
    }
    if current.funding_type != AssetLockFundingType::IdentityTopUpNotBound {
        return Ok(());
    }
    match current.identity_recipient {
        None => Err(PlatformWalletError::AssetLockRecipientUnknown(out_point)),
        Some(recorded) if recorded == identity => Ok(()),
        Some(recorded) => Err(PlatformWalletError::AssetLockIdentityRecipientMismatch {
            out_point,
            recorded,
            requested: identity,
        }),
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

/// Whether a tracked lock may fund a Platform-address top-up as a shielded
/// lock's remainder: the pair [`authorized_shielded_remainder_to_addresses`]
/// unlocks, on a lock this wallet built for no wallet drain
/// ([`TrackedResumeMetadata::built_here_for_no_wallet_drain`]). The same
/// predicate decides on the row read first and on the row the resume claims.
fn admits_shielded_remainder(
    actual_funding_type: AssetLockFundingType,
    built_here_for_no_wallet_drain: bool,
    expected_funding_type: AssetLockFundingType,
    authority: ExistingLockAuthority,
) -> bool {
    built_here_for_no_wallet_drain
        && authorized_shielded_remainder_to_addresses(
            actual_funding_type,
            expected_funding_type,
            authority,
        )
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

/// Who an operation pays and who an existing lock recorded, for
/// [`validate_existing_asset_lock_role`].
#[derive(Default)]
struct RecipientCheck<'a> {
    requested_identity: Option<Identifier>,
    recorded_identity: Option<Identifier>,
    requested_platform_addresses: Option<&'a PlatformAddressRecipients>,
    recorded_platform_addresses: Option<&'a PlatformAddressRecipients>,
    /// A resume to the recipients the caller read from the row: the row must
    /// still record them, so a row that records none is refused too.
    platform_addresses_must_be_recorded: bool,
}

/// Authorize a tracked one-shot output for the operation that is about to
/// consume it. Identity registration and bound top-up paths must match their
/// identity index: a registration lock resumed for another slot is
/// [`PlatformWalletError::AssetLockRegistrationSlotMismatch`], any other
/// mismatch [`PlatformWalletError::AssetLockFundingMismatch`]. An unbound
/// top-up may serve a top-up, but only of the
/// identity its row recorded (`recorded_identity`): another identity is
/// [`PlatformWalletError::AssetLockIdentityRecipientMismatch`], and a lock that
/// records none (rebuilt from the chain, its credit output naming no identity)
/// is [`PlatformWalletError::AssetLockRecipientUnknown`] until a recipient is
/// assigned. A Platform-address lock that recorded the addresses it pays (an
/// external funding) serves only an operation that names exactly those
/// addresses, a funding of them or the refund of one that can no longer be
/// made: anything else is
/// [`PlatformWalletError::AssetLockPlatformAddressRecipientMismatch`]. One
/// that records none serves any Platform-address funding that names its own
/// payees: it is an owned funding or an external one tracked before
/// recipients were recorded, which the wallet cannot tell apart, so the host
/// picks the payees. A resume to the recipients read from the row
/// (`platform_addresses_must_be_recorded`) refuses it. Invitation vouchers
/// never pass this generic validator—the explicit reclaim authorization above
/// is the only bypass.
fn validate_existing_asset_lock_role(
    out_point: OutPoint,
    expected_funding_type: AssetLockFundingType,
    expected_identity_index: u32,
    recipients: RecipientCheck<'_>,
    actual_funding_type: AssetLockFundingType,
    actual_identity_index: u32,
) -> WalletResult<()> {
    let RecipientCheck {
        requested_identity,
        recorded_identity,
        requested_platform_addresses,
        recorded_platform_addresses,
        platform_addresses_must_be_recorded,
    } = recipients;
    let eligible = match expected_funding_type {
        AssetLockFundingType::IdentityRegistration => {
            if actual_funding_type == AssetLockFundingType::IdentityRegistration
                && actual_identity_index != expected_identity_index
            {
                return Err(PlatformWalletError::AssetLockRegistrationSlotMismatch {
                    out_point,
                    recorded_identity_index: actual_identity_index,
                    requested_identity_index: expected_identity_index,
                });
            }
            actual_funding_type == AssetLockFundingType::IdentityRegistration
        }
        AssetLockFundingType::IdentityTopUp => {
            (actual_funding_type == AssetLockFundingType::IdentityTopUp
                && actual_identity_index == expected_identity_index)
                || actual_funding_type == AssetLockFundingType::IdentityTopUpNotBound
        }
        _ => actual_funding_type == expected_funding_type,
    };
    let mismatch = PlatformWalletError::AssetLockFundingMismatch {
        out_point,
        expected_funding_type,
        expected_identity_index,
        actual_funding_type,
        actual_identity_index,
    };
    if !eligible {
        return Err(mismatch);
    }
    if actual_funding_type == AssetLockFundingType::AssetLockAddressTopUp {
        return match recorded_platform_addresses {
            None if platform_addresses_must_be_recorded => {
                Err(PlatformWalletError::InvalidParameter(format!(
                    "asset lock {out_point} no longer records the recipients it was resumed \
                     to: the row was recreated by another funding, so nothing was paid"
                )))
            }
            None => Ok(()),
            Some(recorded) if requested_platform_addresses == Some(recorded) => Ok(()),
            Some(recorded) => Err(
                PlatformWalletError::AssetLockPlatformAddressRecipientMismatch {
                    out_point,
                    recorded: Box::new(recorded.clone()),
                },
            ),
        };
    }
    if actual_funding_type != AssetLockFundingType::IdentityTopUpNotBound {
        return Ok(());
    }
    match (recorded_identity, requested_identity) {
        (None, _) => Err(PlatformWalletError::AssetLockRecipientUnknown(out_point)),
        (Some(recorded), Some(requested)) if recorded == requested => Ok(()),
        (Some(recorded), Some(requested)) => {
            Err(PlatformWalletError::AssetLockIdentityRecipientMismatch {
                out_point,
                recorded,
                requested,
            })
        }
        // An operation that names no identity cannot pay the one recorded.
        (Some(_), None) => Err(mismatch),
    }
}

#[cfg(test)]
mod tests;
